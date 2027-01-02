//! The runtime's C ABI as codegen sees it. `RUNTIME` holds one row per function exported by
//! `crates/runtime`, and `ALLOCATOR_RUNTIME` holds the fast allocator symbols exported by both
//! `crates/runtime-mimalloc` and `crates/runtime-system`. Unit tests verify every row against
//! the Rust source.

use inkwell::AddressSpace;
use inkwell::IntPredicate;
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::context::{AsContextRef, ContextRef};
use inkwell::intrinsics::Intrinsic;
use inkwell::module::{Linkage, Module};
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum, FunctionType};
use inkwell::values::{
    BasicMetadataValueEnum, BasicValueEnum, FunctionValue, IntValue, PointerValue,
};

use super::layout::three_words;
use super::{Codegen, POSITIONED};
use crate::mir;
use crate::tir::{FuncId, Type};

/// How a value crosses into the runtime. `Bool` and `U8` are passed `zeroext`, as the C
/// ABI wants for integers narrower than 32 bits: the callee may read all 32 bits of the
/// argument, so the caller must extend it with zeros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Abi {
    I64,
    I32,
    U8,
    Bool,
    F32,
    F64,
    Ptr,
}

impl Abi {
    fn llvm_type(self, context: ContextRef<'_>) -> BasicTypeEnum<'_> {
        match self {
            Abi::I64 => context.i64_type().into(),
            Abi::I32 => context.i32_type().into(),
            Abi::U8 => context.i8_type().into(),
            Abi::Bool => context.bool_type().into(),
            Abi::F32 => context.f32_type().into(),
            Abi::F64 => context.f64_type().into(),
            Abi::Ptr => context.ptr_type(AddressSpace::default()).into(),
        }
    }
}

/// What LLVM may assume about a call, beyond its type. `memory` is an LLVM `memory` attribute
/// value, in LLVM 23's `MemoryEffects` encoding (`llvm/Support/ModRef.h`): two bits per
/// location, `Ref` 1 and `Mod` 2, lowest first: `ArgMem`, `InaccessibleMem`, `ErrnoMem`, then
/// everything else (`Other` and the target locations, globals included).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag maps directly to an independent LLVM function attribute"
)]
pub(super) struct Attrs {
    pub(super) nounwind: bool,
    pub(super) noreturn: bool,
    pub(super) cold: bool,
    pub(super) willreturn: bool,
    pub(super) memory: Option<u64>,
    pub(super) allocator: Allocator,
    /// The `i64` that it returns is a length, a count or an offset into a string, so never
    /// negative: `declare` gives the return value the range `[0, 2^63)`, as `mark_len` does a
    /// length that is loaded.
    pub(super) returns_len: bool,
}

/// A function's part in LLVM's allocator model, which lets `-O2` delete an allocation that
/// nothing reads and pair it with its free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Allocator {
    None,
    /// Returns fresh, non-null, uninitialized memory that nothing else points to (`sisu_alloc`).
    Alloc,
    /// Fast allocator entry (`sisu_alloc_small`, `sisu_alloc_fast`): fresh, non-null, 8-byte
    /// aligned, uninitialized memory of `param 0` bytes.
    AllocFast,
    /// Fast zeroed allocator entry (`sisu_alloc_zeroed`): fresh, non-null, 8-byte aligned,
    /// zero-initialized memory of `param 0` bytes.
    AllocFastZeroed,
    /// Frees its first parameter in the given `alloc-family` and keeps no copy of it.
    Free(&'static str),
    /// Grows or shrinks an existing block (`sisu_realloc`), returning fresh, non-null memory of
    /// `param 3` bytes. Omits `allockind("realloc")` and `alloc-family`, because callers pass
    /// blocks from both `sisu` and `sisu-fast`.
    Realloc,
}

/// One function the runtime exports: its name, its parameters, its return value (`None` for
/// none, or for `!`), and its attributes.
pub(super) struct RuntimeFn {
    pub(super) name: &'static str,
    pub(super) params: &'static [Abi],
    pub(super) ret: Option<Abi>,
    pub(super) attrs: Attrs,
}

const NONE: Attrs = Attrs {
    nounwind: false,
    noreturn: false,
    cold: false,
    willreturn: false,
    memory: None,
    allocator: Allocator::None,
    returns_len: false,
};
/// The runtime is built with `panic = "abort"`, so it never unwinds.
const NOUNWIND: Attrs = Attrs {
    nounwind: true,
    ..NONE
};
const NORETURN: Attrs = Attrs {
    noreturn: true,
    ..NONE
};
const COLD_NORETURN: Attrs = Attrs {
    cold: true,
    noreturn: true,
    ..NONE
};
/// `sisu_alloc`: `NOUNWIND`, fresh non-null memory, touching only allocator state and `errno`
/// (no `willreturn`, because OOM aborts).
const ALLOC: Attrs = Attrs {
    allocator: Allocator::Alloc,
    memory: Some(INACCESSIBLE_AND_ERRNO),
    ..NOUNWIND
};
/// `sisu_free`: frees a pointer from `ALLOC` without aborting.
const FREE: Attrs = Attrs {
    allocator: Allocator::Free("sisu"),
    willreturn: true,
    memory: Some(INACCESSIBLE_AND_ERRNO | ARGS),
    ..NOUNWIND
};
/// `sisu_realloc`: grows or shrinks a block from either allocator family (no `willreturn`,
/// because OOM aborts).
const REALLOC: Attrs = Attrs {
    allocator: Allocator::Realloc,
    memory: Some(INACCESSIBLE_AND_ERRNO | ARGS),
    ..NOUNWIND
};

/// `attrs`, for a function that returns a length or a count.
const fn returns_len(attrs: Attrs) -> Attrs {
    Attrs {
        returns_len: true,
        ..attrs
    }
}

/// `attrs`, for a function that always returns without aborting or looping forever.
const fn willreturn(attrs: Attrs) -> Attrs {
    Attrs {
        willreturn: true,
        ..attrs
    }
}

/// `NOUNWIND`, with the `memory` attribute value `memory`.
const fn nounwind_memory(memory: u64) -> Attrs {
    Attrs {
        memory: Some(memory),
        ..NOUNWIND
    }
}

/// Touches no memory.
const NO_MEMORY: u64 = 0;
/// Reads what its pointer arguments point to (`ArgMem` `Ref`), and no other memory.
const READS_ARGS: u64 = 0b01;
/// Writes what its pointer arguments point to (`ArgMem` `Mod`), and no other memory.
const WRITES_ARGS: u64 = 0b10;
/// Reads and writes what its pointer arguments point to (`ArgMem` `Ref` and `Mod`), and no
/// other memory.
const ARGS: u64 = 0b11;
/// Memory effects for runtime state and `errno` only: `ErrnoMem` 3, `InaccessibleMem` 3,
/// `ArgMem` 0, and none for the rest.
/// Print rows add `READS_ARGS` when they read a pointer parameter.
/// Allocator rows add `ARGS` when they read or write a pointer argument.
/// Treating runtime buffers and allocator state as inaccessible memory matches LLVM's `malloc`.
/// Print and allocating calls can exit the process, so they omit `willreturn`.
/// These attributes assume no LTO, no `atexit` handlers, and no module globals that the runtime
/// reaches.
const INACCESSIBLE_AND_ERRNO: u64 = 0b11_11_00;

/// `sisu_alloc_small` and `sisu_alloc_fast`: fresh, non-null, 8-byte aligned memory, touching
/// only allocator state and `errno` (no `willreturn`, because OOM aborts).
const ALLOC_FAST: Attrs = Attrs {
    allocator: Allocator::AllocFast,
    memory: Some(INACCESSIBLE_AND_ERRNO),
    ..NOUNWIND
};
/// `sisu_alloc_zeroed`: fresh, non-null, 8-byte aligned, zero-initialized memory, touching
/// only allocator state and `errno` (no `willreturn`, because OOM aborts).
const ALLOC_FAST_ZEROED: Attrs = Attrs {
    allocator: Allocator::AllocFastZeroed,
    memory: Some(INACCESSIBLE_AND_ERRNO),
    ..NOUNWIND
};
/// `sisu_free_fast`: frees a pointer from `ALLOC_FAST` or `ALLOC_FAST_ZEROED` without aborting.
const FREE_FAST: Attrs = Attrs {
    allocator: Allocator::Free("sisu-fast"),
    willreturn: true,
    memory: Some(INACCESSIBLE_AND_ERRNO | ARGS),
    ..NOUNWIND
};

/// Fast allocator functions exported by both `crates/runtime-mimalloc` and
/// `crates/runtime-system`, so `crates/sisuc` stays independent of the linked allocator.
pub(super) const ALLOCATOR_RUNTIME: &[RuntimeFn] = &[
    RuntimeFn {
        name: "sisu_alloc_fast",
        params: &[Abi::I64],
        ret: Some(Abi::Ptr),
        attrs: ALLOC_FAST,
    },
    RuntimeFn {
        name: "sisu_alloc_small",
        params: &[Abi::I64],
        ret: Some(Abi::Ptr),
        attrs: ALLOC_FAST,
    },
    RuntimeFn {
        name: "sisu_alloc_zeroed",
        params: &[Abi::I64],
        ret: Some(Abi::Ptr),
        attrs: ALLOC_FAST_ZEROED,
    },
    RuntimeFn {
        name: "sisu_free_fast",
        params: &[Abi::Ptr],
        ret: None,
        attrs: FREE_FAST,
    },
];

/// Every function the runtime exports, by runtime file, then by name.
pub(super) const RUNTIME: &[RuntimeFn] = &[
    // args.rs
    RuntimeFn {
        name: "sisu_arg",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_args_len",
        params: &[Abi::I32],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(NO_MEMORY)),
    },
    // deferred.rs
    RuntimeFn {
        name: "sisu_drop_defer",
        params: &[Abi::Ptr, Abi::Ptr],
        ret: None,
        attrs: NONE,
    },
    RuntimeFn {
        name: "sisu_drop_drain",
        params: &[],
        ret: None,
        attrs: NONE,
    },
    // file.rs
    RuntimeFn {
        name: "sisu_file_read",
        params: &[Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_file_reason",
        params: &[Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_file_text",
        params: &[Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_file_write",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: NOUNWIND,
    },
    // stack.rs
    RuntimeFn {
        name: "sisu_stack_grow",
        params: &[Abi::Ptr, Abi::Ptr],
        ret: None,
        attrs: NONE,
    },
    // float.rs
    RuntimeFn {
        name: "sisu_write_f32",
        params: &[Abi::F32, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(WRITES_ARGS)),
    },
    RuntimeFn {
        name: "sisu_write_f64",
        params: &[Abi::F64, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(WRITES_ARGS)),
    },
    RuntimeFn {
        name: "sisu_write_f64_fixed",
        params: &[Abi::F64, Abi::U8, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(WRITES_ARGS)),
    },
    // lib.rs
    RuntimeFn {
        name: "sisu_alloc",
        params: &[Abi::I64, Abi::I64],
        ret: Some(Abi::Ptr),
        attrs: ALLOC,
    },
    RuntimeFn {
        name: "sisu_eprint_bool",
        params: &[Abi::Bool],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_eprint_f32",
        params: &[Abi::F32],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_eprint_f64",
        params: &[Abi::F64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_eprint_int",
        params: &[Abi::I64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_eprint_u64",
        params: &[Abi::I64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_flush_stdout",
        params: &[],
        ret: None,
        attrs: NONE,
    },
    RuntimeFn {
        name: "sisu_free",
        params: &[Abi::Ptr, Abi::I64, Abi::I64],
        ret: None,
        attrs: FREE,
    },
    RuntimeFn {
        name: "sisu_main_failed",
        params: &[Abi::Ptr, Abi::I64, Abi::Bool],
        ret: None,
        attrs: NONE,
    },
    RuntimeFn {
        name: "sisu_panic",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NORETURN,
    },
    RuntimeFn {
        name: "sisu_panic_bounds",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::I64],
        ret: None,
        attrs: NORETURN,
    },
    RuntimeFn {
        name: "sisu_panic_range",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::I64, Abi::I64, Abi::I64],
        ret: None,
        attrs: NORETURN,
    },
    RuntimeFn {
        name: "sisu_panic_message",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NORETURN,
    },
    RuntimeFn {
        name: "sisu_panic_shift",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NORETURN,
    },
    RuntimeFn {
        name: "sisu_panic_assert",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr, Abi::I64, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: COLD_NORETURN,
    },
    RuntimeFn {
        name: "sisu_panic_assert_cmp",
        params: &[
            Abi::Ptr,
            Abi::I64,
            Abi::Ptr,
            Abi::I64,
            Abi::Ptr,
            Abi::I64,
            Abi::Ptr,
            Abi::I64,
            Abi::Ptr,
            Abi::I64,
        ],
        ret: None,
        attrs: COLD_NORETURN,
    },
    RuntimeFn {
        name: "sisu_print_bool",
        params: &[Abi::Bool],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_print_f32",
        params: &[Abi::F32],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_print_f64",
        params: &[Abi::F64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_print_int",
        params: &[Abi::I64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_print_u64",
        params: &[Abi::I64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_rc_check_exit",
        params: &[],
        ret: None,
        attrs: NONE,
    },
    RuntimeFn {
        name: "sisu_rc_fault",
        params: &[Abi::I32],
        ret: None,
        attrs: NORETURN,
    },
    RuntimeFn {
        name: "sisu_realloc",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::I64],
        ret: Some(Abi::Ptr),
        attrs: REALLOC,
    },
    // show.rs: a sink is memory that the runtime reaches through its pointer argument, a buffer
    // sink keeps a block of its own and a pretty sink keeps a record, so these rows say no more
    // than that they do not unwind. None joins the allocator pair: `sisu_show_finish` hands back
    // a block it did not just allocate.
    RuntimeFn {
        name: "sisu_show_bool",
        params: &[Abi::Ptr, Abi::Bool],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_buffer",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_char",
        params: &[Abi::Ptr, Abi::I32, Abi::Bool],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_close",
        params: &[Abi::Ptr, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_f32",
        params: &[Abi::Ptr, Abi::F32],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_f64",
        params: &[Abi::Ptr, Abi::F64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_f64_fixed",
        params: &[Abi::Ptr, Abi::F64, Abi::U8],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_finish",
        params: &[Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_int",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_line_end",
        params: &[Abi::Ptr],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_mark",
        params: &[Abi::Ptr],
        ret: Some(Abi::I64),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_open",
        params: &[Abi::Ptr, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_pad",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::U8],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_pretty",
        params: &[Abi::Ptr, Abi::Ptr],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_pretty_finish",
        params: &[Abi::Ptr],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_quoted",
        params: &[Abi::Ptr, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_sep",
        params: &[Abi::Ptr],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_stdout",
        params: &[Abi::Ptr],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_str",
        params: &[Abi::Ptr, Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_show_u64",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    // stdin.rs
    RuntimeFn {
        name: "sisu_read_line",
        params: &[Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: NOUNWIND,
    },
    // test_support.rs
    RuntimeFn {
        name: "sisu_test_finish_report",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_test_init",
        params: &[Abi::I32, Abi::Ptr, Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: NOUNWIND,
    },
    RuntimeFn {
        name: "sisu_test_record_assert",
        params: &[],
        ret: None,
        attrs: NOUNWIND,
    },
    // text.rs
    RuntimeFn {
        name: "sisu_eprint_char",
        params: &[Abi::I32],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_eprint_str",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO | READS_ARGS),
    },
    RuntimeFn {
        name: "sisu_line_next",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_lines_count",
        params: &[Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(READS_ARGS)),
    },
    RuntimeFn {
        name: "sisu_pad",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::U8],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_parse_i64",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr],
        ret: Some(Abi::Bool),
        attrs: willreturn(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_parse_u64",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr],
        ret: Some(Abi::Bool),
        attrs: willreturn(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_print_char",
        params: &[Abi::I32],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO),
    },
    RuntimeFn {
        name: "sisu_print_str",
        params: &[Abi::Ptr, Abi::I64],
        ret: None,
        attrs: nounwind_memory(INACCESSIBLE_AND_ERRNO | READS_ARGS),
    },
    // A pure function of the bytes it reads.
    RuntimeFn {
        name: "sisu_str_compare",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: nounwind_memory(READS_ARGS),
    },
    RuntimeFn {
        name: "sisu_utf8_count",
        params: &[Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(READS_ARGS)),
    },
    RuntimeFn {
        name: "sisu_utf8_decode",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr],
        ret: None,
        attrs: nounwind_memory(ARGS),
    },
    RuntimeFn {
        name: "sisu_utf8_encode",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr],
        ret: None,
        attrs: nounwind_memory(ARGS),
    },
    RuntimeFn {
        name: "sisu_utf8_len",
        params: &[Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(READS_ARGS)),
    },
    // Reads the bytes, and writes the word's start.
    RuntimeFn {
        name: "sisu_word_next",
        params: &[Abi::Ptr, Abi::I64, Abi::I64, Abi::Ptr],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_words_count",
        params: &[Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(READS_ARGS)),
    },
    RuntimeFn {
        name: "sisu_words_scan",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr, Abi::I64],
        ret: Some(Abi::I64),
        attrs: returns_len(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_write_bool",
        params: &[Abi::Bool, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(WRITES_ARGS)),
    },
    // No `willreturn`: `char_text` aborts on an invalid Unicode scalar value.
    RuntimeFn {
        name: "sisu_write_char",
        params: &[Abi::I32, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: nounwind_memory(WRITES_ARGS),
    },
    RuntimeFn {
        name: "sisu_write_int",
        params: &[Abi::I64, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(WRITES_ARGS)),
    },
    RuntimeFn {
        name: "sisu_write_str",
        params: &[Abi::Ptr, Abi::I64, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(ARGS)),
    },
    RuntimeFn {
        name: "sisu_write_u64",
        params: &[Abi::I64, Abi::Ptr],
        ret: Some(Abi::Ptr),
        attrs: willreturn(nounwind_memory(WRITES_ARGS)),
    },
];

/// `sisu_rc_fault`'s `kind` for a retain of an object whose count is below 1, for a release of
/// one, and for a read of a local after it was moved. The runtime reads `kind` in
/// `sisu_rc_fault` (`crates/runtime/src/lib.rs`).
pub(super) const RC_FAULT_RETAIN: u64 = 0;
pub(super) const RC_FAULT_RELEASE: u64 = 1;
pub(super) const RC_FAULT_MOVED: u64 = 2;

/// `sisu_pad`'s `align`: the text goes on the left, on the right, or in the centre. The runtime
/// reads `align` in `sisu_pad` (`crates/runtime/src/text.rs`).
pub(super) const PAD_LEFT: u64 = 0;
pub(super) const PAD_RIGHT: u64 = 1;
pub(super) const PAD_CENTER: u64 = 2;

/// The size of the runtime's text sink, and where it keeps the length and the capacity of its
/// text. The runtime defines them in `crates/runtime/src/show.rs`, and a test here compares them.
pub(super) const SINK_SIZE: u64 = 48;
pub(super) const SINK_LEN: u64 = 24;
pub(super) const SINK_CAP: u64 = 32;

/// The `kind` of `sisu_panic_range`, a bit set: bits 0 and 1 are the check that failed, `RANGE_*`
/// below are the rest. The runtime defines them in `crates/runtime/src/lib.rs`, and a test here
/// compares them.
pub(super) const RANGE_NEGATIVE_START: u64 = 0;
pub(super) const RANGE_END_PAST_LENGTH: u64 = 1;
pub(super) const RANGE_START_PAST_END: u64 = 2;
pub(super) const RANGE_INSIDE_CHARACTER: u64 = 3;
pub(super) const RANGE_INCLUSIVE: u64 = 4;
pub(super) const RANGE_HAS_END: u64 = 8;
pub(super) const RANGE_STRING: u64 = 16;

/// The ABI signature of a Sisu function, table entry, or indirect call.
/// Parameters follow this order: optional raw receiver pointer, value or in-out `mut` pointer
/// parameters, optional prelude caller site, and optional `sret`.
pub(super) struct CallSig<'a> {
    /// When `true`, parameter 0 is an untyped `ptr` receiver.
    pub(super) raw_receiver: bool,
    /// The Sisu value parameters, excluding any raw receiver.
    pub(super) params: &'a [Type],
    /// One flag per entry in `params`; never includes `raw_receiver`.
    pub(super) muts: &'a [bool],
    /// When `true`, appends `(ptr, i64)` caller location after the value parameters.
    pub(super) prelude_site: bool,
    /// `None` or `Some(Type::UNIT)` lowers to `void`; `by_memory` adds a trailing `sret` pointer.
    pub(super) ret: Option<Type>,
}

impl<'a> CallSig<'a> {
    /// Builds the signature of a direct Sisu function call or definition.
    pub(super) fn for_function(f: &'a mir::Function, param_tys: &'a [Type]) -> Self {
        Self {
            raw_receiver: f.raw_receiver,
            params: param_tys,
            muts: &f.muts,
            prelude_site: f.prelude,
            ret: Some(f.ret),
        }
    }
}

/// The unpacked entry parameters of a function matching a `CallSig`.
/// A `mut` parameter appears in `values` as its raw in-out `ptr`.
pub(super) struct EntryParams<'ctx> {
    pub(super) raw_receiver: Option<PointerValue<'ctx>>,
    pub(super) values: Vec<BasicValueEnum<'ctx>>,
    pub(super) prelude_site: Option<(PointerValue<'ctx>, IntValue<'ctx>)>,
}

/// The callee of an emitted Sisu call.
#[derive(Clone, Copy)]
pub(super) enum CallTarget<'ctx> {
    Direct(FuncId),
    Indirect(PointerValue<'ctx>),
}

/// One argument passed to `emit_call`, matching a parameter in `CallSig`.
#[derive(Clone, Copy)]
pub(super) enum CallArg<'ctx> {
    Value(BasicValueEnum<'ctx>, Type),
    MutSlot(PointerValue<'ctx>),
}

/// How a Sisu value crosses a function boundary (ADR 0029, ADR 0063). `CallSig` with `declare_fn`,
/// `unpack_entry` and `emit_call` owns parameter order across calls. `param_types`, `split` and
/// `join` own how one non-`mut` value crosses a call. An array or a string, or the optional of
/// one, crosses as three scalar parameters: its block, its data and its length. LLVM puts `range`
/// only on an integer, so it is never one struct parameter. A `mut` parameter crosses as one
/// in-out pointer to the caller's slot, mutated in place. A non-`mut` value that stays in memory
/// (`by_memory`) crosses as one pointer to it, which the callee reads and does not write. A result
/// of that kind has no LLVM return value: the last parameter points to the place for it
/// (`function_type`).
impl<'ctx> Codegen<'ctx, '_> {
    /// Builds the LLVM function type for `sig`.
    pub(super) fn call_fn_type(&self, sig: &CallSig<'_>) -> FunctionType<'ctx> {
        debug_assert_eq!(
            sig.params.len(),
            sig.muts.len(),
            "each parameter in `CallSig` should have one `mut` flag"
        );
        let ptr = self.context.ptr_type(AddressSpace::default());
        let mut params: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
        if sig.raw_receiver {
            params.push(ptr.into());
        }
        for (&ty, &is_mut) in sig.params.iter().zip(sig.muts) {
            if is_mut {
                params.push(ptr.into());
            } else {
                params.extend(self.param_types(ty));
            }
        }
        if sig.prelude_site {
            params.push(ptr.into());
            params.push(self.context.i64_type().into());
        }
        self.function_type(sig.ret, params)
    }

    /// Declares `name` with `sig` and `linkage`, and marks `mut` pointer and length attributes.
    pub(super) fn declare_fn(
        &self,
        name: &str,
        sig: &CallSig<'_>,
        linkage: Linkage,
    ) -> FunctionValue<'ctx> {
        let fn_type = self.call_fn_type(sig);
        let function = self.module.add_function(name, fn_type, Some(linkage));
        self.mark_sig_len_params(function, u32::from(sig.raw_receiver), sig.params, sig.muts);
        function
    }

    /// Unpacks the entry parameters of `function` according to `sig`.
    pub(super) fn unpack_entry(
        &self,
        function: FunctionValue<'ctx>,
        sig: &CallSig<'_>,
    ) -> EntryParams<'ctx> {
        debug_assert_eq!(
            sig.params.len(),
            sig.muts.len(),
            "each parameter in `CallSig` should have one `mut` flag"
        );
        let mut parts = function.get_param_iter();
        let raw_receiver = sig.raw_receiver.then(|| {
            parts
                .next()
                .expect("a function with a raw receiver should have parameter 0")
                .into_pointer_value()
        });
        let values = sig
            .params
            .iter()
            .zip(sig.muts)
            .map(|(&ty, &is_mut)| {
                if is_mut {
                    parts
                        .next()
                        .expect("a `mut` parameter should have an in-out pointer")
                } else {
                    let own: Vec<_> = parts.by_ref().take(self.param_types(ty).len()).collect();
                    self.join(ty, &own)
                }
            })
            .collect();
        let prelude_site = sig.prelude_site.then(|| {
            let at = parts
                .next()
                .expect("a prelude function should have its location pointer")
                .into_pointer_value();
            let at_len = parts
                .next()
                .expect("a prelude function should have its location length")
                .into_int_value();
            (at, at_len)
        });
        EntryParams {
            raw_receiver,
            values,
            prelude_site,
        }
    }

    /// A scratch slot for the result of a call that returns a `ret`, and its LLVM type, when the
    /// result stays in memory.
    fn result_slot(&self, ret: Type) -> Option<(PointerValue<'ctx>, BasicTypeEnum<'ctx>)> {
        let ty = self.llvm_type(ret).filter(|&ty| self.by_memory(ty))?;
        Some((self.entry_alloca(ty, "result"), ty))
    }

    /// States to LLVM that the length of `value`, a value returned by a call or filled by
    /// `@sisu_rc.fill.[T]`, is in `[0, len_max_inclusive(ty)]`: a callee's `range` attribute holds
    /// for a parameter and not for a returned struct, so the caller asserts it with one unsigned
    /// compare. Does nothing unless `ty` is an array, a string, or the optional of one.
    pub(super) fn assume_len(&self, ty: Type, value: BasicValueEnum<'ctx>) {
        if !three_words(ty) {
            return;
        }
        self.assume_len_value(ty, self.value_len(value));
    }

    /// Assumes that `len` is within `0..=self.len_max_inclusive(ty)` for a three-word type `ty`.
    pub(super) fn assume_len_value(&self, ty: Type, len: IntValue<'ctx>) {
        let max = self
            .context
            .i64_type()
            .const_int(self.len_max_inclusive(ty), false);
        let in_range = self.int_compare(IntPredicate::ULE, len, max);
        let assume = Intrinsic::find("llvm.assume")
            .and_then(|assume| assume.get_declaration(&self.module, &[]))
            .expect("LLVM should provide `llvm.assume`, which takes no type parameters");
        self.call(assume, &[in_range.into()]);
    }

    /// Emits a direct or indirect call to `target` with `sig`. Splits non-`mut` arguments,
    /// passes in-out pointers for `mut` arguments, and appends caller location and `sret` when
    /// needed.
    pub(super) fn emit_call(
        &self,
        target: CallTarget<'ctx>,
        sig: &CallSig<'_>,
        raw_receiver: Option<PointerValue<'ctx>>,
        args: &[CallArg<'ctx>],
        site: Option<(PointerValue<'ctx>, IntValue<'ctx>)>,
    ) -> Option<BasicValueEnum<'ctx>> {
        debug_assert_eq!(
            sig.raw_receiver,
            raw_receiver.is_some(),
            "a raw receiver should be present only when `sig.raw_receiver` is true"
        );
        debug_assert_eq!(
            sig.params.len(),
            sig.muts.len(),
            "each parameter in `CallSig` should have one `mut` flag"
        );
        debug_assert_eq!(
            args.len(),
            sig.params.len(),
            "a call should pass one argument per signature parameter"
        );
        debug_assert_eq!(
            sig.prelude_site,
            site.is_some(),
            "a prelude site should be present only when `sig.prelude_site` is true"
        );
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> =
            Vec::with_capacity(usize::from(raw_receiver.is_some()) + args.len());
        if let Some(receiver) = raw_receiver {
            call_args.push(receiver.into());
        }
        for (&arg, &is_mut) in args.iter().zip(sig.muts) {
            match arg {
                CallArg::Value(value, ty) => {
                    debug_assert!(
                        !is_mut,
                        "a `mut` parameter should receive `CallArg::MutSlot`"
                    );
                    call_args.extend(self.split(ty, value));
                }
                CallArg::MutSlot(slot) => {
                    debug_assert!(
                        is_mut,
                        "a non-`mut` parameter should receive `CallArg::Value`"
                    );
                    call_args.push(slot.into());
                }
            }
        }
        if let Some((at, at_len)) = site {
            call_args.push(at.into());
            call_args.push(at_len.into());
        }
        let result_slot = sig.ret.and_then(|ret| self.result_slot(ret));
        if let Some((slot, _)) = result_slot {
            call_args.push(slot.into());
        }
        let call = match target {
            CallTarget::Direct(func) => {
                let callee = self.functions[func.0];
                debug_assert_eq!(
                    call_args.len(),
                    callee.count_params() as usize,
                    "a call should pass every parameter; a prelude function takes its caller's location too"
                );
                debug_assert!(
                    self.refers_only_to_exported(func),
                    "`{}` is not defined in unit {} and is not exported, so the link would fail",
                    self.mir.functions[func.0].name,
                    self.unit.index
                );
                self.builder
                    .build_call(callee, &call_args, "call")
                    .expect(POSITIONED)
            }
            CallTarget::Indirect(entry) => {
                let fn_type = self.call_fn_type(sig);
                debug_assert_eq!(
                    call_args.len(),
                    fn_type.count_param_types() as usize,
                    "an indirect call should pass every parameter"
                );
                self.builder
                    .build_indirect_call(fn_type, entry, &call_args, "dyn")
                    .expect(POSITIONED)
            }
        };
        if let Some((slot, ty)) = result_slot {
            Some(self.in_memory(slot, ty))
        } else {
            call.try_as_basic_value().basic().inspect(|&result| {
                self.assume_len(
                    sig.ret
                        .expect("a call with a basic return value should have a return type"),
                    result,
                );
            })
        }
    }

    /// The LLVM types of the parameters that one value of type `ty` takes, in order.
    pub(super) fn param_types(&self, ty: Type) -> Vec<BasicMetadataTypeEnum<'ctx>> {
        if three_words(ty) {
            return (self.value_type().get_field_types().into_iter())
                .map(Into::into)
                .collect();
        }
        let part = self.llvm_type(ty).expect(
            "the checker should reject a `never` parameter, so each parameter has a value type",
        );
        if self.by_memory(part) {
            return vec![self.context.ptr_type(AddressSpace::default()).into()];
        }
        vec![part.into()]
    }

    /// The LLVM type of a function that returns a `ret`, with the parameters `params`. A function
    /// that returns `unit` returns `void`: its call has no value.
    pub(super) fn function_type(
        &self,
        ret: Option<Type>,
        mut params: Vec<BasicMetadataTypeEnum<'ctx>>,
    ) -> FunctionType<'ctx> {
        let void = self.context.void_type();
        match (ret.filter(|&ret| ret != Type::UNIT)).and_then(|ret| self.llvm_type(ret)) {
            Some(ret) if self.by_memory(ret) => {
                params.push(self.context.ptr_type(AddressSpace::default()).into());
                void.fn_type(&params, false)
            }
            Some(ret) => ret.fn_type(&params, false),
            None => void.fn_type(&params, false),
        }
    }

    /// The arguments that pass `value`, of type `ty`, at a call: one for each of `param_types`.
    pub(super) fn split(
        &self,
        ty: Type,
        value: BasicValueEnum<'ctx>,
    ) -> Vec<BasicMetadataValueEnum<'ctx>> {
        debug_assert_eq!(
            self.llvm_type(ty),
            Some(self.memory_type(value).unwrap_or_else(|| value.get_type())),
            "a value should have the LLVM type of its Sisu type"
        );
        if three_words(ty) {
            return vec![
                self.value_block(value).into(),
                self.value_data(value).into(),
                self.value_len(value).into(),
            ];
        }
        vec![value.into()]
    }

    /// The value of type `ty` that the parameters `parts` of a function hold at its entry: the
    /// inverse of `split`, with one part for each of `param_types`.
    pub(super) fn join(&self, ty: Type, parts: &[BasicValueEnum<'ctx>]) -> BasicValueEnum<'ctx> {
        debug_assert_eq!(
            parts.len(),
            self.param_types(ty).len(),
            "a value should be joined from one part for each of its parameter types"
        );
        debug_assert!(
            self.builder
                .get_insert_block()
                .is_some_and(|block| block.get_terminator().is_none()),
            "`join` may emit instructions, so the builder should be in an open block"
        );
        if three_words(ty) {
            return self.make_value(
                parts[0].into_pointer_value(),
                parts[1].into_pointer_value(),
                parts[2].into_int_value(),
            );
        }
        match self.llvm_type(ty).filter(|&part| self.by_memory(part)) {
            Some(part) => self.in_memory(parts[0].into_pointer_value(), part),
            None => parts[0],
        }
    }

    /// The values of the parameters of `function` from the `first`, one for each of `tys`:
    /// `join` of the parts of each.
    pub(super) fn joined_params(
        &self,
        function: FunctionValue<'ctx>,
        first: u32,
        tys: &[Type],
    ) -> Vec<BasicValueEnum<'ctx>> {
        let mut parts = function.get_param_iter().skip(first as usize);
        tys.iter()
            .map(|&ty| {
                let own: Vec<_> = parts.by_ref().take(self.param_types(ty).len()).collect();
                self.join(ty, &own)
            })
            .collect()
    }

    /// Gives the length parameter of each array or string value in `tys` the facts that a length
    /// has: `noundef`, and `range(i64 0, max_inclusive + 1)`, as `mark_len_range` gives a length
    /// that is loaded. The parameters of `tys` start at parameter `first` of `function`, as
    /// `joined_params` reads them.
    pub(super) fn mark_len_params(&self, function: FunctionValue<'ctx>, first: u32, tys: &[Type]) {
        self.mark_sig_len_params(function, first, tys, &[]);
    }

    /// Marks parameter attributes for a `CallSig`: `noalias`, `nonnull`, and `noundef` on each
    /// in-out `mut` pointer, plus `writable` and `dereferenceable(size)` when `size > 0`, and
    /// length facts on non-`mut` array and string parameters.
    fn mark_sig_len_params(
        &self,
        function: FunctionValue<'ctx>,
        first: u32,
        tys: &[Type],
        muts: &[bool],
    ) {
        let mut at = first;
        for (i, &ty) in tys.iter().enumerate() {
            if muts.get(i).copied().unwrap_or(false) {
                let param = AttributeLoc::Param(at);
                for name in ["noalias", "nonnull", "noundef"] {
                    function.add_attribute(
                        param,
                        self.context
                            .create_enum_attribute(Attribute::get_named_enum_kind_id(name), 0),
                    );
                }
                let size = self
                    .llvm_type(ty)
                    .map_or(0, |llvm_ty| self.target_data.get_abi_size(&llvm_ty));
                if size > 0 {
                    function.add_attribute(
                        param,
                        self.context.create_enum_attribute(
                            Attribute::get_named_enum_kind_id("writable"),
                            0,
                        ),
                    );
                    function.add_attribute(
                        param,
                        self.context.create_enum_attribute(
                            Attribute::get_named_enum_kind_id("dereferenceable"),
                            size,
                        ),
                    );
                }
                at += 1;
                continue;
            }
            let count = u32::try_from(self.param_types(ty).len())
                .expect("a value should take few parameters");
            if three_words(ty) {
                let len = AttributeLoc::Param(at + count - 1);
                function.add_attribute(
                    len,
                    self.context
                        .create_enum_attribute(Attribute::get_named_enum_kind_id("noundef"), 0),
                );
                function.add_attribute(
                    len,
                    len_range_attr(&self.context, self.len_max_inclusive(ty)),
                );
            }
            at += count;
        }
    }
}

/// The attribute `range(i64 0, max_inclusive + 1)`: a length in `[0, max_inclusive]`. Inkwell
/// 0.11.0 has no constructor for a constant-range attribute, so this calls the `llvm-sys` that
/// inkwell re-exports. Do not format the attribute with `{:?}`: inkwell's `Debug` of an `Attribute`
/// panics for one that is not a string, enum or type attribute (`attributes.rs`).
#[expect(
    unsafe_code,
    reason = "inkwell has no constructor for a constant-range attribute, so this calls its llvm-sys"
)]
fn len_range_attr<'ctx>(context: &impl AsContextRef<'ctx>, max_inclusive: u64) -> Attribute {
    const BITS: u32 = 64;
    debug_assert!(
        max_inclusive <= i64::MAX.cast_unsigned(),
        "length range upper bound must fit in i64: {max_inclusive}"
    );
    let lower = [0_u64];
    // The upper bound is exclusive and wraps: for `i64::MAX`, `1 << 63` is 2^63, which LLVM prints
    // as `i64 -9223372036854775808`.
    let upper = [max_inclusive.wrapping_add(1)];
    // SAFETY: `context` is a live context, and `lower` and `upper` each hold the one word that
    // `BITS` bits need, as `LLVMCreateConstantRangeAttribute` reads.
    let raw = unsafe {
        inkwell::llvm_sys::core::LLVMCreateConstantRangeAttribute(
            context.as_ctx_ref(),
            Attribute::get_named_enum_kind_id("range"),
            BITS,
            lower.as_ptr(),
            upper.as_ptr(),
        )
    };
    // SAFETY: `raw` is the valid, non-null attribute that LLVM just made in `context`.
    unsafe { Attribute::new(raw) }
}

/// The attribute `range(i64 0, 2^63)`: a value that is not negative.
fn non_negative<'ctx>(context: &impl AsContextRef<'ctx>) -> Attribute {
    len_range_attr(context, i64::MAX.cast_unsigned())
}

/// The row of `RUNTIME` or `ALLOCATOR_RUNTIME` named `name`.
pub(super) fn row(name: &str) -> &'static RuntimeFn {
    RUNTIME
        .iter()
        .chain(ALLOCATOR_RUNTIME)
        .find(|row| row.name == name)
        .unwrap_or_else(|| {
            panic!("{name} should be a row of abi::RUNTIME or abi::ALLOCATOR_RUNTIME")
        })
}

/// Declares libc `memcmp(ptr, ptr, size_t) -> i32` in `module`, or returns its existing
/// declaration. LLVM's `InferFunctionAttrs`, `SimplifyLibCalls`, and `ExpandMemCmpPass` recognize
/// `@memcmp`, infer its attributes, and fold small constant-length equality checks into inline
/// loads.
pub(super) fn declare_memcmp<'ctx>(module: &Module<'ctx>) -> FunctionValue<'ctx> {
    module.get_function("memcmp").unwrap_or_else(|| {
        let context = module.get_context();
        let ptr_type = context.ptr_type(AddressSpace::default());
        let fn_type = context.i32_type().fn_type(
            &[ptr_type.into(), ptr_type.into(), context.i64_type().into()],
            false,
        );
        module.add_function("memcmp", fn_type, None)
    })
}

/// Declares `row`'s function in `module`, with its types and attributes.
pub(super) fn declare<'ctx>(module: &Module<'ctx>, row: &RuntimeFn) -> FunctionValue<'ctx> {
    let context = module.get_context();
    let params: Vec<BasicMetadataTypeEnum<'_>> = row
        .params
        .iter()
        .map(|abi| abi.llvm_type(context).into())
        .collect();
    let fn_type = match row.ret {
        Some(ret) => ret.llvm_type(context).fn_type(&params, false),
        None => context.void_type().fn_type(&params, false),
    };
    let function = module.add_function(row.name, fn_type, None);
    let attribute =
        |name, value| context.create_enum_attribute(Attribute::get_named_enum_kind_id(name), value);
    for (i, abi) in (0..).zip(row.params) {
        if matches!(abi, Abi::Bool | Abi::U8) {
            function.add_attribute(AttributeLoc::Param(i), attribute("zeroext", 0));
        }
    }
    if row.attrs.nounwind {
        function.add_attribute(AttributeLoc::Function, attribute("nounwind", 0));
    }
    if let Some(memory) = row.attrs.memory {
        function.add_attribute(AttributeLoc::Function, attribute("memory", memory));
    }
    if row.attrs.returns_len {
        function.add_attribute(AttributeLoc::Return, non_negative(&context));
    }
    if row.attrs.noreturn {
        function.add_attribute(AttributeLoc::Function, attribute("noreturn", 0));
    }
    if row.attrs.cold {
        function.add_attribute(AttributeLoc::Function, attribute("cold", 0));
    }
    if row.attrs.willreturn {
        function.add_attribute(AttributeLoc::Function, attribute("willreturn", 0));
    }
    let family = |name| context.create_string_attribute("alloc-family", name);
    // LLVM 23 `packAllocSizeArgs(elem, std::nullopt)`: `(elem << 32) | u32::MAX`.
    let allocsize = |elem: u64| (elem << 32) | u64::from(u32::MAX);
    match row.attrs.allocator {
        Allocator::None => {}
        Allocator::Alloc => {
            function.add_attribute(AttributeLoc::Return, attribute("noalias", 0));
            function.add_attribute(AttributeLoc::Return, attribute("nonnull", 0));
            // `AllocFnKind` `Alloc` 1 | `Uninitialized` 8.
            function.add_attribute(AttributeLoc::Function, attribute("allockind", 0b1001));
            function.add_attribute(AttributeLoc::Function, family("sisu"));
        }
        Allocator::AllocFast | Allocator::AllocFastZeroed => {
            function.add_attribute(AttributeLoc::Return, attribute("noalias", 0));
            function.add_attribute(AttributeLoc::Return, attribute("nonnull", 0));
            function.add_attribute(AttributeLoc::Return, attribute("align", 8));
            let kind = if row.attrs.allocator == Allocator::AllocFastZeroed {
                // `AllocFnKind` `Alloc` (1 << 0) | `Zeroed` (1 << 4).
                0b1_0001
            } else {
                // `AllocFnKind` `Alloc` (1 << 0) | `Uninitialized` (1 << 3).
                0b0_1001
            };
            function.add_attribute(AttributeLoc::Function, attribute("allockind", kind));
            function.add_attribute(AttributeLoc::Function, attribute("allocsize", allocsize(0)));
            function.add_attribute(AttributeLoc::Function, family("sisu-fast"));
        }
        Allocator::Free(name) => {
            function.add_attribute(AttributeLoc::Param(0), attribute("allocptr", 0));
            // `CaptureComponents::None`.
            function.add_attribute(AttributeLoc::Param(0), attribute("captures", 0));
            // `AllocFnKind` `Free` 4.
            function.add_attribute(AttributeLoc::Function, attribute("allockind", 0b100));
            function.add_attribute(AttributeLoc::Function, family(name));
        }
        Allocator::Realloc => {
            function.add_attribute(AttributeLoc::Return, attribute("noalias", 0));
            function.add_attribute(AttributeLoc::Return, attribute("nonnull", 0));
            function.add_attribute(AttributeLoc::Function, attribute("allocsize", allocsize(3)));
        }
    }
    function
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use inkwell::context::Context;
    use inkwell::values::AnyValue;
    use std::collections::BTreeSet;

    /// Every `crates/runtime/src/*.rs`, parsed.
    fn runtime_files() -> Vec<syn::File> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../runtime/src");
        let files: Vec<syn::File> = std::fs::read_dir(dir)
            .expect("the runtime's source directory should be readable")
            .map(|entry| {
                entry
                    .expect("a runtime source entry should be readable")
                    .path()
            })
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .map(|path| {
                let source = std::fs::read_to_string(&path).expect("a runtime file should read");
                syn::parse_file(&source).expect("a runtime file should parse")
            })
            .collect();
        assert!(!files.is_empty(), "no runtime source under {dir}");
        files
    }

    /// The signatures of the functions in `items` that carry `#[unsafe(no_mangle)]` or
    /// `#[cfg_attr(not(test), unsafe(no_mangle))]`, in inline modules too.
    fn runtime_exports(items: &[syn::Item]) -> Vec<&syn::Signature> {
        let is_unsafe_no_mangle = |list: &syn::MetaList| {
            list.path.is_ident("unsafe") && list.tokens.to_string() == "no_mangle"
        };
        let no_mangle = |attr: &syn::Attribute| match &attr.meta {
            syn::Meta::List(list) if is_unsafe_no_mangle(list) => true,
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|args| {
                    args.iter().skip(1).any(
                        |meta| matches!(meta, syn::Meta::List(inner) if is_unsafe_no_mangle(inner)),
                    )
                }),
            _ => false,
        };
        items
            .iter()
            .flat_map(|item| match item {
                syn::Item::Fn(function) if function.attrs.iter().any(no_mangle) => {
                    vec![&function.sig]
                }
                syn::Item::Mod(module) => module
                    .content
                    .as_ref()
                    .map_or_else(Vec::new, |(_, items)| runtime_exports(items)),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The `Abi` of the Rust type `ty`, if it has one.
    fn abi_of(ty: &syn::Type) -> Option<Abi> {
        match ty {
            syn::Type::Ptr(_) => Some(Abi::Ptr),
            // `extern fn` with no name is `extern "C" fn`.
            syn::Type::FnPtr(f)
                if f.abi
                    .as_ref()
                    .is_some_and(|abi| abi.name.as_ref().is_none_or(|n| n.value() == "C")) =>
            {
                Some(Abi::Ptr)
            }
            syn::Type::Path(path) => match path.path.segments.last()?.ident.to_string().as_str() {
                "i64" | "u64" | "usize" | "isize" => Some(Abi::I64),
                "i32" | "u32" => Some(Abi::I32),
                "u8" => Some(Abi::U8),
                "bool" => Some(Abi::Bool),
                "f32" => Some(Abi::F32),
                "f64" => Some(Abi::F64),
                _ => None,
            },
            _ => None,
        }
    }

    #[test]
    fn every_runtime_export_has_a_row_and_every_row_an_export() {
        let files = runtime_files();
        let exports: BTreeSet<String> = files
            .iter()
            .flat_map(|file| runtime_exports(&file.items))
            .map(|sig| sig.ident.to_string())
            .collect();
        let rows: BTreeSet<String> = RUNTIME.iter().map(|row| row.name.to_owned()).collect();
        assert_eq!(
            rows.len(),
            RUNTIME.len(),
            "RUNTIME has a duplicated row: `row()` would return only the first",
        );
        assert!(
            exports == rows,
            "exports with no row: {:?}; rows with no export: {:?}",
            exports.difference(&rows).collect::<Vec<_>>(),
            rows.difference(&exports).collect::<Vec<_>>(),
        );
    }

    fn assert_row_matches_sig(sig: &syn::Signature, context: &str) {
        let name = sig.ident.to_string();
        let row = row(&name);
        let params: Vec<Abi> = (1..)
            .zip(&sig.inputs)
            .map(|(position, input)| {
                let syn::FnArg::Typed(input) = input else {
                    panic!("{context}: {name}: parameter {position} is a `self` receiver");
                };
                abi_of(&input.ty).unwrap_or_else(|| {
                    panic!("{context}: {name}: parameter {position} has a type with no Abi")
                })
            })
            .collect();
        let (ret, noreturn) = match &sig.output {
            syn::ReturnType::Default => (None, false),
            syn::ReturnType::Type(_, ty) if matches!(**ty, syn::Type::Never(_)) => (None, true),
            syn::ReturnType::Type(_, ty) => {
                let abi = abi_of(ty)
                    .unwrap_or_else(|| panic!("{context}: {name}: the return type has no Abi"));
                (Some(abi), false)
            }
        };
        assert_eq!(row.params, params, "{context}: {name}: parameters");
        assert_eq!(row.ret, ret, "{context}: {name}: return value");
        assert_eq!(row.attrs.noreturn, noreturn, "{context}: {name}: noreturn");
    }

    #[test]
    fn each_row_should_match_its_rust_signature() {
        let files = runtime_files();
        for sig in files.iter().flat_map(|file| runtime_exports(&file.items)) {
            assert_row_matches_sig(sig, "runtime");
        }
    }

    #[test]
    fn declare_should_emit_the_attributes_from_each_row() {
        let context = Context::create();
        let module = context.create_module("abi");
        let print_bool = declare(&module, row("sisu_print_bool"))
            .print_to_string()
            .to_string();
        for wanted in ["zeroext", "nounwind", "memory("] {
            assert!(
                print_bool.contains(wanted),
                "missing {wanted:?} in\n{print_bool}"
            );
        }
        let panic = declare(&module, row("sisu_panic"))
            .print_to_string()
            .to_string();
        assert!(
            panic.contains("noreturn"),
            "missing \"noreturn\" in\n{panic}"
        );
        for name in ["sisu_alloc_small", "sisu_alloc_fast"] {
            let alloc = declare(&module, row(name)).print_to_string().to_string();
            for wanted in [
                "noalias",
                "nonnull",
                "align 8",
                "nounwind",
                "allockind(\"alloc,uninitialized\")",
                "allocsize(0)",
                "memory(inaccessiblemem: readwrite, errnomem: readwrite)",
            ] {
                assert!(
                    alloc.contains(wanted),
                    "{name}: missing {wanted:?} in\n{alloc}"
                );
            }
            assert!(
                !alloc.contains("willreturn"),
                "{name}: allocator can abort on OOM, so it must not carry willreturn\n{alloc}"
            );
        }
        let zeroed = declare(&module, row("sisu_alloc_zeroed"))
            .print_to_string()
            .to_string();
        for wanted in [
            "noalias",
            "nonnull",
            "align 8",
            "nounwind",
            "allockind(\"alloc,zeroed\")",
            "allocsize(0)",
            "memory(inaccessiblemem: readwrite, errnomem: readwrite)",
        ] {
            assert!(
                zeroed.contains(wanted),
                "sisu_alloc_zeroed: missing {wanted:?} in\n{zeroed}"
            );
        }
        assert!(
            !zeroed.contains("willreturn"),
            "sisu_alloc_zeroed: allocator can abort on OOM, so it must not carry willreturn\n{zeroed}"
        );
        let free = declare(&module, row("sisu_free_fast"))
            .print_to_string()
            .to_string();
        for wanted in [
            "allocptr",
            "captures(none)",
            "nounwind",
            "willreturn",
            "allockind(\"free\")",
            "memory(argmem: readwrite, inaccessiblemem: readwrite, errnomem: readwrite)",
        ] {
            assert!(free.contains(wanted), "missing {wanted:?} in\n{free}");
        }
        let full = module.print_to_string().to_string();
        for name in [
            "sisu_alloc_small",
            "sisu_alloc_fast",
            "sisu_alloc_zeroed",
            "sisu_free_fast",
        ] {
            let (_, attrs) = decl_and_attrs(&full, name);
            assert!(
                attrs.contains("\"alloc-family\"=\"sisu-fast\""),
                "{name}: missing alloc-family in {attrs}"
            );
        }
    }

    /// Returns the declaration line and attribute group body for `name` in `ir`.
    fn decl_and_attrs(ir: &str, name: &str) -> (String, String) {
        let decl = ir
            .lines()
            .find(|line| line.starts_with("declare ") && line.contains(&format!("@{name}(")))
            .unwrap_or_else(|| panic!("missing declaration for {name} in\n{ir}"));
        let group = decl
            .split_whitespace()
            .last()
            .filter(|tok| tok.starts_with('#'))
            .unwrap_or_else(|| panic!("missing attribute group on {decl}"));
        let attrs = ir
            .lines()
            .find(|line| line.starts_with(&format!("attributes {group} =")))
            .unwrap_or_else(|| panic!("missing {group} body in\n{ir}"));
        (decl.to_owned(), attrs.to_owned())
    }

    /// GIVEN the allocator runtime rows (`sisu_alloc`, `sisu_free`, `sisu_realloc`)
    /// WHEN `declare` emits their LLVM declarations
    /// THEN each carries its exact allocator and `memory` attributes and omits unsafe ones
    #[test]
    fn declare_should_emit_audited_allocator_attributes() {
        let context = Context::create();
        let module = context.create_module("abi_alloc");
        for name in ["sisu_alloc", "sisu_free", "sisu_realloc"] {
            declare(&module, row(name));
        }
        let full = module.print_to_string().to_string();

        let (alloc_decl, alloc_attrs) = decl_and_attrs(&full, "sisu_alloc");
        assert!(
            alloc_decl.contains("noalias nonnull ptr @sisu_alloc("),
            "{alloc_decl}"
        );
        for wanted in [
            "nounwind",
            "allockind(\"alloc,uninitialized\")",
            "memory(inaccessiblemem: readwrite, errnomem: readwrite)",
            "\"alloc-family\"=\"sisu\"",
        ] {
            assert!(
                alloc_attrs.contains(wanted),
                "sisu_alloc: missing {wanted:?} in {alloc_attrs}"
            );
        }
        assert!(!alloc_attrs.contains("willreturn"), "{alloc_attrs}");

        let (free_decl, free_attrs) = decl_and_attrs(&full, "sisu_free");
        assert!(
            free_decl.contains("ptr allocptr captures(none)"),
            "{free_decl}"
        );
        for wanted in [
            "nounwind",
            "willreturn",
            "allockind(\"free\")",
            "memory(argmem: readwrite, inaccessiblemem: readwrite, errnomem: readwrite)",
            "\"alloc-family\"=\"sisu\"",
        ] {
            assert!(
                free_attrs.contains(wanted),
                "sisu_free: missing {wanted:?} in {free_attrs}"
            );
        }

        let (realloc_decl, realloc_attrs) = decl_and_attrs(&full, "sisu_realloc");
        assert!(
            realloc_decl.contains("noalias nonnull ptr @sisu_realloc(ptr, i64, i64, i64)"),
            "{realloc_decl}"
        );
        for wanted in [
            "nounwind",
            "allocsize(3)",
            "memory(argmem: readwrite, inaccessiblemem: readwrite, errnomem: readwrite)",
        ] {
            assert!(
                realloc_attrs.contains(wanted),
                "sisu_realloc: missing {wanted:?} in {realloc_attrs}"
            );
        }
        for forbidden in ["willreturn", "allockind", "alloc-family"] {
            assert!(
                !realloc_attrs.contains(forbidden),
                "sisu_realloc: must not carry {forbidden:?} in {realloc_attrs}"
            );
        }
    }

    /// GIVEN the format, pad and UTF-8 runtime rows
    /// WHEN `declare` emits their LLVM declarations
    /// THEN each carries its audited `memory`, `nounwind` and `willreturn` attributes
    #[test]
    fn declare_should_emit_audited_format_and_utf8_attributes() {
        let context = Context::create();
        let module = context.create_module("abi_format_utf8");
        for name in [
            "sisu_write_int",
            "sisu_write_bool",
            "sisu_write_f32",
            "sisu_write_f64",
            "sisu_write_f64_fixed",
            "sisu_write_char",
            "sisu_write_str",
            "sisu_pad",
            "sisu_utf8_count",
            "sisu_utf8_len",
            "sisu_utf8_decode",
            "sisu_utf8_encode",
        ] {
            declare(&module, row(name));
        }
        let full = module.print_to_string().to_string();

        for name in [
            "sisu_write_int",
            "sisu_write_bool",
            "sisu_write_f32",
            "sisu_write_f64",
            "sisu_write_f64_fixed",
        ] {
            let (_, attrs) = decl_and_attrs(&full, name);
            for wanted in ["nounwind", "willreturn", "memory(argmem: write)"] {
                assert!(
                    attrs.contains(wanted),
                    "{name}: missing {wanted:?} in {attrs}"
                );
            }
        }
        let (_, write_char_attrs) = decl_and_attrs(&full, "sisu_write_char");
        for wanted in ["nounwind", "memory(argmem: write)"] {
            assert!(
                write_char_attrs.contains(wanted),
                "sisu_write_char: missing {wanted:?} in {write_char_attrs}"
            );
        }
        assert!(
            !write_char_attrs.contains("willreturn"),
            "{write_char_attrs}"
        );

        for name in ["sisu_write_str", "sisu_pad"] {
            let (_, attrs) = decl_and_attrs(&full, name);
            for wanted in ["nounwind", "willreturn", "memory(argmem: readwrite)"] {
                assert!(
                    attrs.contains(wanted),
                    "{name}: missing {wanted:?} in {attrs}"
                );
            }
        }

        for name in ["sisu_utf8_count", "sisu_utf8_len"] {
            let (decl, attrs) = decl_and_attrs(&full, name);
            assert!(
                decl.contains("range(i64 0, -9223372036854775808)"),
                "{name}: {decl}"
            );
            for wanted in ["nounwind", "memory(argmem: read)"] {
                assert!(
                    attrs.contains(wanted),
                    "{name}: missing {wanted:?} in {attrs}"
                );
            }
            assert!(!attrs.contains("willreturn"), "{name}: {attrs}");
        }

        for name in ["sisu_utf8_decode", "sisu_utf8_encode"] {
            let (_, attrs) = decl_and_attrs(&full, name);
            for wanted in ["nounwind", "memory(argmem: readwrite)"] {
                assert!(
                    attrs.contains(wanted),
                    "{name}: missing {wanted:?} in {attrs}"
                );
            }
            assert!(!attrs.contains("willreturn"), "{name}: {attrs}");
        }
    }

    #[test]
    fn allocator_archives_should_export_every_fast_allocator_row() {
        let rows: BTreeSet<String> = ALLOCATOR_RUNTIME
            .iter()
            .map(|row| row.name.to_owned())
            .collect();
        assert_eq!(rows.len(), ALLOCATOR_RUNTIME.len());
        for path in [
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../runtime-mimalloc/src/lib.rs"
            ),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../runtime-system/src/lib.rs"),
        ] {
            let source =
                std::fs::read_to_string(path).expect("allocator archive source should read");
            let file = syn::parse_file(&source).expect("allocator archive source should parse");
            let exports: Vec<_> = runtime_exports(&file.items)
                .into_iter()
                // Compiler hook for sysroot `alloc`/`compiler_builtins` unwind metadata, not a
                // Sisu runtime ABI function.
                .filter(|sig| sig.ident != "rust_eh_personality")
                .collect();
            let names: BTreeSet<String> = exports.iter().map(|sig| sig.ident.to_string()).collect();
            assert_eq!(names, rows, "{path}");
            for sig in exports {
                assert_row_matches_sig(sig, path);
            }
        }
    }

    fn is_size_of_usize(expr: &syn::Expr) -> bool {
        let syn::Expr::Call(call) = expr else {
            return false;
        };
        if !call.args.is_empty() {
            return false;
        }
        let syn::Expr::Path(func) = &*call.func else {
            return false;
        };
        if func.qself.is_some()
            || func.path.leading_colon.is_some()
            || func.path.segments.len() != 1
        {
            return false;
        }
        let Some(seg) = func.path.segments.first() else {
            return false;
        };
        if seg.ident != "size_of" {
            return false;
        }
        let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
            return false;
        };
        args.args.len() == 1
            && matches!(
                args.args.first(),
                Some(syn::GenericArgument::Type(syn::Type::Path(ty)))
                    if ty.qself.is_none() && ty.path.is_ident("usize")
            )
    }

    #[test]
    fn small_alloc_words_should_match_allocator_archives() {
        for path in [
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../runtime-mimalloc/src/lib.rs"
            ),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../runtime-system/src/lib.rs"),
        ] {
            let source =
                std::fs::read_to_string(path).expect("allocator archive source should read");
            let file = syn::parse_file(&source).expect("allocator archive source should parse");
            let item = file
                .items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Const(item) if item.ident == "SMALL_SIZE_MAX" => Some(item),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{path}: should define `const SMALL_SIZE_MAX: usize`"));
            assert!(
                matches!(
                    &*item.ty,
                    syn::Type::Path(ty) if ty.qself.is_none() && ty.path.is_ident("usize")
                ),
                "{path}: `SMALL_SIZE_MAX` should have type `usize`"
            );
            let syn::Expr::Binary(bin) = &*item.expr else {
                panic!("{path}: `SMALL_SIZE_MAX` should be `<words> * size_of::<usize>()`");
            };
            assert!(
                matches!(bin.op, syn::BinOp::Mul(_)),
                "{path}: `SMALL_SIZE_MAX` should use `*`"
            );
            assert!(
                is_size_of_usize(&bin.right),
                "{path}: `SMALL_SIZE_MAX` right side should be `size_of::<usize>()`"
            );
            let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Int(number),
                ..
            }) = &*bin.left
            else {
                panic!("{path}: `SMALL_SIZE_MAX` left side should be an integer literal");
            };
            let words: u64 = number
                .base10_parse()
                .expect("SMALL_SIZE_MAX word count should parse");
            assert_eq!(
                words,
                super::super::SMALL_ALLOC_WORDS,
                "{path}: SMALL_SIZE_MAX word count"
            );
        }
    }

    /// The kinds of `sisu_panic_range` in `RANGE_*` are the runtime's.
    #[test]
    fn range_kinds_should_match_the_runtime() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../runtime/src/lib.rs");
        let source = std::fs::read_to_string(dir).expect("the runtime's lib.rs should read");
        let file = syn::parse_file(&source).expect("lib.rs should parse");
        let constant = |name: &str| -> u64 {
            file.items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Const(item) if item.ident == name => match &*item.expr {
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Int(number),
                            ..
                        }) => Some(number.base10_parse().expect("a kind should parse")),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_else(|| panic!("lib.rs should define {name} as a number"))
        };
        assert_eq!(constant("RANGE_NEGATIVE_START"), RANGE_NEGATIVE_START);
        assert_eq!(constant("RANGE_END_PAST_LENGTH"), RANGE_END_PAST_LENGTH);
        assert_eq!(constant("RANGE_START_PAST_END"), RANGE_START_PAST_END);
        assert_eq!(constant("RANGE_INSIDE_CHARACTER"), RANGE_INSIDE_CHARACTER);
        assert_eq!(constant("RANGE_INCLUSIVE"), RANGE_INCLUSIVE);
        assert_eq!(constant("RANGE_HAS_END"), RANGE_HAS_END);
        assert_eq!(constant("RANGE_STRING"), RANGE_STRING);
    }

    /// The numbers of the sink in `SINK_SIZE`, `SINK_LEN` and `SINK_CAP` are the runtime's.
    #[test]
    fn sink_numbers_should_match_the_runtime() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../runtime/src/show.rs");
        let source = std::fs::read_to_string(dir).expect("the runtime's show.rs should read");
        let file = syn::parse_file(&source).expect("show.rs should parse");
        let constant = |name: &str| -> u64 {
            file.items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Const(item) if item.ident == name => match &*item.expr {
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Int(number),
                            ..
                        }) => Some(number.base10_parse().expect("a sink number should parse")),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_else(|| panic!("show.rs should define {name} as a number"))
        };
        assert_eq!(constant("SINK_SIZE"), SINK_SIZE);
        assert_eq!(constant("SINK_LEN"), SINK_LEN);
        assert_eq!(constant("SINK_CAP"), SINK_CAP);
    }
}
