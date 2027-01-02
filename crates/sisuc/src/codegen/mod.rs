//! Builds LLVM IR through inkwell and writes it out as a native object file. Each mir function
//! (`crate::mir`) becomes one LLVM function, and each of its blocks one LLVM block; the
//! emitters in the submodules build the code of each statement, rvalue and terminator.

mod abi;
mod any;
mod arith;
mod array;
mod closure;
mod deep;
mod enums;
mod io;
mod layout;
mod matching;
mod math;
mod rc;
mod show;
mod string;
mod structs;
pub(crate) mod units;

#[cfg(test)]
pub(crate) use string::LEN_WORDS;

use rustc_hash::FxHashMap;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::sync::Arc;

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::memory_buffer::MemoryBuffer;
use inkwell::module::{Linkage, Module};
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetData, TargetMachine,
};
use inkwell::types::{AnyTypeEnum, BasicType, BasicTypeEnum, IntType, StructType};
use inkwell::values::{
    AsValueRef, BasicMetadataValueEnum, BasicValue, BasicValueEnum, FunctionValue, GlobalValue,
    InstructionOpcode, IntValue, MetadataValue, PhiValue, PointerValue,
};
use inkwell::{AddressSpace, GlobalVisibility, IntPredicate, OptimizationLevel};

use self::abi::{CallArg, CallSig, CallTarget};
use self::array::element_of;
use self::enums::{Component, EnumLayout, boxed_type};
use self::layout::{Niche, tbaa_tag};
use self::rc::Helper;
use self::structs::StructLayout;
use self::units::{Placement, Unit};
use crate::Sanitizer;
use crate::mir::{
    self, BlockId, Const, Operand, Place, Projection, Rvalue, Side, Statement, Terminator,
};
use crate::number;
use crate::source::{LineIndex, Span};
use crate::tir::{
    CompileMode, EnumId, FuncId, Inline, Inlining, InterfaceId, LocalId, Program, Stream, StructId,
    Type, TypeArgs, TypeKind, UnaryOp,
};

/// An unsigned integer constant of `ty` for `index`.
fn int_const(ty: IntType<'_>, index: usize) -> IntValue<'_> {
    let index = u64::try_from(index).expect("an index should fit in a `u64`");
    ty.const_int(index, false)
}

/// The `expect` message for a builder call: codegen positions the builder before it emits code.
const POSITIONED: &str =
    "the builder should be positioned in a block while a function body is emitted";

/// At `-O0`, a block ends with a `br` to a new block after this many statements and parts (see
/// `cut_long_block`). LLVM's fast instruction selector gives the rest of a block to the slow one
/// at the first instruction it cannot select, such as an `insertvalue`. The slow selector and the
/// fast register allocator then take time that grows faster than the size of the block. A short
/// block bounds that time.
const BLOCK_CUT: u32 = 256;

#[cfg(test)]
thread_local! {
    /// How many class fields and enum payload fields the reflexivity analysis has read on this
    /// thread.
    static TYPE_READS: Cell<usize> = const { Cell::new(0) };
    /// How many token places and rest places a `take_apart` has visited on this thread.
    static TAKE_APART_PROBES: Cell<usize> = const { Cell::new(0) };
    /// How many calls of the lookups of a component have happened on this thread. The tick counts
    /// the enums that `components` builds the table from. It also counts each call of the one
    /// lookup helper, `member_position`, and not the steps inside it.
    static MEMBER_SCANS: Cell<usize> = const { Cell::new(0) };
    /// How many blocks `tail_return` and `empty_goto_ends` have walked, and how many statements
    /// `tail_return` has read, on this thread.
    static TAIL_STEPS: Cell<usize> = const { Cell::new(0) };
}

/// The largest alignment that `sisu_alloc_small`, `sisu_alloc_fast`, `sisu_alloc_zeroed`, and
/// `sisu_free_fast` support: every supported allocator guarantees at least 8-byte alignment for
/// non-zero blocks.
const FAST_ALLOC_MAX_ALIGN: u64 = 8;

/// Word multiple of `TargetData` pointer width that `sisu_alloc_small` accepts (`128 * ptr_size`,
/// matching mimalloc v3's `MI_SMALL_SIZE_MAX`).
const SMALL_ALLOC_WORDS: u64 = 128;

impl<'ctx, 'src> Codegen<'ctx, 'src> {
    /// An empty module for `program`, with the runtime's declarations and no function defined.
    #[expect(
        clippy::too_many_arguments,
        reason = "a unit needs the program, its analyses, its place, its text and the target"
    )]
    fn new(
        context: &'ctx Context,
        program: &'src Program,
        mir: &'src mir::Program,
        analyses: &'src Analyses,
        unit: &'src Unit,
        path: &'src str,
        source: &'src str,
        machine: &TargetMachine,
        level: OptLevel,
        rc_checks: bool,
    ) -> Self {
        let module = context.create_module("main");
        // The passes and the object file both read the target from the module.
        let target_data = machine.get_target_data();
        module.set_triple(&machine.get_triple());
        module.set_data_layout(&target_data.get_data_layout());
        let ptr_type = context.ptr_type(AddressSpace::default());
        let void = context.void_type();

        // `@sisu_rc.retain(object)`; see `define_helpers`.
        let rc_retain = module.add_function(
            "sisu_rc.retain",
            void.fn_type(&[ptr_type.into()], false),
            Some(Linkage::Internal),
        );

        // The runtime's print functions, one set for each `Stream`; `Stream::index` indexes them.
        let printers = [Stream::Stdout, Stream::Stderr]
            .map(|stream| declare_printers(&module, stream.symbol_prefix()));
        let str_compare = abi::declare(&module, abi::row("sisu_str_compare"));
        // `sisu_panic(msg, len)` prints the message and exits; `sisu_panic_bounds(msg, len,
        // index, length)` prints a bounds panic and exits; `sisu_panic_range(at, at_len, kind,
        // start, end, length)` prints a range panic and exits; `sisu_panic_message(at, at_len,
        // msg, msg_len)` prints a `panic` call's panic and exits.
        let panic = abi::declare(&module, abi::row("sisu_panic"));
        let panic_bounds = abi::declare(&module, abi::row("sisu_panic_bounds"));
        let panic_range = abi::declare(&module, abi::row("sisu_panic_range"));
        let panic_message = abi::declare(&module, abi::row("sisu_panic_message"));
        // Declared only with the checks, so that a plain build's module stays as it was.
        let rc_fault = rc_checks.then(|| abi::declare(&module, abi::row("sisu_rc_fault")));
        let tbaa_root = context.metadata_node(&[context.metadata_string("sisu").into()]);

        Codegen {
            context,
            module,
            builder: context.create_builder(),
            printers,
            str_compare,
            panic,
            panic_bounds,
            panic_range,
            panic_message,
            rc_retain,
            rc_fault,
            tbaa_kind: context.get_kind_id("tbaa"),
            header_tag: tbaa_tag(context, tbaa_root, "array header"),
            element_tag: tbaa_tag(context, tbaa_root, "array element"),
            program,
            mir,
            analyses,
            unit,
            any_tables: RefCell::new(FxHashMap::default()),
            pending_tables: RefCell::new(Vec::new()),
            string_globals: RefCell::new(FxHashMap::default()),
            helpers: RefCell::new(FxHashMap::default()),
            pending: RefCell::new(Vec::new()),
            niches: RefCell::new(FxHashMap::default()),
            optional_types: RefCell::new(FxHashMap::default()),
            deep: RefCell::default(),
            target_data,
            path,
            source,
            enums: Vec::new(),
            structs: Vec::new(),
            functions: Vec::new(),
            slots: Vec::new(),
            mut_params: Vec::new(),
            last_outs: RefCell::new(Vec::new()),
            memory_values: RefCell::new(FxHashMap::default()),
            flagged: Vec::new(),
            types: Vec::new(),
            non_neg: Vec::new(),
            caller: Cell::new(None),
            blocks: Vec::new(),
            level,
            since_cut: Cell::new(0),
        }
    }
}

/// Compiles a program that passed `check`, whose mir is `mir` (`mir::build`), into an LLVM
/// module for `machine`; `program` gives the classes, the enums and the types. With
/// `rc_checks`, a retain or release of an object whose count is below 1, and a read of a `string`,
/// class or array local that was moved, call `sisu_rc_fault`, and `@main` calls
/// `sisu_rc_check_exit` after `sisu.main` returns. `@main` always calls `sisu_flush_stdout`
/// first.
#[expect(
    clippy::too_many_arguments,
    reason = "a program needs its mir, its place, its text, the target and the level"
)]
pub(crate) fn compile<'ctx>(
    context: &'ctx Context,
    program: &Program,
    mir: &mir::Program,
    path: &str,
    source: &str,
    machine: &TargetMachine,
    level: OptLevel,
    rc_checks: bool,
) -> Module<'ctx> {
    compile_unit(
        context,
        program,
        mir,
        &Analyses::new(program, mir, source),
        &Unit::whole(mir.functions.len()),
        path,
        source,
        machine,
        level,
        rc_checks,
        CompileMode::Program,
        0,
    )
}

/// What a whole program gives every codegen unit: the analyses of its types and the index of its
/// `any` tables. It also gives the line starts of its source. A unit reads them and never changes
/// them.
pub(crate) struct Analyses {
    /// Whether each enum, then each struct, reaches an `f64` or a written `eq` through its
    /// fields; see `rc::reaching_unreflexive`.
    unreflexive: Vec<bool>,
    /// For each enum and then each struct, indexed by `Inline::node`, its component when the
    /// component has boxes; see `enums::components`.
    components: Vec<Option<Component>>,
    /// The interfaces of the table of each `any` type, as `mono` laid them out.
    any_layouts: FxHashMap<Type, Vec<(InterfaceId, TypeArgs)>>,
    /// The place of each `(type, any type)` pair in `program.any_tables`.
    any_table_index: FxHashMap<(Type, Type), usize>,
    /// The declaration order of the functions of the module (`units::inline_order`).
    inline_order: Vec<usize>,
    /// The line starts of the source, so that a panic site costs a binary search.
    lines: LineIndex,
}

// Every unit reads the same analyses, program and mir from its own thread.
const _: () = {
    const fn assert_sync<T: Sync>() {}
    assert_sync::<Analyses>();
    assert_sync::<Program>();
    assert_sync::<mir::Program>();
};

/// Position of a place walk in codegen: storage address, value type, optional TBAA tag, and
/// whether `address` holds a boxed optional field's storage slot rather than its value.
struct PlaceCursor<'ctx> {
    address: PointerValue<'ctx>,
    ty: Type,
    tag: Option<MetadataValue<'ctx>>,
    boxed: bool,
}

impl Analyses {
    /// The analyses of `program`, whose mir is `mir` and whose text is `source`.
    pub(crate) fn new(program: &Program, mir: &mir::Program, source: &str) -> Analyses {
        Analyses {
            unreflexive: rc::reaching_unreflexive(program),
            components: enums::components(&program.enums, &program.structs),
            any_layouts: (program.any_layouts.iter())
                .map(|layout| (layout.any, layout.interfaces.clone()))
                .collect(),
            any_table_index: (program.any_tables.iter().enumerate())
                .map(|(index, table)| ((table.ty, table.any), index))
                .collect(),
            inline_order: units::inline_order(mir),
            lines: LineIndex::new(source),
        }
    }
}

/// The LLVM module of codegen unit `unit` of a program; see `compile`. With one unit, every
/// function is internal and the module is the whole program. In a split build, a function that
/// another unit refers to (see `units::exported`) has external linkage and hidden visibility. The
/// units link by name. Every other function is internal. A unit defines the functions that it
/// owns. For a callee in another unit, it defines an `internal` copy of each `@inline` function.
/// Above `O0`, it also defines an `available_externally` copy of each small non-`@inline` callee
/// (see `units::copies`). It declares the other
/// functions. Unit 0 holds the C
/// `main` and the drop-depth state (`sisu_rc.depth`, `sisu_rc.deferred`), which the other units
/// declare. A unit makes the release helpers and the `any` tables that its functions use, and no
/// other.
// `scripts/scaling.py` reads this function's instruction count.
#[inline(never)]
#[expect(
    clippy::too_many_arguments,
    reason = "a unit needs the program, its analyses, its place, its text and the target"
)]
pub(crate) fn compile_unit<'ctx>(
    context: &'ctx Context,
    program: &Program,
    mir: &mir::Program,
    analyses: &Analyses,
    unit: &Unit,
    path: &str,
    source: &str,
    machine: &TargetMachine,
    level: OptLevel,
    rc_checks: bool,
    mode: CompileMode,
    cov_len: usize,
) -> Module<'ctx> {
    let mut codegen = Codegen::new(
        context, program, mir, analyses, unit, path, source, machine, level, rc_checks,
    );
    codegen.lay_out_types();
    if unit.is_split() {
        codegen.declare_drop_globals();
    } else {
        codegen.declare_any_tables();
    }
    let cov_len = if mode == CompileMode::Verify {
        cov_len
    } else {
        0
    };
    if cov_len > 0 {
        codegen.declare_cov_global(cov_len);
    }
    // Declare every function first so that calls can refer to functions defined later.
    // `@inline` functions are declared callers first (`units::inline_order`).
    let mut functions = vec![None; mir.functions.len()];
    for &i in &analyses.inline_order {
        functions[i] = Some(codegen.declare(i, &mir.functions[i]));
    }
    codegen.functions = functions
        .into_iter()
        .map(|f| f.expect("`inline_order` should include every function id"))
        .collect();
    for (i, f) in mir.functions.iter().enumerate() {
        if unit.placement[i] != Placement::Other {
            let function = codegen.functions[i];
            codegen.define(f, function);
        }
    }
    codegen.define_any_tables();
    if unit.index == 0 {
        match mode {
            CompileMode::Test | CompileMode::Verify => codegen.c_test_main(cov_len),
            CompileMode::Program | CompileMode::Check => codegen.c_main(),
        }
    }
    codegen.define_helpers();
    codegen.module
}

/// The runtime's print functions for one stream, by operand type.
#[derive(Clone, Copy)]
struct Printers<'ctx> {
    int: FunctionValue<'ctx>,
    u64: FunctionValue<'ctx>,
    f32: FunctionValue<'ctx>,
    f64: FunctionValue<'ctx>,
    bool: FunctionValue<'ctx>,
    char: FunctionValue<'ctx>,
    str: FunctionValue<'ctx>,
}

/// Declares `<prefix>_int`, `_u64`, `_f32`, `_f64`, `_bool`, `_char` and `_str`, each from its row
/// of `abi::RUNTIME`.
fn declare_printers<'ctx>(module: &Module<'ctx>, prefix: &str) -> Printers<'ctx> {
    let declare = |kind: &str| abi::declare(module, abi::row(&format!("{prefix}_{kind}")));
    // `bool` first: `--emit ir-raw` lists the declarations in the order they were added.
    let bool = declare("bool");
    Printers {
        int: declare("int"),
        f64: declare("f64"),
        bool,
        char: declare("char"),
        str: declare("str"),
        u64: declare("u64"),
        f32: declare("f32"),
    }
}

/// The enum of a payload projection's base, whose type is `ty`.
fn enum_of(ty: Type) -> EnumId {
    crate::types::expect_enum(ty)
}

/// The struct of a struct field projection's base, whose type is `ty`.
fn struct_of(ty: Type) -> StructId {
    crate::types::expect_struct(ty)
}

fn zeroext(context: &Context) -> Attribute {
    context.create_enum_attribute(Attribute::get_named_enum_kind_id("zeroext"), 0)
}

struct Codegen<'ctx, 'src> {
    context: &'ctx Context,
    module: Module<'ctx>,
    builder: Builder<'ctx>,
    /// The runtime's print functions, indexed by `Stream`.
    printers: [Printers<'ctx>; 2],
    str_compare: FunctionValue<'ctx>,
    panic: FunctionValue<'ctx>,
    panic_bounds: FunctionValue<'ctx>,
    panic_range: FunctionValue<'ctx>,
    panic_message: FunctionValue<'ctx>,
    /// `@sisu_rc.retain`, shared by every counted object type except `string`.
    rc_retain: FunctionValue<'ctx>,
    /// `sisu_rc_fault(kind)`, declared only with the RC checks: `Some` turns them on.
    rc_fault: Option<FunctionValue<'ctx>>,
    /// The kind id of `!tbaa` metadata.
    tbaa_kind: u32,
    /// The TBAA tag of an array's header, which is its length and capacity, and of every count
    /// that `load_count` and `store_count` read and write. An array element's loads and stores
    /// carry `element_tag`, so that LLVM knows a store to an element leaves those counts and
    /// lengths as they were. An enum element is loaded and stored whole with `element_tag` too. A
    /// tag describes only the bytes the access itself touches, and an element's bytes never hold a
    /// count or a length: the strings, objects and boxes an enum element points at keep their
    /// counts in their own blocks, as the strings of a `[string]` do. Other accesses, such as a
    /// string's length or a new object's count, carry no tag and may alias anything.
    header_tag: MetadataValue<'ctx>,
    element_tag: MetadataValue<'ctx>,
    /// The root of every TBAA type. Each class field has its own type, `ClassLayout::field_tag`:
    /// a field read and a field assignment tag their load and store with it, so that LLVM knows
    /// a store to one field leaves the other fields, and every count, length and element, as
    /// they were. That holds because nothing touches a field's bytes with another tag: other
    /// accesses to a field, such as a new object's stores, a drop's loads or an element write
    /// through a field, carry no tag.
    program: &'src Program,
    /// The mir, whose functions' `borrowed` flags say how a helper passes a part to a written
    /// method.
    mir: &'src mir::Program,
    /// The analyses of the whole program, shared by every unit.
    analyses: &'src Analyses,
    /// The unit this module is for.
    unit: &'src Unit,
    /// The global of the table of each object type for each `any` type. One unit declares every
    /// table first; a split build declares a table on its first use (`table_global`).
    any_tables: RefCell<FxHashMap<(Type, Type), GlobalValue<'ctx>>>,
    /// The places in `program.any_tables` of the tables of a split build that are declared and not
    /// yet defined; `define_any_tables` empties it.
    pending_tables: RefCell<Vec<usize>>,
    /// Static string literal globals emitted in this LLVM module, keyed by text. `codegen::string`
    /// owns this intra-module deduplication cache, whose lifetime matches the LLVM `Module`.
    string_globals: RefCell<FxHashMap<Arc<str>, PointerValue<'ctx>>>,
    /// The helpers declared so far, by kind and counted type; see `rc::helper`.
    helpers: RefCell<FxHashMap<(Helper, Type), FunctionValue<'ctx>>>,
    /// The helpers declared but not yet defined; `define_helpers` empties it.
    pending: RefCell<Vec<(Helper, Type)>>,
    /// The niche of an optional of each payload type, settled so far; see `niche`.
    niches: RefCell<FxHashMap<Type, Option<Niche>>>,
    /// The LLVM type of each optional type, settled so far; see `llvm_type`.
    optional_types: RefCell<FxHashMap<Type, BasicTypeEnum<'ctx>>>,
    /// Which drop functions count the drop depth, and their weights; see `deep`.
    deep: RefCell<deep::DropMemo>,
    /// The target's layout: the sizes and alignments of classes.
    target_data: TargetData,
    /// The input path as given, and its text: panic messages name a position in it.
    path: &'src str,
    source: &'src str,
    /// The LLVM types of each enum, indexed by `EnumId`.
    enums: Vec<EnumLayout<'ctx>>,
    /// The LLVM types of each struct, indexed by `StructId`.
    structs: Vec<StructLayout<'ctx>>,
    /// Indexed by `FuncId`.
    functions: Vec<FunctionValue<'ctx>>,
    /// The current function's locals, indexed by `LocalId`: each one's storage pointer (`alloca`
    /// or incoming in-out `mut` parameter) and its LLVM type, `None` for `unit`.
    slots: Vec<Option<(PointerValue<'ctx>, BasicTypeEnum<'ctx>)>>,
    /// The current function's `mut` parameter flags, indexed by parameter.
    mut_params: Vec<bool>,
    /// The in-out slots of the last call that had `mut` arguments, indexed by the callee's
    /// parameter. `Out` is a no-op when the destination slot matches the call's slot.
    last_outs: RefCell<Vec<Option<PointerValue<'ctx>>>>,
    /// The LLVM type of each value that stays in memory, by its pointer (`by_memory`).
    /// `define` resets it for each function. The code after the last function shares it.
    memory_values: RefCell<FxHashMap<PointerValue<'ctx>, BasicTypeEnum<'ctx>>>,
    /// The current function's flagged locals, indexed by `LocalId`: a `Move` of one leaves the
    /// zero value in its slot (every local is flagged under the RC checks, which test it).
    flagged: Vec<bool>,
    /// The current function's local types, indexed by `LocalId`.
    types: Vec<Type>,
    /// Per local, whether every runtime value read from it is guaranteed non-negative.
    non_neg: Vec<bool>,
    /// The location of the caller that the current function got, when the prelude writes it:
    /// its hidden last parameters, a pointer and a length. A panic in the function reports
    /// them, so it names the caller's line and not a line of the prelude.
    caller: Cell<Option<(PointerValue<'ctx>, IntValue<'ctx>)>>,
    /// The current function's blocks, indexed by `BlockId`.
    blocks: Vec<BasicBlock<'ctx>>,
    /// The optimization level of the build: at `-O0`, `cut_long_block` cuts long blocks.
    level: OptLevel,
    /// The statements and parts emitted since the builder moved to a mir block or to a cut.
    since_cut: Cell<u32>,
}

impl<'ctx> Codegen<'ctx, '_> {
    /// The runtime function `name`: the module's declaration if it has one, and otherwise the
    /// declaration `abi::row(name)` describes, added now. `compile` still declares some
    /// functions up front, whether or not the program calls them.
    pub(super) fn runtime(&self, name: &str) -> FunctionValue<'ctx> {
        self.module
            .get_function(name)
            .unwrap_or_else(|| abi::declare(&self.module, abi::row(name)))
    }

    fn call(&self, function: FunctionValue<'ctx>, args: &[BasicMetadataValueEnum<'ctx>]) {
        self.builder
            .build_call(function, args, "")
            .expect(POSITIONED);
    }

    /// The storage pointer (`alloca` or in-out `mut` parameter) of `local` and its LLVM type.
    fn slot(&self, local: LocalId) -> (PointerValue<'ctx>, BasicTypeEnum<'ctx>) {
        self.slots[local.0].expect("mir should read and write only locals that have a value type")
    }

    /// The value of `local`, without retaining it.
    fn load_local(&self, local: LocalId) -> BasicValueEnum<'ctx> {
        let (ptr, ty) = self.slot(local);
        if self.mut_params.get(local.0).copied().unwrap_or(false)
            && layout::three_words(self.types[local.0])
        {
            return self.load_words(self.types[local.0], ptr, None);
        }
        // Name the load after the local (the slot pointer carries its name).
        let name = ptr.get_name().to_string_lossy();
        // A statement uses its operands before it writes any local.
        self.value_at(ty, ptr, &name)
    }

    /// Lowers call `args` into `CallArg`s, passing each `mut` argument's whole local slot directly.
    /// Returns `(call_args, out_slots, arg_types)`.
    pub(super) fn prepare_call_args(
        &self,
        muts: &[bool],
        args: &[Operand],
        extra_read: Option<&Operand>,
    ) -> (
        Vec<CallArg<'ctx>>,
        Vec<Option<PointerValue<'ctx>>>,
        Vec<Type>,
    ) {
        debug_assert_eq!(
            muts.len(),
            args.len(),
            "a call should have one `mut` flag per argument"
        );
        let mut call_args = Vec::with_capacity(args.len());
        let mut out_slots = Vec::with_capacity(args.len());
        let mut arg_tys = Vec::with_capacity(args.len());
        for (i, (arg, &is_mut)) in args.iter().zip(muts).enumerate() {
            if !is_mut {
                let (val, ty) = self.operand(arg);
                call_args.push(CallArg::Value(val, ty));
                out_slots.push(None);
                arg_tys.push(ty);
                continue;
            }
            let local = match arg {
                Operand::Move(local) => *local,
                Operand::Read(place) if place.projections.is_empty() => place.local,
                Operand::Const(Const::Unit) => {
                    let unit_ty = self.context.struct_type(&[], false).into();
                    let slot = self.entry_alloca(unit_ty, "mut.unit");
                    call_args.push(CallArg::MutSlot(slot));
                    out_slots.push(Some(slot));
                    arg_tys.push(Type::UNIT);
                    continue;
                }
                Operand::Const(_) | Operand::Read(_) | Operand::Use(_) | Operand::Guarded(_) => {
                    unreachable!(
                        "lowering should pass a whole local or `unit` to a `mut` parameter"
                    )
                }
            };
            debug_assert!(
                !(extra_read.is_some_and(|op| operand_mentions_local(op, local))
                    || args
                        .iter()
                        .enumerate()
                        .any(|(j, other)| j != i && operand_mentions_local(other, local))),
                "a `mut` argument local should not alias another argument of the same call"
            );
            self.check_not_moved(local);
            let ptr = self.slot(local).0;
            call_args.push(CallArg::MutSlot(ptr));
            out_slots.push(Some(ptr));
            arg_tys.push(self.types[local.0]);
        }
        (call_args, out_slots, arg_tys)
    }

    /// `Move`: the value of `local`, whose reference leaves its slot without a retain. A
    /// flagged local's slot then holds the zero value, which releasing skips; no other local's
    /// slot is read again.
    fn move_local(&self, local: LocalId) -> BasicValueEnum<'ctx> {
        self.check_not_moved(local);
        let (ptr, ty) = self.slot(local);
        if self.flagged[local.0] {
            let value = self.copied_at(ty, ptr, "moved");
            self.store_zero(ptr, ty);
            value
        } else {
            self.value_at(ty, ptr, "moved")
        }
    }

    /// Allocates a block of `size` bytes with alignment `align`. Without `--rc-checks`, non-zero
    /// blocks with alignment at most 8 call `sisu_alloc_small` (for small constant sizes) or
    /// `sisu_alloc_fast`. Other blocks call `sisu_alloc`.
    pub(super) fn emit_alloc(
        &self,
        size: IntValue<'ctx>,
        align: IntValue<'ctx>,
        name: &str,
    ) -> PointerValue<'ctx> {
        let constant_size = size.get_zero_extended_constant();
        let call = if self.uses_fast_alloc(align) && constant_size != Some(0) {
            let small_max =
                SMALL_ALLOC_WORDS * u64::from(self.target_data.get_pointer_byte_size(None));
            let callee = if constant_size.is_some_and(|bytes| bytes <= small_max) {
                self.runtime("sisu_alloc_small")
            } else {
                self.runtime("sisu_alloc_fast")
            };
            self.builder
                .build_call(callee, &[size.into()], name)
                .expect(POSITIONED)
        } else {
            let alloc = self.runtime("sisu_alloc");
            self.builder
                .build_call(alloc, &[size.into(), align.into()], name)
                .expect(POSITIONED)
        };
        call.try_as_basic_value()
            .basic()
            .expect("an allocation function should return a pointer")
            .into_pointer_value()
    }

    /// Allocates a zero-initialized block of `size` bytes (alignment at most 8) through
    /// `sisu_alloc_zeroed`. Callers must ensure `--rc-checks` is off and `size > 0`.
    pub(super) fn emit_alloc_zeroed(&self, size: IntValue<'ctx>, name: &str) -> PointerValue<'ctx> {
        debug_assert!(
            self.rc_fault.is_none(),
            "`emit_alloc_zeroed` must not be called under `--rc-checks`"
        );
        debug_assert!(
            size.get_zero_extended_constant() != Some(0),
            "`emit_alloc_zeroed` requires `size > 0`"
        );
        let callee = self.runtime("sisu_alloc_zeroed");
        self.builder
            .build_call(callee, &[size.into()], name)
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("an allocation function should return a pointer")
            .into_pointer_value()
    }

    /// Frees a block of `size` bytes with alignment `align` at `ptr`.
    pub(super) fn emit_free(
        &self,
        ptr: PointerValue<'ctx>,
        size: IntValue<'ctx>,
        align: IntValue<'ctx>,
    ) {
        if self.uses_fast_alloc(align) {
            let free = self.runtime("sisu_free_fast");
            self.call(free, &[ptr.into()]);
        } else {
            let free = self.runtime("sisu_free");
            self.call(free, &[ptr.into(), size.into(), align.into()]);
        }
    }

    /// Whether `align` qualifies for `sisu_alloc_small`, `sisu_alloc_fast`, `sisu_alloc_zeroed`,
    /// and `sisu_free_fast`.
    pub(super) fn uses_fast_alloc(&self, align: IntValue<'ctx>) -> bool {
        self.rc_fault.is_none()
            && align
                .get_zero_extended_constant()
                .is_some_and(|a| a <= FAST_ALLOC_MAX_ALIGN)
    }

    /// Returns `value` from the current function: a value that stays in memory goes to the place
    /// that the last parameter points to.
    fn return_value(&self, value: Option<BasicValueEnum<'ctx>>) {
        if let Some(value) = value.filter(|&value| self.memory_type(value).is_some()) {
            let place = self
                .current_function()
                .get_last_param()
                .expect("a function that returns a value in memory should take its place")
                .into_pointer_value();
            self.store(place, value);
            self.builder.build_return(None).expect(POSITIONED);
            return;
        }
        self.builder
            .build_return(value.as_ref().map(|v| -> &dyn BasicValue<'_> { v }))
            .expect(POSITIONED);
    }

    /// Whether this unit may refer to function `func`: it defines it, or the unit that does
    /// defines it with external linkage. Every path of codegen that names a user function checks
    /// this, so a split test catches a missing export.
    fn refers_only_to_exported(&self, func: FuncId) -> bool {
        !self.unit.is_split()
            || self.unit.placement[func.0] == Placement::Own
            || (self.unit.placement[func.0] == Placement::Copy
                && self.mir.functions[func.0].inlining == Inlining::Always)
            || self.unit.exported[func.0]
    }

    /// Calls a written `to_string` or `eq` method for a helper, using its own parameters.
    /// A prelude method also takes two location arguments. A helper has no caller to name,
    /// so it passes `<prelude>`.
    // shortcut: a panic in a prelude `to_string` or `eq` names `<prelude>`, not the caller; give
    // the helpers a location parameter when the prelude writes such a method that can panic.
    fn call_written(
        &self,
        func: FuncId,
        args: &[(BasicValueEnum<'ctx>, Type)],
    ) -> Option<BasicValueEnum<'ctx>> {
        let callee = &self.mir.functions[func.0];
        let param_tys: Vec<Type> = callee.locals[..callee.params]
            .iter()
            .map(|p| p.ty)
            .collect();
        let sig = CallSig::for_function(callee, &param_tys);
        let site = callee.prelude.then(|| self.text("<prelude>"));
        let call_args: Vec<_> = args
            .iter()
            .map(|&(val, ty)| CallArg::Value(val, ty))
            .collect();
        self.emit_call(CallTarget::Direct(func), &sig, None, &call_args, site)
    }

    /// `-x` or `!x` on an evaluated operand of type `ty`; negating an `i64` panics at `span` on
    /// overflow.
    fn unary(
        &self,
        op: UnaryOp,
        ty: Type,
        operand: BasicValueEnum<'ctx>,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        if ty.is_float() {
            let negated = self
                .builder
                .build_float_neg(operand.into_float_value(), "neg");
            return negated.expect(POSITIONED).into();
        }
        let operand = operand.into_int_value();
        match op {
            UnaryOp::Neg => {
                let zero = operand.get_type().const_zero();
                self.checked("llvm.ssub.with.overflow", zero, operand, span)
            }
            UnaryOp::Not => self.builder.build_not(operand, "not").expect(POSITIONED),
            UnaryOp::BitNot => self.builder.build_not(operand, "bnot").expect(POSITIONED),
        }
        .into()
    }

    /// `Wrap`: `value` as a present optional of type `ty`.
    fn wrap(&self, ty: Type, value: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let some = self.context.bool_type().const_int(1, false);
        self.optional(ty, some, value)
    }

    /// Declares function `index`, `f`; a `Copy` of the unit gets an `internal` body when
    /// `f` is `@inline`, or an `available_externally` body for the optimizer otherwise.
    fn declare(&self, index: usize, f: &mir::Function) -> FunctionValue<'ctx> {
        let tys: Vec<Type> = f.locals[..f.params].iter().map(|p| p.ty).collect();
        let sig = CallSig::for_function(f, &tys);
        // `mono` names a method of a conformance block with its interface (`C.Label.name`), so
        // two blocks that each hold `name` get two symbols.
        let placement = self.unit.placement[index];
        // An `@inline` copy acts like C `static inline`: LLVM inlines and deletes it without
        // forcing the owner unit to export the symbol.
        let internal_copy = placement == Placement::Copy && f.inlining == Inlining::Always;
        // Only a function that another unit refers to is external; the others stay internal, so
        // that LLVM can inline, specialize and delete them as in a build of one unit.
        let exported = self.unit.is_split() && self.unit.exported[index];
        let linkage = match placement {
            Placement::Own if !exported => Linkage::Internal,
            Placement::Copy if internal_copy => Linkage::Internal,
            // A body for the optimizer only: LLVM drops it, and the owner's unit has the symbol.
            Placement::Copy => Linkage::AvailableExternally,
            Placement::Own | Placement::Other => Linkage::External,
        };
        let function = self.declare_fn(&format!("sisu.{}", f.name), &sig, linkage);
        // A hidden declaration is a symbol that the object file lists as undefined, even when
        // nothing uses it, so only an exported function gets one: its owner defines it.
        if self.unit.is_split()
            && linkage != Linkage::Internal
            && (placement == Placement::Copy || exported)
        {
            function
                .as_global_value()
                .set_visibility(GlobalVisibility::Hidden);
        }
        debug_assert!(
            !matches!(linkage, Linkage::Internal | Linkage::Private)
                || function.as_global_value().get_visibility() != GlobalVisibility::Hidden,
            "internal or private function `sisu.{}` must not have hidden visibility",
            f.name
        );
        if placement != Placement::Other {
            let attr = match f.inlining {
                Inlining::Default => None,
                Inlining::Always => Some("alwaysinline"),
                Inlining::Never => Some("noinline"),
            };
            if let Some(name) = attr {
                let enum_attr = self
                    .context
                    .create_enum_attribute(Attribute::get_named_enum_kind_id(name), 0);
                function.add_attribute(AttributeLoc::Function, enum_attr);
            }
        }
        function
    }

    /// The body of `function` from `f`: one LLVM block per mir block, in mir's order and each
    /// followed by the blocks its code adds, named `bbN`, or `loop.body` for a loop's header and
    /// `loop.pre` for its pre-header. The entry
    /// block starts with an `alloca` for every local that has a value type (see
    /// `entry_alloca`), and stores each parameter into its own.
    fn define(&mut self, f: &mir::Function, function: FunctionValue<'ctx>) {
        // Each block is named as it is appended, in mir's order, so LLVM numbers repeated names
        // in that order. The sort is stable: a header that also enters an inner loop keeps the
        // header's name, which comes last.
        let mut roles: Vec<(usize, &str)> = (f.loops.iter())
            .map(|l| (l.pre_header.0, "loop.pre"))
            .chain(f.loops.iter().map(|l| (l.header.0, "loop.body")))
            .collect();
        roles.sort_by_key(|&(block, _)| block);
        let mut roles = roles.into_iter().peekable();
        let mut name = String::new();
        self.blocks = (0..f.blocks.len())
            .map(|b| {
                name.clear();
                while let Some((_, role)) = roles.next_if(|&(block, _)| block == b) {
                    role.clone_into(&mut name);
                }
                if name.is_empty() {
                    write!(name, "bb{b}").expect("writing to a `String` should not fail");
                }
                self.context.append_basic_block(function, &name)
            })
            .collect();
        self.builder.position_at_end(self.blocks[0]);
        self.types = f.locals.iter().map(|local| local.ty).collect();
        self.non_neg = mir::nonneg::analyze(f, &self.mir.functions, self.program);
        self.last_outs.get_mut().clear();
        *self.memory_values.get_mut() = FxHashMap::default();
        self.flagged = if self.rc_fault.is_some() {
            vec![true; f.locals.len()]
        } else {
            mir::flagged(f)
        };
        let tys: Vec<Type> = f.locals[..f.params].iter().map(|p| p.ty).collect();
        let sig = CallSig::for_function(f, &tys);
        let entry = self.unpack_entry(function, &sig);
        self.mut_params.clone_from(&f.muts);
        let env_mask = f.env_mask();
        self.slots = f
            .locals
            .iter()
            .enumerate()
            .map(|(i, local)| {
                if env_mask
                    .as_deref()
                    .and_then(|mask| mask.get(i))
                    .copied()
                    .unwrap_or(false)
                {
                    return None;
                }
                if i < f.params && f.muts[i] {
                    let ty = self.llvm_type(local.ty)?;
                    let ptr = entry.values[i].into_pointer_value();
                    if let Some(name) = local.name.as_deref() {
                        ptr.set_name(name);
                    }
                    return Some((ptr, ty));
                }
                let ty = if local.token {
                    self.context.ptr_type(AddressSpace::default()).into()
                } else {
                    self.llvm_type(local.ty)?
                };
                let name = local.name.as_deref().unwrap_or("");
                Some((self.entry_alloca(ty, name), ty))
            })
            .collect();
        for (i, param) in entry.values.into_iter().enumerate() {
            if !f.muts[i] {
                self.store(self.slot(LocalId(i)).0, param);
            }
        }
        self.bind_env_slots(&f.env, entry.raw_receiver);
        self.caller.set(entry.prelude_site);
        let ends = empty_goto_ends(f);
        for (&block, data) in self.blocks.iter().zip(&f.blocks) {
            // The blocks an emitter adds go to the end of the function: moving each mir block
            // there before its code keeps the blocks in mir's order, each followed by its own.
            // The entry block stays first.
            let last = function
                .get_last_basic_block()
                .expect("the function should have its mir blocks");
            if block != self.blocks[0] && block != last {
                block
                    .move_after(last)
                    .expect("both blocks should belong to the function");
            }
            self.builder.position_at_end(block);
            self.since_cut.set(0);
            for stmt in &data.stmts {
                self.cut_long_block();
                self.statement(stmt, &f.locals);
            }
            if let Some((stmts, term)) = tail_return(f, &ends, data) {
                for stmt in stmts {
                    self.cut_long_block();
                    self.statement(stmt, &f.locals);
                }
                self.terminator(term);
            } else {
                self.terminator(&data.term);
            }
        }
        self.caller.set(None);
    }

    /// The LLVM block of mir block `id`.
    fn block(&self, id: BlockId) -> BasicBlock<'ctx> {
        self.blocks[id.0]
    }

    /// One statement; the count work of each is the spec's table (`mir/mod.rs`).
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per mir statement, so statement emission reads in one place"
    )]
    fn statement(&self, stmt: &Statement, locals: &[mir::Local]) {
        match stmt {
            Statement::Assign {
                dest: Some(dest),
                value: Rvalue::Out { index },
            } => {
                let slot = self.last_outs.borrow()[*index]
                    .expect("`out` should follow a call that has that `mut` parameter");
                let (dest_ptr, ty) = self.slot(*dest);
                if dest_ptr == slot {
                    return;
                }
                self.store(dest_ptr, self.value_at(ty, slot, "out"));
            }
            Statement::Assign { dest, value } => {
                let value = self.rvalue(value, dest.map(|dest| self.types[dest.0]));
                if let Some(dest) = dest {
                    let value = value.expect(
                        "lowering should give a destination only to an rvalue with a value",
                    );
                    self.store(self.slot(*dest).0, value);
                }
            }
            Statement::Take { dest, place } => {
                if locals[dest.0].token {
                    let (slot, ty) = self.boxed_write_slot(place);
                    let token = self.drop_boxed(slot, ty);
                    self.store(self.slot(*dest).0, token.into());
                    return;
                }
                // The `check` before it bounds-checked the place, a field or an element, as of a
                // `Store`. A boxed `F?` field gives its value and leaves its storage zero.
                let (address, ty, tag, boxed) =
                    self.located(place.local, &place.projections, false);
                let value = if boxed {
                    self.take_boxed(address, ty)
                } else {
                    // A `take` before an overwrite can read a slot zeroed by `MoveOut`.
                    self.load_place(ty, address, "load", tag)
                };
                self.store(self.slot(*dest).0, value);
            }
            Statement::MoveOut { dest, place } => {
                let (address, ty, tag, boxed) = self.located(place.local, &place.projections, true);
                let value = if boxed {
                    self.take_boxed(address, ty)
                } else {
                    let loaded = self.load_place(ty, address, "moved", tag);
                    if let Some(llvm_ty) = self.llvm_type(ty) {
                        self.store_zero(address, llvm_ty);
                    }
                    loaded
                };
                self.store(self.slot(*dest).0, value);
            }
            Statement::Store {
                place,
                value,
                reuse,
            } => {
                let (value, _) = self.operand(value);
                if reuse.is_some() {
                    let (slot, ty) = self.boxed_write_slot(place);
                    self.store_boxed(slot, value, ty, *reuse);
                    return;
                }
                let (address, ty, tag, boxed) =
                    self.located(place.local, &place.projections, false);
                // The `Take` before it left a boxed `F?` field's storage zero.
                if boxed {
                    self.store_boxed(address, value, ty, None);
                    return;
                }
                // Lowering stores only into a field or an element; a local is assigned. A field
                // of a struct has no tag.
                match tag {
                    Some(tag) => self.store_tagged(address, value, tag),
                    None => self.store(address, value),
                }
            }
            Statement::Push { place, value, at } => {
                let (value, _) = self.operand(value);
                let (slot, ty, _) = self.address(place.local, &place.projections, false);
                self.array_push(slot, ty, value, *at);
            }
            Statement::Pop { dest, place } => {
                let (slot, ty, _) = self.address(place.local, &place.projections, false);
                self.array_pop(slot, ty, self.slot(*dest).0, self.types[dest.0]);
            }
            Statement::Release(local) => {
                self.check_not_moved(*local);
                self.release(self.load_local(*local), self.types[local.0]);
            }
            // The slot may hold the zero value that a `Move` of a flagged local leaves, and
            // releasing it releases nothing, so there is no moved check.
            Statement::ScopeRelease(local) => {
                self.release(self.load_local(*local), self.types[local.0]);
            }
            Statement::MakeUnique { place, start } => {
                self.prepare_unique(place, *start);
            }
            Statement::Check(place) => {
                let Some((Projection::Index { index, span }, array)) =
                    place.projections.split_last()
                else {
                    unreachable!("lowering should check only an element place")
                };
                let (address, array_ty, tag) = self.address(place.local, array, true);
                let len = self.load_len(array_ty, address, tag);
                let (index_val, _) = self.operand(index);
                self.check_bounds(
                    len,
                    index_val.into_int_value(),
                    self.operand_non_negative(index),
                    *span,
                );
            }
            Statement::TakeApart {
                scrutinee,
                tokens,
                bindings,
                rest,
            } => self.take_apart(*scrutinee, tokens, bindings, rest),
            Statement::Free(token) => {
                let free = self.helper(Helper::Free, self.types[token.0]);
                self.call(free, &[self.load_local(*token).into()]);
            }
            Statement::RecordAssert => {
                self.call(self.runtime("sisu_test_record_assert"), &[]);
            }
            Statement::Cover(id) => self.emit_cover(*id),
            Statement::End(_) => {}
        }
    }

    /// Whether `op` is proven non-negative (`0..=i64::MAX`) by constant value or `mir::nonneg`.
    fn operand_non_negative(&self, op: &Operand) -> bool {
        match op {
            Operand::Const(Const::Int(c, _)) => *c >= 0,
            Operand::Read(p) if p.projections.is_empty() => {
                self.non_neg.get(p.local.0).copied().unwrap_or(false)
            }
            Operand::Move(l) | Operand::Use(l) | Operand::Guarded(l) => {
                self.non_neg.get(l.0).copied().unwrap_or(false)
            }
            Operand::Const(_) | Operand::Read(_) => false,
        }
    }

    /// Ends the current block with `term`.
    fn terminator(&self, term: &Terminator) {
        match term {
            Terminator::Goto(to) => self.branch_to(self.block(*to)),
            Terminator::Branch { cond, then, else_ } => {
                let (cond, _) = self.operand(cond);
                self.branch_on(cond.into_int_value(), self.block(*then), self.block(*else_));
            }
            Terminator::IfPresent {
                optional,
                some,
                none,
            } => {
                let value = self.load_local(*optional);
                let present = self.has_value(self.types[optional.0], value, "some");
                self.branch_on(present, self.block(*some), self.block(*none));
            }
            Terminator::SwitchTag {
                place,
                arms,
                otherwise,
            } => self.switch_tag(place, arms, *otherwise),
            Terminator::TestPresent { place, some, none } => {
                let (address, ty, _, boxed) = self.located(place.local, &place.projections, true);
                let present = self.present_at(address, ty, boxed);
                self.branch_on(present, self.block(*some), self.block(*none));
            }
            Terminator::TestPresentChain {
                place,
                some,
                none,
                cover,
            } => self.test_present_chain(place, *some, *none, cover),
            Terminator::SwitchValue {
                operand,
                arms,
                otherwise,
            } => self.switch_value(operand, arms, *otherwise),
            Terminator::Return(value) => {
                self.return_value(value.as_ref().map(|value| self.operand(value).0));
            }
            Terminator::Panic { message, span } => {
                self.panic_value(self.operand(message).0, *span);
            }
            Terminator::AssertPanic {
                at,
                text,
                message,
                sides,
            } => {
                let message = message.as_ref().map(|op| self.operand(op).0);
                let sides = sides
                    .as_ref()
                    .map(|(lhs, rhs)| (self.operand(lhs), self.operand(rhs)));
                self.panic_assert(*at, text, message, sides);
            }
            Terminator::Unreachable => self.trap(),
        }
    }

    fn test_present_chain(
        &self,
        place: &Place,
        some: BlockId,
        none: BlockId,
        cover: &[(u32, u32)],
    ) {
        self.check_not_moved(place.local);
        let (address, _) = self.slot(place.local);
        let mut cursor = PlaceCursor {
            address,
            ty: self.types[place.local.0],
            tag: None,
            boxed: false,
        };
        let function = self.current_function();
        let none = self.block(none);
        let mut cover = cover.iter();
        for projection in &place.projections {
            if *projection == Projection::Some {
                let next = self.context.append_basic_block(function, "present");
                let present = self.present_at(cursor.address, cursor.ty, cursor.boxed);
                if let Some(&(absent_id, present_id)) = cover.next() {
                    let absent = self.context.append_basic_block(function, "absent");
                    self.branch_on(present, next, absent);
                    self.builder.position_at_end(absent);
                    self.emit_cover(absent_id);
                    self.branch_to(none);
                    self.builder.position_at_end(next);
                    self.emit_cover(present_id);
                } else {
                    self.branch_on(present, next, none);
                    self.builder.position_at_end(next);
                }
            }
            cursor = self.step_located(cursor, projection, true);
        }
        let present = self.present_at(cursor.address, cursor.ty, cursor.boxed);
        if let Some(&(absent_id, present_id)) = cover.next() {
            let last = self.context.append_basic_block(function, "present");
            let absent = self.context.append_basic_block(function, "absent");
            self.branch_on(present, last, absent);
            self.builder.position_at_end(absent);
            self.emit_cover(absent_id);
            self.branch_to(none);
            self.builder.position_at_end(last);
            self.emit_cover(present_id);
            self.branch_to(self.block(some));
        } else {
            self.branch_on(present, self.block(some), none);
        }
        debug_assert!(
            cover.next().is_none(),
            "every `TestPresentChain` cover entry should be consumed"
        );
    }

    /// The value of `rvalue`, `None` for `unit`; `ty` is the type of its destination, when it
    /// has one. Each rvalue consumes or borrows its operands as the spec's table says: the
    /// releases of the consumed ones that the emitters leave to their caller are here.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per rvalue kind, so the emission reads in one place"
    )]
    fn rvalue(&self, rvalue: &Rvalue, ty: Option<Type>) -> Option<BasicValueEnum<'ctx>> {
        let dest_ty = ty;
        let ty =
            || ty.expect("lowering should give this rvalue a destination, whose type it needs");
        let value = match rvalue {
            Rvalue::Use(op) => self.operand(op).0,
            Rvalue::Copy(place) => {
                let (value, ty) = self.read(place, true);
                self.retain(value, ty);
                value
            }
            Rvalue::CopyStr(text) => self.string_const(text),
            Rvalue::ByteStr(bytes) => self.bytes_lit(bytes),
            Rvalue::FuncRef { func, .. } => self.func_ref(*func),
            Rvalue::Closure { func, captures } => {
                let eval_caps: Vec<_> = captures.iter().map(|op| self.operand(op)).collect();
                self.emit_closure(*func, &eval_caps)
            }
            Rvalue::CallValue {
                callee,
                args,
                modes,
            } => {
                return self.call_value(callee, args, modes, dest_ty);
            }
            Rvalue::Borrow(place) => self.read(place, true).0,
            Rvalue::Unwrap(op) => {
                let (value, ty) = self.operand(op);
                self.optional_value(ty, value, "value")
            }
            Rvalue::Call {
                func, args, span, ..
            } => {
                let callee = &self.mir.functions[func.0];
                let param_tys: Vec<Type> = callee.locals[..callee.params]
                    .iter()
                    .map(|p| p.ty)
                    .collect();
                let sig = CallSig::for_function(callee, &param_tys);
                let (call_args, out_slots, _) = self.prepare_call_args(&callee.muts, args, None);
                // The caller's own location when the caller is the prelude's too, and the
                // call's when it is the user's.
                let site = callee.prelude.then(|| self.report_site(*span));
                let res = self.emit_call(CallTarget::Direct(*func), &sig, None, &call_args, site);
                if callee.muts.contains(&true) {
                    *self.last_outs.borrow_mut() = out_slots;
                }
                return res;
            }
            Rvalue::Struct { id, args, reuse } => self.struct_value(*id, &self.values(args), reuse),
            Rvalue::Variant {
                id,
                variant,
                args,
                reuse,
            } => self.variant(*id, *variant, &self.values(args), reuse),
            Rvalue::ArrayLit(elements) => self.array_lit(ty(), &self.values(elements)),
            Rvalue::ArrayFill { value, len, span } => {
                let (filler, _) = self.operand(value);
                let (count, _) = self.operand(len);
                self.array_fill(filler, count.into_int_value(), ty(), *span)
            }
            Rvalue::Slice {
                base,
                start,
                end,
                inclusive,
                safe,
                span,
            } => {
                let (value, base_ty) = self.operand(base);
                let bound = |op: &Option<Operand>| {
                    op.as_ref().map(|op| self.operand(op).0.into_int_value())
                };
                let (start, end) = (bound(start), bound(end));
                self.slice((value, base_ty), (start, end), (*inclusive, *safe), *span)
            }
            Rvalue::Wrap(op) => self.wrap(ty(), self.operand(op).0),
            Rvalue::ToAny(op) => {
                let (value, source) = self.operand(op);
                self.to_any(source, value, ty())
            }
            Rvalue::Trim(op) => {
                let (value, ty) = self.operand(op);
                self.trim(ty, value)
            }
            Rvalue::DynCall {
                interface,
                iargs,
                method,
                args,
                modes,
            } => {
                let rest = TypeArgs::intern(&iargs.get()[1..]);
                return self.dyn_call((*interface, rest, *method), (args, modes), dest_ty);
            }
            Rvalue::Concat { lhs, rhs } => {
                let lhs = self.operand(lhs).0;
                self.concat(lhs, self.operand(rhs).0)
            }
            Rvalue::Interpolate { parts, formats, .. } => {
                let parts: Vec<_> = (parts.iter())
                    .map(|part| {
                        self.cut_long_block();
                        self.operand(part)
                    })
                    .collect();
                // Text, numbers, `bool` and `char` go in one block of known size; a compound part
                // goes through a sink.
                // The result is a new block: it keeps none of the parts, which the MIR releases.
                if parts.iter().all(|&(_, ty)| text_part(ty)) {
                    self.interpolate(&parts, formats)
                } else {
                    self.interpolate_compound(&parts, formats)
                }
            }
            Rvalue::ReadLine => self.read_line(),
            Rvalue::MainFailed { lines, left_out } => {
                let (lines_val, _) = self.operand(lines);
                let (left_out_val, _) = self.operand(left_out);
                self.emit_main_failed(lines_val, left_out_val);
                return None;
            }
            Rvalue::Out { .. } => {
                unreachable!("`Statement::Assign` should handle `Rvalue::Out` directly")
            }
            Rvalue::SetOut { index, value } => {
                debug_assert!(
                    matches!(value, Operand::Move(local) if local.0 == *index)
                        || matches!(
                            value,
                            Operand::Read(place)
                                if place.local.0 == *index && place.projections.is_empty()
                        ),
                    "`set_out` should hand back its own `mut` parameter local"
                );
                self.check_not_moved(LocalId(*index));
                return None;
            }
            Rvalue::Chars(op) => self.chars(self.operand(op).0),
            Rvalue::Bytes(op) => self.bytes(self.operand(op).0),
            Rvalue::ToBytes { value, endian } => {
                let (val, val_ty) = self.operand(value);
                self.to_bytes(val, val_ty, *endian)
            }
            Rvalue::FromBytes {
                bytes,
                target,
                endian,
            } => self.decode_bytes(self.operand(bytes).0, *target, *endian),
            Rvalue::Words(op) => self.words(self.operand(op).0),
            Rvalue::Lines(op) => self.lines(self.operand(op).0),
            Rvalue::File { op, args } => {
                let values: Vec<_> = args.iter().map(|arg| self.operand(arg).0).collect();
                self.file_op(*op, &values)
            }
            Rvalue::FromChars(op) => self.string_from_chars(self.operand(op).0),
            Rvalue::Len(op) => self.value_len(self.operand(op).0).into(),
            Rvalue::LenWords(op) => self.len_words(self.operand(op).0).into(),
            Rvalue::LenLines(op) => self.len_lines(self.operand(op).0).into(),
            Rvalue::Convert { operand, wrapping } => {
                let (value, from) = self.operand(operand);
                if *wrapping {
                    self.wrap_convert(from, ty(), value)
                } else {
                    self.convert(from, ty(), value)
                }
            }
            Rvalue::Math { op, operands } => {
                let (first_val, operand_ty) = self.operand(&operands[0]);
                let mut values = Vec::with_capacity(operands.len());
                values.push(first_val);
                for o in &operands[1..] {
                    values.push(self.operand(o).0);
                }
                self.math(*op, operand_ty, ty(), &values)
            }
            Rvalue::Unary { op, operand, span } => {
                let (value, ty) = self.operand(operand);
                self.unary(*op, ty, value, *span)
            }
            Rvalue::Binary { op, lhs, rhs, span } => {
                let (lhs, ty) = self.operand(lhs);
                self.binary(*op, ty, lhs, self.operand(rhs).0, *span)
            }
            Rvalue::Compare { op, lhs, rhs } => {
                let (lhs, ty) = self.operand(lhs);
                self.compare(*op, ty, lhs, self.operand(rhs).0).into()
            }
            Rvalue::Equal {
                negated,
                lhs,
                rhs,
                none,
                ..
            } => {
                let (lhs, ty) = self.operand(lhs);
                let (rhs, other) = self.operand(rhs);
                // `x == None` tests whether `x` holds a value. It compares no payload, so it
                // calls no `eq` helper, which a class or a struct may have none of.
                if let Some(side) = none {
                    let (value, held) = match side {
                        Side::Lhs => (rhs, other),
                        Side::Rhs => (lhs, ty),
                    };
                    let present = self.has_value(held, value, "present");
                    return Some(if *negated {
                        present.into()
                    } else {
                        self.builder
                            .build_not(present, "none")
                            .expect(POSITIONED)
                            .into()
                    });
                }
                self.equal_value(*negated, ty, lhs, rhs).into()
            }
            Rvalue::Print {
                stream, operand, ..
            } => {
                let (value, ty) = self.operand(operand);
                self.print(*stream, ty, value);
                return None;
            }
            Rvalue::Dbg {
                at, text, operand, ..
            } => {
                let (value, ty) = self.operand(operand);
                self.dbg(*at, text, ty, value);
                return None;
            }
        };
        Some(value)
    }

    /// The values of `operands`, left to right.
    fn values(&self, operands: &[Operand]) -> Vec<BasicValueEnum<'ctx>> {
        (operands.iter())
            .map(|op| {
                self.cut_long_block();
                self.operand(op).0
            })
            .collect()
    }

    /// The value of `op` and its type. A read takes no reference; a move leaves its local
    /// empty.
    fn operand(&self, op: &Operand) -> (BasicValueEnum<'ctx>, Type) {
        match op {
            Operand::Const(c) => self.constant(c),
            Operand::Read(place) => self.read(place, true),
            Operand::Move(local) => (self.move_local(*local), self.types[local.0]),
            Operand::Use(_) | Operand::Guarded(_) => {
                unreachable!("the ownership pass should leave no `use` for codegen")
            }
        }
    }

    /// The value of `c` and its type. A string is its literal's global, borrowed.
    fn constant(&self, c: &Const) -> (BasicValueEnum<'ctx>, Type) {
        match c {
            Const::Int(n, ty) => {
                let int = self
                    .llvm_type(*ty)
                    .expect("lowering should give an integer constant an integer type, which has an LLVM type")
                    .into_int_type();
                (int.const_int(n.cast_unsigned(), false).into(), *ty)
            }
            Const::Float(x, ty) => {
                let float = self
                    .llvm_type(*ty)
                    .expect("lowering should give a float constant a float type, which has an LLVM type")
                    .into_float_type();
                (float.const_float(*x).into(), *ty)
            }
            Const::Bool(b) => (
                self.context
                    .bool_type()
                    .const_int(u64::from(*b), false)
                    .into(),
                Type::BOOL,
            ),
            Const::Char(c) => (
                self.context
                    .i32_type()
                    .const_int(u64::from(*c), false)
                    .into(),
                Type::CHAR,
            ),
            Const::None { ty, .. } => (self.empty(*ty), *ty),
            Const::Str(text) => (self.string_const(text), Type::STRING),
            Const::Unit => (self.context.const_struct(&[], false).into(), Type::UNIT),
        }
    }

    /// The value at `place`, not retained, and its type. With `checked`, each index is checked
    /// against its array's length first, as a read does; a `take` follows its place's `check`.
    fn read(&self, place: &Place, checked: bool) -> (BasicValueEnum<'ctx>, Type) {
        self.read_at(place.local, &place.projections, checked)
    }

    /// `read` of `local` through `projections`.
    fn read_at(
        &self,
        local: LocalId,
        projections: &[Projection],
        checked: bool,
    ) -> (BasicValueEnum<'ctx>, Type) {
        match projections.split_last() {
            None => {
                self.check_not_moved(local);
                (self.load_local(local), self.types[local.0])
            }
            // `payload_value` reads a boxed `F?`, which has no address.
            Some((&Projection::Payload { variant, field }, outer)) => {
                let (address, ty, _) = self.address(local, outer, checked);
                let id = enum_of(ty);
                let ty = self.program.enums[id.0].variants[variant].fields[field].ty;
                (
                    self.payload_value(address, Inline::Enum(id), variant, field),
                    ty,
                )
            }
            // A field of a struct has no TBAA tag, and a boxed `F?` field has no address of a
            // value: `boxed_value` reads its storage.
            Some((Projection::StructField { .. }, _)) => {
                let (address, ty, _, boxed) = self.located(local, projections, checked);
                let value = if boxed {
                    self.boxed_value(address, ty)
                } else {
                    self.load_live_place(ty, address, "load", None)
                };
                (value, ty)
            }
            Some((Projection::Some, outer)) => {
                let (optional, ty) = self.read_at(local, outer, checked);
                let payload = crate::types::expect_optional(ty);
                (self.optional_value(ty, optional, "some"), payload)
            }
            // An element has a TBAA tag, and the value in a box has none.
            Some((Projection::Index { .. } | Projection::Box, _)) => {
                let (address, ty, tag) = self.address(local, projections, checked);
                (self.load_live_place(ty, address, "load", tag), ty)
            }
        }
    }

    /// The address of `local` through `projections`, the type of the value there, and the TBAA
    /// tag of the last step when it is a field or an element. A field or index step loads the
    /// pointer that the step before it reached. With `checked`, each index is checked against
    /// its array's length. Every root read, a store's and a `switch`'s included, comes through
    /// here, so this is where a root slot is checked for a move (`check_not_moved`).
    fn address(
        &self,
        local: LocalId,
        projections: &[Projection],
        checked: bool,
    ) -> (PointerValue<'ctx>, Type, Option<MetadataValue<'ctx>>) {
        let (address, ty, tag, boxed) = self.located(local, projections, checked);
        assert!(
            !boxed,
            "mir should only test the presence of a boxed `F?`, which has no address of a value"
        );
        (address, ty, tag)
    }

    /// Returns `(slot, ty)` for a boxed field write or token take. When `place` ends at a leaf
    /// `Projection::Some` of a boxed `F?`, returns the outer box pointer slot and `F`.
    fn boxed_write_slot(&self, place: &Place) -> (PointerValue<'ctx>, Type) {
        if let Some((Projection::Some, outer)) = place.projections.split_last() {
            let (slot, outer_ty, _, boxed) = self.located(place.local, outer, false);
            assert!(
                boxed && enums::nested(outer_ty).is_none(),
                "a boxed write through `Projection::Some` should target a leaf boxed optional"
            );
            let inner = crate::types::expect_optional(outer_ty);
            (slot, inner)
        } else {
            let (slot, ty, _, boxed) = self.located(place.local, &place.projections, false);
            assert!(
                boxed,
                "a token take or reuse store should target a boxed field slot"
            );
            (slot, ty)
        }
    }

    /// `address`, and whether the address is the storage of a boxed field of an optional type,
    /// whose box may be `null`, in place of the address of a value.
    fn located(
        &self,
        local: LocalId,
        projections: &[Projection],
        checked: bool,
    ) -> (PointerValue<'ctx>, Type, Option<MetadataValue<'ctx>>, bool) {
        self.check_not_moved(local);
        let (address, _) = self.slot(local);
        let mut cursor = PlaceCursor {
            address,
            ty: self.types[local.0],
            tag: None,
            boxed: false,
        };
        for projection in projections {
            cursor = self.step_located(cursor, projection, checked);
        }
        (cursor.address, cursor.ty, cursor.tag, cursor.boxed)
    }

    /// Advances `cursor` across one `projection`, checking bounds when `checked`.
    fn step_located(
        &self,
        mut cursor: PlaceCursor<'ctx>,
        projection: &Projection,
        checked: bool,
    ) -> PlaceCursor<'ctx> {
        let (address, ty, tag) = match projection {
            Projection::Payload { variant, field } => {
                let id = enum_of(cursor.ty);
                let place;
                (place, cursor.boxed) =
                    self.field_place(cursor.address, Inline::Enum(id), *variant, *field);
                (
                    place,
                    self.program.enums[id.0].variants[*variant].fields[*field].ty,
                    None,
                )
            }
            Projection::Index { index, span } => {
                // `tag` is the tag of the array's own place, the step before this one.
                let data = self.load_data(cursor.ty, cursor.address, cursor.tag);
                let non_neg = self.operand_non_negative(index);
                let index = self.operand(index).0.into_int_value();
                if checked {
                    self.check_bounds(
                        self.load_len(cursor.ty, cursor.address, cursor.tag),
                        index,
                        non_neg,
                        *span,
                    );
                }
                let element = element_of(cursor.ty);
                (
                    self.element_ptr(element, data, index),
                    element,
                    Some(self.element_tag),
                )
            }
            Projection::Some => {
                let place;
                (place, cursor.ty, cursor.boxed) =
                    self.some_place(cursor.address, cursor.ty, cursor.boxed);
                (place, cursor.ty, None)
            }
            // A struct field has no TBAA tag: an access with no tag may alias any other. A
            // boxed field gives its storage, as `boxed` says, and a `Box` after it the value.
            &Projection::StructField { index } => {
                let id = struct_of(cursor.ty);
                let field = &self.program.structs[id.0].fields[index];
                cursor.boxed = field.boxed;
                (
                    self.struct_field_ptr(id, cursor.address, index),
                    field.ty,
                    None,
                )
            }
            Projection::Box => {
                let pointer = self.load_pointer(cursor.address);
                cursor.boxed = false;
                (
                    self.box_value(boxed_type(cursor.ty), pointer),
                    cursor.ty,
                    None,
                )
            }
        };
        PlaceCursor {
            address,
            ty,
            tag,
            boxed: cursor.boxed,
        }
    }

    /// Walks `place` from `start` once, checking each active index and making each box or array
    /// unique outermost first.
    fn prepare_unique(&self, place: &Place, start: mir::UniqueStart) {
        debug_assert!(
            start == mir::UniqueStart::Root
                || matches!(place.projections.first(), Some(Projection::Index { .. })),
            "AfterRootIndex should start with an Index projection"
        );
        self.check_not_moved(place.local);
        let (address, _) = self.slot(place.local);
        let mut cursor = PlaceCursor {
            address,
            ty: self.types[place.local.0],
            tag: None,
            boxed: false,
        };
        let skip = match start {
            mir::UniqueStart::Root => 0,
            mir::UniqueStart::AfterRootIndex => 1,
        };
        for (i, projection) in place.projections.iter().enumerate() {
            match projection {
                Projection::Index { index, span } if i >= skip => {
                    let non_neg = self.operand_non_negative(index);
                    let index = self.operand(index).0.into_int_value();
                    self.check_bounds(
                        self.load_len(cursor.ty, cursor.address, cursor.tag),
                        index,
                        non_neg,
                        *span,
                    );
                    self.unique(cursor.address, cursor.ty);
                }
                Projection::Box => self.box_unique(cursor.address, cursor.ty),
                Projection::Some if cursor.boxed && enums::nested(cursor.ty).is_none() => {
                    self.box_unique(cursor.address, enums::type_of(boxed_type(cursor.ty)));
                }
                Projection::Index { .. }
                | Projection::Payload { .. }
                | Projection::Some
                | Projection::StructField { .. } => {}
            }
            cursor = self.step_located(cursor, projection, false);
        }
        if place.projections.is_empty() {
            self.unique(cursor.address, cursor.ty);
        }
    }

    /// The first element of the array of type `ty` at `address`, tagged `tag` when its place has
    /// one.
    fn load_data(
        &self,
        ty: Type,
        address: PointerValue<'ctx>,
        tag: Option<MetadataValue<'ctx>>,
    ) -> PointerValue<'ctx> {
        self.load_word(ty, address, 1, "data", tag)
            .into_pointer_value()
    }

    /// The length of the array or string of type `ty` at `address`, tagged `tag` when its place
    /// has one, and marked as `mark_len_range` does.
    fn load_len(
        &self,
        ty: Type,
        address: PointerValue<'ctx>,
        tag: Option<MetadataValue<'ctx>>,
    ) -> IntValue<'ctx> {
        self.load_word(ty, address, 2, "len", tag).into_int_value()
    }

    /// The pointer at `address`: an object, or the block of an array or a string.
    fn load_pointer(&self, address: PointerValue<'ctx>) -> PointerValue<'ctx> {
        self.builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                address,
                "pointer",
            )
            .expect(POSITIONED)
            .into_pointer_value()
    }

    /// Calls `sisu_main_failed` with the `(ptr, len)` pairs copied from `lines` (at most 33).
    fn emit_main_failed(&self, lines: BasicValueEnum<'ctx>, left_out: BasicValueEnum<'ctx>) {
        let i64_type = self.context.i64_type();
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let str_type = self
            .context
            .struct_type(&[ptr_type.into(), i64_type.into()], false);
        let buf_type = str_type.array_type(33);
        let buf = self.entry_alloca(buf_type.into(), "fail.lines");
        let data = self.value_data(lines);
        let raw_len = self.value_len(lines);
        let cap = i64_type.const_int(33, false);
        let over = self
            .builder
            .build_int_compare(IntPredicate::UGT, raw_len, cap, "over")
            .expect(POSITIONED);
        let count = self
            .builder
            .build_select(over, cap, raw_len, "count")
            .expect(POSITIONED)
            .into_int_value();
        let elem_ty = self
            .llvm_type(Type::STRING)
            .expect("`string` should have an LLVM type");
        self.count_loop(count, |index| {
            let elem = self.load(elem_ty, self.element_ptr(Type::STRING, data, index));
            let ptr = self.value_data(elem);
            let len = self.value_len(elem);
            #[expect(
                unsafe_code,
                reason = "inkwell marks `build_in_bounds_gep` unsafe for LLVM pointer bounds"
            )]
            // SAFETY: `count <= 33` and `index < count`, so `buf[index]` is within `[33 x Str]`.
            let slot = unsafe {
                self.builder
                    .build_in_bounds_gep(str_type, buf, &[index], "str")
                    .expect(POSITIONED)
            };
            let ptr_field = self
                .builder
                .build_struct_gep(str_type, slot, 0, "ptr")
                .expect("`Str` should have field 0");
            self.store(ptr_field, ptr.into());
            let len_field = self
                .builder
                .build_struct_gep(str_type, slot, 1, "len")
                .expect("`Str` should have field 1");
            self.store(len_field, len.into());
        });
        let left_out_val = left_out.into_int_value();
        self.call(
            self.runtime("sisu_main_failed"),
            &[buf.into(), count.into(), left_out_val.into()],
        );
    }

    /// `define i32 @main(i32 %argc, ptr %argv)`, which the C startup code calls: runs
    /// `mir.main` (`sisu.main`, or `sisu.$entry` when `main` returns `unit | E`), passing it
    /// `args` when it takes them, flushes standard output, and returns its exit code.
    /// The entry function owns `args` and releases it, as any counted parameter.
    fn c_main(&self) {
        let i32_type = self.context.i32_type();
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let main = self.module.add_function(
            "main",
            i32_type.fn_type(&[i32_type.into(), ptr_type.into()], false),
            None,
        );
        self.builder
            .position_at_end(self.context.append_basic_block(main, "entry"));
        let main_id = self
            .mir
            .main
            .map(FuncId)
            .expect("the checker should reject a program without a `main` function");
        debug_assert!(
            self.refers_only_to_exported(main_id),
            "`main` is not defined in unit 0 and is not exported, so the link would fail"
        );
        let [count, strings] = [(0, "argc"), (1, "argv")].map(|(n, name)| {
            let param = main
                .get_nth_param(n)
                .expect("the C `main` should take `argc` and `argv`, as declared above");
            param.set_name(name);
            param
        });
        let args_type = Type::intern(TypeKind::Array(Type::STRING));
        let entry = &self.mir.functions[main_id.0];
        let param_tys: Vec<Type> = entry.locals[..entry.params].iter().map(|p| p.ty).collect();
        let sig = CallSig::for_function(entry, &param_tys);
        let mut mut_args_slot = None;
        let passed = if param_tys.is_empty() {
            Vec::new()
        } else {
            let args = self.args(count.into_int_value(), strings.into_pointer_value());
            if entry.muts[0] {
                let ty = self
                    .llvm_type(args_type)
                    .expect("the arguments of `main` should have a value type");
                let slot = self.entry_alloca(ty, "args");
                self.store(slot, args);
                mut_args_slot = Some(slot);
                vec![CallArg::MutSlot(slot)]
            } else {
                vec![CallArg::Value(args, args_type)]
            }
        };
        // A `mut` parameter of `main` mutates its slot in place. Nothing reads the final value,
        // so it is released after the call.
        let result = self.emit_call(CallTarget::Direct(main_id), &sig, None, &passed, None);
        if let Some(slot) = mut_args_slot {
            self.release(self.load_words(args_type, slot, None), args_type);
        }
        // `print` buffers; this delivers what is left, or panics if standard output fails.
        self.call(self.runtime("sisu_flush_stdout"), &[]);
        if self.rc_fault.is_some() {
            self.call(self.runtime("sisu_rc_check_exit"), &[]);
        }
        let code = if entry.ret == Type::UNIT {
            i32_type.const_zero()
        } else {
            result
                .expect("`$entry` should return an `i32` exit code")
                .into_int_value()
        };
        self.builder.build_return(Some(&code)).expect(POSITIONED);
    }

    /// Emits `store i8 1` into `@__sisu_cov[id]`.
    #[expect(
        unsafe_code,
        reason = "inkwell marks `build_in_bounds_gep` unsafe for LLVM pointer bounds"
    )]
    fn emit_cover(&self, id: u32) {
        let cov = self
            .module
            .get_global("__sisu_cov")
            .expect("coverage global should be declared when `Statement::Cover` is emitted");
        let i8_type = self.context.i8_type();
        let i64_type = self.context.i64_type();
        let array_type = cov.get_value_type().into_array_type();
        debug_assert!(
            id < array_type.len(),
            "coverage point id should be below `@__sisu_cov` length"
        );
        // SAFETY: `id` is a numbered index strictly below `cov_len`, the length of `@__sisu_cov`.
        let slot = unsafe {
            self.builder.build_in_bounds_gep(
                array_type,
                cov.as_pointer_value(),
                &[
                    i64_type.const_zero(),
                    i64_type.const_int(u64::from(id), false),
                ],
                "cov",
            )
        }
        .expect(POSITIONED);
        self.builder
            .build_store(slot, i8_type.const_int(1, false))
            .expect(POSITIONED);
    }

    /// Declares the shared `@__sisu_cov` coverage bitmap: unit 0 defines it as zero-initialized
    /// hidden external in split builds (internal in single-unit builds), and other units declare
    /// it external hidden.
    fn declare_cov_global(&self, cov_len: usize) {
        let count = u32::try_from(cov_len).expect("coverage bitmap length should fit in u32");
        let array_type = self.context.i8_type().array_type(count);
        let global = self.module.add_global(array_type, None, "__sisu_cov");
        if self.unit.is_split() {
            global.set_linkage(Linkage::External);
            global.set_visibility(GlobalVisibility::Hidden);
            if self.unit.index == 0 {
                global.set_initializer(&array_type.const_zero());
            }
        } else {
            global.set_linkage(Linkage::Internal);
            global.set_initializer(&array_type.const_zero());
        }
    }

    /// Emits the C `main` harness (`__sisu_test_main`) for `CompileMode::Test` and
    /// `CompileMode::Verify`: parses test flags, dispatches to the selected `@test` function,
    /// flushes stdout, writes the report, and runs optional RC leak checks.
    fn c_test_main(&self, cov_len: usize) {
        let i32_type = self.context.i32_type();
        let i64_type = self.context.i64_type();
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let main = self.module.add_function(
            "main",
            i32_type.fn_type(&[i32_type.into(), ptr_type.into()], false),
            None,
        );
        let entry = self.context.append_basic_block(main, "entry");
        self.builder.position_at_end(entry);
        let [count, strings] = [(0, "argc"), (1, "argv")].map(|(n, name)| {
            let param = main
                .get_nth_param(n)
                .expect("the C `main` should take `argc` and `argv`, as declared above");
            param.set_name(name);
            param
        });
        let cov_ptr = if cov_len > 0 {
            self.module
                .get_global("__sisu_cov")
                .expect("coverage global should be declared when `cov_len > 0`")
                .as_pointer_value()
        } else {
            ptr_type.const_null()
        };
        let cov_len_val = int_const(i64_type, cov_len);
        let index = self
            .builder
            .build_call(
                self.runtime("sisu_test_init"),
                &[
                    count.into(),
                    strings.into(),
                    cov_ptr.into(),
                    cov_len_val.into(),
                ],
                "test.index",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_test_init` should return an `i64` test index")
            .into_int_value();

        let done = self.context.append_basic_block(main, "done");
        let invalid = self.context.append_basic_block(main, "invalid");
        let test_ids: Vec<usize> = self
            .mir
            .functions
            .iter()
            .enumerate()
            .filter_map(|(id, f)| f.is_test.then_some(id))
            .collect();
        let mut cases = Vec::with_capacity(test_ids.len());
        for (case_idx, func_id) in test_ids.into_iter().enumerate() {
            debug_assert!(
                self.refers_only_to_exported(FuncId(func_id)),
                "test function `{}` is not defined in unit 0 and is not exported",
                self.mir.functions[func_id].name
            );
            let bb = self
                .context
                .append_basic_block(main, &format!("test.{case_idx}"));
            self.builder.position_at_end(bb);
            self.call(self.functions[func_id], &[]);
            self.branch_to(done);
            cases.push((int_const(i64_type, case_idx), bb));
        }

        self.builder.position_at_end(entry);
        self.builder
            .build_switch(index, invalid, &cases)
            .expect(POSITIONED);

        self.builder.position_at_end(invalid);
        self.builder
            .build_return(Some(&i32_type.const_int(2, false)))
            .expect(POSITIONED);

        self.builder.position_at_end(done);
        self.call(self.runtime("sisu_flush_stdout"), &[]);
        self.call(
            self.runtime("sisu_test_finish_report"),
            &[ptr_type.const_null().into(), i64_type.const_zero().into()],
        );
        if self.rc_fault.is_some() {
            self.call(self.runtime("sisu_rc_check_exit"), &[]);
        }
        self.builder
            .build_return(Some(&i32_type.const_zero()))
            .expect(POSITIONED);
    }

    fn current_block(&self) -> BasicBlock<'ctx> {
        self.builder.get_insert_block().expect(POSITIONED)
    }

    fn current_function(&self) -> FunctionValue<'ctx> {
        self.current_block()
            .get_parent()
            .expect("the block the builder is positioned in should belong to a function")
    }

    /// `lhs == rhs`, or `!=` when `negated`, on two evaluated operands of type `ty`.
    fn equal_value(
        &self,
        negated: bool,
        ty: Type,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> IntValue<'ctx> {
        if negated && is_bitwise_eq_scalar(ty) {
            return self.int_compare(IntPredicate::NE, lhs.into_int_value(), rhs.into_int_value());
        }
        if negated {
            let equal = self.equal(ty, lhs, rhs);
            return self.builder.build_not(equal, "not").expect(POSITIONED);
        }
        self.equal(ty, lhs, rhs)
    }

    /// An `alloca` at the start of the function's entry block, wherever the variable sits:
    /// `mem2reg` promotes only entry-block allocas, and one in a loop body would grow the
    /// stack on every iteration.
    fn entry_alloca(&self, ty: BasicTypeEnum<'ctx>, name: &str) -> PointerValue<'ctx> {
        let entry = self.current_function().get_first_basic_block().expect(
            "a function with a body should have an entry block before any alloca is emitted",
        );
        let builder = self.context.create_builder();
        match entry.get_first_instruction() {
            Some(first) => builder.position_before(&first),
            None => builder.position_at_end(entry),
        }
        builder.build_alloca(ty, name).expect(POSITIONED)
    }

    /// The value a place held before an assignment.
    fn load(&self, ty: BasicTypeEnum<'ctx>, ptr: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        self.copied_at(ty, ptr, "old")
    }

    fn store(&self, ptr: PointerValue<'ctx>, value: BasicValueEnum<'ctx>) {
        self.store_value(ptr, value, None);
    }

    /// Widens an integer value for the runtime's decimal formatting ABI.
    /// Returns `(unsigned_u64_abi, widened_value)`.
    pub(super) fn int_print_arg(
        &self,
        int: number::IntType,
        value: IntValue<'ctx>,
    ) -> (bool, IntValue<'ctx>) {
        let i64_type = self.context.i64_type();
        match int {
            number::IntType::I64 => (false, value),
            number::IntType::I8 | number::IntType::I16 | number::IntType::I32 => {
                let widened = self
                    .builder
                    .build_int_s_extend(value, i64_type, "widened")
                    .expect(POSITIONED);
                (false, widened)
            }
            number::IntType::U8 => {
                let widened = self
                    .builder
                    .build_int_z_extend(value, i64_type, "widened")
                    .expect(POSITIONED);
                (false, widened)
            }
            number::IntType::U16 | number::IntType::U32 => {
                let widened = self
                    .builder
                    .build_int_z_extend(value, i64_type, "widened")
                    .expect(POSITIONED);
                (true, widened)
            }
            number::IntType::U64 => (true, value),
        }
    }

    /// `print` or `eprint` of an evaluated operand of type `ty`, which it borrows.
    fn print(&self, stream: Stream, ty: Type, value: BasicValueEnum<'ctx>) {
        let printers = self.printers[stream.index()];
        let (print, arg, is_bool) = match ty.kind() {
            TypeKind::String => {
                self.print_string(stream, value);
                return;
            }
            TypeKind::Float(float) => {
                let callee = match float {
                    number::FloatType::F32 => printers.f32,
                    number::FloatType::F64 => printers.f64,
                };
                self.builder
                    .build_call(callee, &[value.into_float_value().into()], "")
                    .expect(POSITIONED);
                return;
            }
            TypeKind::Int(int) => {
                let (unsigned, arg) = self.int_print_arg(int, value.into_int_value());
                let callee = if unsigned { printers.u64 } else { printers.int };
                (callee, arg, false)
            }
            TypeKind::Bool => (printers.bool, value.into_int_value(), true),
            TypeKind::Char => (printers.char, value.into_int_value(), false),
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
            TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Array(_)
            | TypeKind::Enum(..)
            | TypeKind::Optional(_)
            | TypeKind::Any(..)
            | TypeKind::Function(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..) => {
                self.print_compound(stream, ty, value);
                return;
            }
        };
        let call = self
            .builder
            .build_call(print, &[arg.into()], "")
            .expect(POSITIONED);
        if is_bool {
            call.add_attribute(AttributeLoc::Param(0), zeroext(self.context));
        }
    }

    /// Panics with `<path>:<line>:<col>: <message>`, for the start of `span`, when `fails`
    /// holds; see `panic_with`. In a prelude function the location is its caller's.
    fn panic_if(&self, fails: IntValue<'ctx>, span: Span, message: &str) {
        debug_assert!(
            !message.contains(": "),
            "panic_if message `{message}` should not contain `: `"
        );
        self.panic_with(fails, |codegen| {
            if let Some((at, at_len)) = codegen.caller.get() {
                let (msg, len) = codegen.text(message);
                (
                    codegen.panic_message,
                    vec![at.into(), at_len.into(), msg.into(), len.into()],
                )
            } else {
                let (msg, len) = codegen.text(&format!("{}: {message}", codegen.location(span)));
                (codegen.panic, vec![msg.into(), len.into()])
            }
        });
    }

    /// `<path>:<line>:<col>` for the start of `span`, which is in the user's file: a panic in
    /// the prelude reports the location of its caller.
    fn location(&self, span: Span) -> String {
        assert!(
            !span.in_prelude(),
            "a prelude span should not reach a baked location: the function should report its caller's"
        );
        let (line, col) = self.analyses.lines.line_col(self.source, span.start());
        format!("{}:{line}:{col}", self.path)
    }

    /// A pointer to the bytes of `text`, in a global, and its length: the message of a panic, or
    /// the position that a panic or a `dbg` reports. The builder is positioned.
    fn text(&self, text: &str) -> (PointerValue<'ctx>, IntValue<'ctx>) {
        let ptr = self
            .builder
            .build_global_string_ptr(text, "report.text")
            .expect(POSITIONED);
        let len = self.context.i64_type().const_int(
            u64::try_from(text.len()).expect("a text should be shorter than 2^64 bytes"),
            false,
        );
        (ptr.as_pointer_value(), len)
    }

    /// The position that a panic or a `dbg` at `span` reports: the text and its length. A prelude
    /// function takes it from its caller.
    fn report_site(&self, span: Span) -> (PointerValue<'ctx>, IntValue<'ctx>) {
        self.caller
            .get()
            .unwrap_or_else(|| self.text(&self.location(span)))
    }

    /// Branches to a fresh panic block when `fails` holds, and continues in a fresh block
    /// otherwise. The panic block calls the function and arguments that `report` gives, which
    /// never returns.
    fn panic_with(
        &self,
        fails: IntValue<'ctx>,
        report: impl FnOnce(&Self) -> (FunctionValue<'ctx>, Vec<BasicMetadataValueEnum<'ctx>>),
    ) {
        let current = self.current_function();
        let panic_block = self.context.append_basic_block(current, "panic");
        let ok = self.context.append_basic_block(current, "ok");
        self.builder
            .build_conditional_branch(fails, panic_block, ok)
            .expect(POSITIONED);
        self.builder.position_at_end(panic_block);
        let (function, args) = report(self);
        self.builder
            .build_call(function, &args, "")
            .expect(POSITIONED);
        self.builder.build_unreachable().expect(POSITIONED);
        self.builder.position_at_end(ok);
    }

    /// Counts one more statement or part in the current block. At `-O0`, after `BLOCK_CUT` of
    /// them, the block ends with a `br` to a new block, and codegen goes on there. Call it only
    /// where the block has no terminator and no `phi` will take it as an incoming block.
    fn cut_long_block(&self) {
        if self.level != OptLevel::O0 {
            return;
        }
        let count = self.since_cut.get();
        if count < BLOCK_CUT {
            self.since_cut.set(count + 1);
            return;
        }
        let next = (self.context).append_basic_block(self.current_function(), "cut");
        self.branch_to(next);
        self.builder.position_at_end(next);
        self.since_cut.set(1);
    }

    fn branch_to(&self, block: BasicBlock<'ctx>) {
        self.builder
            .build_unconditional_branch(block)
            .expect(POSITIONED);
    }

    fn branch_on(
        &self,
        condition: IntValue<'ctx>,
        then: BasicBlock<'ctx>,
        other: BasicBlock<'ctx>,
    ) {
        self.builder
            .build_conditional_branch(condition, then, other)
            .expect(POSITIONED);
    }

    /// Branches on `value`: straight to `default` when `cases` is empty, by `icmp` for one case,
    /// and by `switch` for more. At `-O0` on x86-64, `FastISel` selects `br` and `icmp`, while
    /// `switch` falls back to `SelectionDAG`.
    fn switch(
        &self,
        value: IntValue<'ctx>,
        default: BasicBlock<'ctx>,
        mut cases: impl ExactSizeIterator<Item = (IntValue<'ctx>, BasicBlock<'ctx>)>,
    ) {
        match cases.len() {
            0 => self.branch_to(default),
            1 => {
                let (case, target) = cases
                    .next()
                    .expect("a one-item iterator should yield an item");
                let matched = self.int_compare(IntPredicate::EQ, value, case);
                self.branch_on(matched, target, default);
            }
            _ => {
                let cases: Vec<_> = cases.collect();
                self.builder
                    .build_switch(value, default, &cases)
                    .expect(POSITIONED);
            }
        }
    }

    fn phi<V: BasicValue<'ctx>>(
        &self,
        ty: impl BasicType<'ctx>,
        incoming: &[(V, BasicBlock<'ctx>)],
    ) -> BasicValueEnum<'ctx> {
        let phi = self.builder.build_phi(ty, "phi").expect(POSITIONED);
        for (value, block) in incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        let stored = incoming
            .first()
            .and_then(|(value, _)| self.memory_type(value.as_basic_value_enum()));
        match stored {
            Some(stored) => self.in_memory(phi.as_basic_value().into_pointer_value(), stored),
            None => phi.as_basic_value(),
        }
    }
}

/// How hard LLVM optimizes: not at all (`always-inline,mem2reg` only), `-O2` or `-O3`.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum OptLevel {
    /// No `-O` flag names it.
    #[value(skip)]
    O0,
    #[value(name = "2")]
    O2,
    #[value(name = "3")]
    O3,
}

/// Initializes LLVM's native target. The driver calls it once on the calling thread, before the
/// threads of a split build make their target machines with `create_target_machine`.
pub(crate) fn initialize_native_target() -> Result<(), String> {
    Target::initialize_native(&InitializationConfig::default())
}

/// A target machine for the host `sisu` runs on. It initializes the native target first, so it
/// suits one thread.
pub(crate) fn target_machine(level: OptLevel) -> Result<TargetMachine, String> {
    initialize_native_target()?;
    create_target_machine(level)
}

/// A target machine for the host `sisu` runs on, after `initialize_native_target`. Several
/// threads can each make their own. inkwell takes a read lock for the lookup of the target, and
/// the initialization takes the write lock.
pub(crate) fn create_target_machine(level: OptLevel) -> Result<TargetMachine, String> {
    let triple = TargetMachine::get_default_triple();
    let target = Target::from_triple(&triple).map_err(|e| e.to_string())?;
    // PIC because Ubuntu's `cc` links position-independent executables by default.
    target
        .create_target_machine(
            &triple,
            "generic",
            "",
            match level {
                OptLevel::O0 => OptimizationLevel::None,
                OptLevel::O2 => OptimizationLevel::Default,
                OptLevel::O3 => OptimizationLevel::Aggressive,
            },
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| "LLVM cannot create a target machine for this host".to_string())
}

/// Makes `context` give no name to a local value (such as `%call`), as LLVM then skips the work to
/// make and to intern each name. A global value keeps its name. The names show only in the IR text.
/// Call it before codegen makes a value: a name that a value has already keeps it.
#[expect(
    unsafe_code,
    reason = "inkwell has no call for `LLVMContextSetDiscardValueNames`, so this calls its llvm-sys"
)]
pub(crate) fn discard_value_names(context: &Context) {
    use inkwell::context::AsContextRef;

    // SAFETY: `context.as_ctx_ref()` stays valid for this call; `Context` is `!Sync`, so only
    // this thread accesses it.
    unsafe { inkwell::llvm_sys::core::LLVMContextSetDiscardValueNames(context.as_ctx_ref(), 1) };
}

/// The pass pipeline: `default<O2>` or `default<O3>`, else `always-inline,mem2reg`, which inlines
/// `@inline` calls and then turns each variable's `alloca` into SSA values.
pub(crate) fn pipeline(level: OptLevel) -> &'static str {
    match level {
        OptLevel::O0 => "always-inline,mem2reg",
        OptLevel::O2 => "default<O2>",
        OptLevel::O3 => "default<O3>",
    }
}

/// Marks each Sisu function in `names`, comma separated, `noinline` so that the optimizer keeps
/// it. The `o2-calls` check uses this to read a caller's own calls; a name that is not a
/// function or has `alwaysinline` is skipped.
pub(crate) fn keep_functions(module: &Module<'_>, names: &str) {
    let alwaysinline = Attribute::get_named_enum_kind_id("alwaysinline");
    let noinline = module
        .get_context()
        .create_enum_attribute(Attribute::get_named_enum_kind_id("noinline"), 0);
    for name in names.split(',') {
        if let Some(function) = module.get_function(&format!("sisu.{name}"))
            && function
                .get_enum_attribute(AttributeLoc::Function, alwaysinline)
                .is_none()
        {
            function.add_attribute(AttributeLoc::Function, noinline);
        }
    }
}

/// The most statements that `tail_return` copies for one call, and the most blocks that hold
/// statements that it walks. The limit keeps the work linear in the size of the function. A call
/// with more cleanup statements after it stays a call. This is so even when each one releases
/// nothing at run time, such as a `release?` of a value that the call moved.
const TAIL_COPY_LIMIT: usize = 8;

/// For each block of `f`, the first block that its chain of empty `goto` blocks reaches. A block
/// that is not an empty `goto` block is its own end. A chain that is a cycle ends at a block of
/// the cycle, which is an empty `goto` block. Each block is walked once, so the work is linear.
fn empty_goto_ends(f: &mir::Function) -> Vec<usize> {
    let count = f.blocks.len();
    let mut ends: Vec<Option<usize>> = vec![None; count];
    let mut on_path = vec![false; count];
    let mut path = Vec::new();
    for start in 0..count {
        let mut block = start;
        let end = loop {
            #[cfg(test)]
            TAIL_STEPS.set(TAIL_STEPS.get() + 1);
            if let Some(end) = ends[block] {
                break end;
            }
            let data = &f.blocks[block];
            match data.term {
                Terminator::Goto(to) if data.stmts.is_empty() && !on_path[block] => {
                    path.push(block);
                    on_path[block] = true;
                    block = to.0;
                }
                // Any terminator other than an empty `goto` ends the chain, so a new kind of
                // terminator falls in this arm correctly.
                _ => break block,
            }
        };
        for block in path.drain(..) {
            ends[block] = Some(end);
            on_path[block] = false;
        }
        ends[start].get_or_insert(end);
    }
    ends.into_iter()
        .map(|end| end.expect("every block should have its end"))
        .collect()
}

/// The statements and the terminator that follow the call that ends `data`, when only cleanup
/// follows it. These are in the blocks that `data` reaches by `goto`, up to a `return` of the
/// call's result. `ends` is `empty_goto_ends(f)`: the walk steps over the empty blocks of a chain
/// at once, so a long chain of `else if` arms costs one step. The result is `None` in five cases.
/// Another statement is in the way. The `return` is more than `TAIL_COPY_LIMIT` statements away.
/// There is no call. A cycle of empty `goto` blocks has no `return`. A block ends in a terminator
/// that is not a `goto` or a `return` of the result.
///
/// `mir::cleanup` in `mir/params.rs` owns the rule for the statements that may follow a tail
/// call.
///
/// `define` emits these in place of the `goto`. The call and its `ret` are then in one LLVM
/// block. The `-O2` pass `TailCallElim` makes a loop of a tail call only when the call's block
/// ends in `ret %call`. A result with several LLVM fields, such as an array, can join the
/// branches of an `if` in one return block. SROA then makes one `phi` for each field. It builds
/// the value again with `insertvalue` in the return block. The call is then not a tail call.
/// A deep recursion then overflows the stack. The original return block stays for the other
/// paths.
fn tail_return<'f>(
    f: &'f mir::Function,
    ends: &[usize],
    data: &'f mir::Block,
) -> Option<(Vec<&'f Statement>, &'f Terminator)> {
    let Some(Statement::Assign {
        dest: Some(dest),
        value: Rvalue::Call { .. },
    }) = data.stmts.last()
    else {
        return None;
    };
    let mut stmts = Vec::new();
    let mut term = &data.term;
    // A step that goes on holds a statement, so the limit bounds the steps.
    for _ in 0..=TAIL_COPY_LIMIT {
        let Terminator::Goto(to) = term else {
            return None;
        };
        let next = &f.blocks[ends[to.0]];
        #[cfg(test)]
        TAIL_STEPS.set(TAIL_STEPS.get() + 1);
        // An empty `goto` block here is a cycle. This ends it at once. The comment above the
        // loop, "A step that goes on holds a statement", needs this: an empty block adds none.
        if next.stmts.is_empty() && matches!(next.term, Terminator::Goto(_)) {
            return None;
        }
        // The size first, so that a call reads at most the limit.
        if stmts.len() + next.stmts.len() > TAIL_COPY_LIMIT {
            return None;
        }
        #[cfg(test)]
        TAIL_STEPS.set(TAIL_STEPS.get() + next.stmts.len());
        if !next.stmts.iter().all(mir::cleanup) {
            return None;
        }
        stmts.extend(&next.stmts);
        // Lowering writes an uncounted result, such as an `i64?`, as a read of the local.
        let returns_result = match &next.term {
            Terminator::Return(Some(Operand::Move(local))) => local == dest,
            Terminator::Return(Some(Operand::Read(place))) => {
                place.projections.is_empty() && place.local == *dest
            }
            _ => false,
        };
        if returns_result {
            return Some((stmts, &next.term));
        }
        term = &next.term;
    }
    None
}

/// Whether an interpolation writes a part of type `ty` itself, in the one block of its result: a
/// number, a `bool`, a `char` or a `string`.
fn text_part(ty: Type) -> bool {
    matches!(
        ty.kind(),
        TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Bool | TypeKind::Char | TypeKind::String
    )
}

/// The cleanup pipeline that runs after `scalarize_struct_phis` splits aggregate phis.
const SCALARIZE_CLEANUP_PASSES: &str = "instcombine<no-verify-fixpoint>,simplifycfg,sccp,correlated-propagation,simplifycfg,instcombine<no-verify-fixpoint>,gvn,loop-mssa(licm,loop-rotate,loop-deletion),indvars,loop-unroll<O2>,gvn,sccp,instcombine<no-verify-fixpoint>,simplifycfg,dse,adce";

/// The maximum number of fields in a struct `phi` that `scalarize_struct_phis` splits.
const MAX_SCALARIZE_FIELDS: u32 = 4;

/// The maximum number of passes of `scalarize_struct_phis`, so nested structs also split.
const MAX_SCALARIZE_PASSES: usize = 4;

/// Splits `phi` nodes of small struct types into one scalar `phi` per field.
///
/// LLVM's inliner emits aggregate `phi` nodes (such as `phi { i1, i64 }`) when it merges
/// multiple `ret` instructions of an `Option` or small struct. None of the passes in
/// `default<O2>` split aggregate `phi` nodes, which blocks jump threading, range analysis,
/// and loop unrolling. Splitting them into scalar `phi` nodes plus an `insertvalue` chain
/// lets the cleanup pipeline simplify every `extractvalue` directly to its field `phi`.
fn scalarize_struct_phis<'ctx>(module: &Module<'ctx>) -> Vec<FunctionValue<'ctx>> {
    let context = module.get_context();
    let builder = context.create_builder();
    let mut changed_functions = Vec::new();
    for function in module.get_functions() {
        let mut function_changed = false;
        for _ in 0..MAX_SCALARIZE_PASSES {
            let mut changed = false;
            for block in function.get_basic_blocks() {
                changed |= scalarize_block_struct_phis(&builder, block);
            }
            if !changed {
                break;
            }
            function_changed = true;
        }
        if function_changed {
            changed_functions.push(function);
        }
    }
    changed_functions
}

/// Splits eligible struct `phi` nodes in `block`, returning whether any `phi` changed.
fn scalarize_block_struct_phis<'ctx>(builder: &Builder<'ctx>, block: BasicBlock<'ctx>) -> bool {
    let mut targets: Vec<(PhiValue<'ctx>, StructType<'ctx>)> = Vec::new();
    let mut first_non_phi = None;
    let mut cursor = block.get_first_instruction();
    while let Some(instr) = cursor {
        if instr.get_opcode() != InstructionOpcode::Phi {
            first_non_phi = Some(instr);
            break;
        }
        if let AnyTypeEnum::StructType(struct_ty) = instr.get_type() {
            let fields = struct_ty.count_fields();
            if !struct_ty.is_opaque()
                && (1..=MAX_SCALARIZE_FIELDS).contains(&fields)
                && instr.get_first_use().is_some()
                && let Ok(phi) = PhiValue::try_from(instr)
                && phi.count_incoming() > 0
                && phi.get_incomings().all(|(_, pred)| {
                    pred.get_terminator().is_some_and(|term| {
                        matches!(
                            term.get_opcode(),
                            InstructionOpcode::UncondBr
                                | InstructionOpcode::CondBr
                                | InstructionOpcode::Switch
                        )
                    })
                })
            {
                targets.push((phi, struct_ty));
            }
        }
        cursor = instr.get_next_instruction();
    }
    let Some(first_non_phi) = first_non_phi else {
        return false;
    };
    if targets.is_empty() {
        return false;
    }
    // Insert every scalar `phi` and rebuilt struct before inserting incoming `extractvalue`s.
    // Otherwise a self-loop whose `first_non_phi` is its terminator reads a struct before it
    // is built.
    let mut pending = Vec::with_capacity(targets.len());
    for (phi, struct_ty) in targets {
        let field_tys = struct_ty.get_field_types();
        let incomings: Vec<_> = phi.get_incomings().collect();
        let phi_anchor = block
            .get_first_instruction()
            .expect("a block with a target phi should have a first instruction");
        builder.position_before(&phi_anchor);
        let field_phis: Vec<PhiValue<'ctx>> = field_tys
            .iter()
            .map(|&ty| {
                builder
                    .build_phi(ty, "")
                    .expect("building a scalar phi for a struct field should succeed")
            })
            .collect();
        // Rebuild the struct after all `phi` nodes; cleanup folds away `extractvalue` uses.
        builder.position_before(&first_non_phi);
        let mut rebuilt = struct_ty.get_poison();
        for (i, &field_phi) in field_phis.iter().enumerate() {
            let idx = u32::try_from(i).expect("MAX_SCALARIZE_FIELDS should fit in u32");
            let field_val = field_phi.as_basic_value();
            rebuilt = builder
                .build_insert_value(rebuilt, field_val, idx, "")
                .expect("inserting a field phi into the rebuilt struct should succeed")
                .into_struct_value();
        }
        let rebuilt_instr = rebuilt
            .as_instruction()
            .expect("rebuilding a struct from field phis should produce an instruction");
        pending.push((phi, field_tys.len(), incomings, field_phis, rebuilt_instr));
    }
    for (_, field_count, incomings, field_phis, _) in &pending {
        let mut extracted = FxHashMap::default();
        for &(value, pred) in incomings {
            let fields = extracted
                .entry((pred, value.as_value_ref()))
                .or_insert_with(|| {
                    let sv = value.into_struct_value();
                    let term = pred
                        .get_terminator()
                        .expect("a checked incoming block should have a terminator");
                    builder.position_before(&term);
                    (0..*field_count)
                        .map(|i| {
                            let idx =
                                u32::try_from(i).expect("MAX_SCALARIZE_FIELDS should fit in u32");
                            builder.build_extract_value(sv, idx, "").expect(
                                "extracting a struct field from a phi incoming should succeed",
                            )
                        })
                        .collect::<Vec<_>>()
                });
            for (field_phi, &field_val) in field_phis.iter().zip(fields.iter()) {
                field_phi.add_incoming(&[(&field_val, pred)]);
            }
        }
    }
    for (phi, _, _, _, rebuilt_instr) in pending {
        let old_instr = phi.as_instruction();
        old_instr.replace_all_uses_with(&rebuilt_instr);
        old_instr.erase_from_basic_block();
    }
    true
}

/// Verifies `module` in a debug build, then runs the pipeline. At `-O0`, it first makes each
/// function that is too large for `mem2reg` `optnone` (see `MEM2REG_LIMIT`). If an `alwaysinline`
/// definition stays at `-O0`, it runs `always-inline` alone. It then runs the size check again, so
/// an inlined function over `MEM2REG_LIMIT` skips `mem2reg`. Then it runs the rest of the pipeline.
/// At `-O2` and `-O3`, it splits aggregate `phi` nodes left by inlining and runs a cleanup pass
/// when any changed. With `sanitize`, it marks each function with a body `sanitize_address` and
/// runs `asan` at the end. A release build does not verify, because the verifier takes about 180 ms
/// of a 143k-line build. The tests that run `sisu` run a debug build, so it verifies each module
/// that they build. No verifier runs after the pipeline: a pass that broke the IR reaches
/// instruction selection, which would be an LLVM bug.
pub(crate) fn optimize(
    module: &Module<'_>,
    machine: &TargetMachine,
    level: OptLevel,
    sanitize: Option<Sanitizer>,
) -> Result<(), String> {
    if level == OptLevel::O0 {
        skip_mem2reg_of_large_functions(module);
    }
    if sanitize.is_some() {
        mark_sanitize_address(module);
    }
    if cfg!(debug_assertions) {
        module.verify().map_err(|e| e.to_string())?;
    }
    if level == OptLevel::O0 && has_alwaysinline(module) {
        module
            .run_passes("always-inline", machine, PassBuilderOptions::create())
            .map_err(|e| e.to_string())?;
        skip_mem2reg_of_large_functions(module);
        let rest = if sanitize.is_some() {
            "function(mem2reg),asan"
        } else {
            "mem2reg"
        };
        return module
            .run_passes(rest, machine, PassBuilderOptions::create())
            .map_err(|e| e.to_string());
    }
    let passes = if level == OptLevel::O0 && sanitize.is_some() {
        "always-inline,function(mem2reg),asan"
    } else {
        pipeline(level)
    };
    module
        .run_passes(passes, machine, PassBuilderOptions::create())
        .map_err(|e| e.to_string())?;
    if level != OptLevel::O0 {
        let changed = scalarize_struct_phis(module);
        if !changed.is_empty() {
            if cfg!(debug_assertions) {
                module.verify().map_err(|e| e.to_string())?;
            }
            for function in changed {
                function
                    .run_passes(
                        SCALARIZE_CLEANUP_PASSES,
                        machine,
                        PassBuilderOptions::create(),
                    )
                    .map_err(|e| e.to_string())?;
            }
            module
                .run_passes("globaldce", machine, PassBuilderOptions::create())
                .map_err(|e| e.to_string())?;
        }
    }
    if level != OptLevel::O0 && sanitize.is_some() {
        module
            .run_passes("asan", machine, PassBuilderOptions::create())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Whether `module` defines any function with LLVM's `alwaysinline` attribute.
fn has_alwaysinline(module: &Module<'_>) -> bool {
    let alwaysinline = Attribute::get_named_enum_kind_id("alwaysinline");
    module.get_functions().any(|function| {
        function.count_basic_blocks() > 0
            && function
                .get_enum_attribute(AttributeLoc::Function, alwaysinline)
                .is_some()
    })
}

/// At `-O0`, a function is `optnone` when the allocas of its entry block times its blocks are
/// more than this limit. `mem2reg` takes time that grows with that product. On a `main` with 8000
/// mutable locals, it took 2.8 s, and at the limit it takes about 30 ms. A function over the limit
/// keeps its allocas, loads and stores. That code is slower, but `-O0` is for a fast build.
const MEM2REG_LIMIT: usize = 5_000_000;

/// Marks each function of `module` over `MEM2REG_LIMIT` `optnone`, so that `mem2reg` skips it.
/// LLVM requires `noinline` with `optnone`, and forbids `alwaysinline` with `noinline`.
fn skip_mem2reg_of_large_functions(module: &Module<'_>) {
    let context = module.get_context();
    let alwaysinline = Attribute::get_named_enum_kind_id("alwaysinline");
    let [optnone, noinline] = ["optnone", "noinline"]
        .map(|name| context.create_enum_attribute(Attribute::get_named_enum_kind_id(name), 0));
    for function in module.get_functions() {
        let Some(entry) = function.get_first_basic_block() else {
            continue;
        };
        let allocas =
            std::iter::successors(entry.get_first_instruction(), |i| i.get_next_instruction())
                .filter(|i| i.get_opcode() == InstructionOpcode::Alloca)
                .count();
        if allocas * function.count_basic_blocks() as usize > MEM2REG_LIMIT {
            function.remove_enum_attribute(AttributeLoc::Function, alwaysinline);
            function.add_attribute(AttributeLoc::Function, optnone);
            function.add_attribute(AttributeLoc::Function, noinline);
        }
    }
}

/// Marks each function of `module` that has a body `sanitize_address`, so that the `asan` pass
/// instruments it. A declaration has no body, and the runtime is not instrumented.
fn mark_sanitize_address(module: &Module<'_>) {
    let attribute = module
        .get_context()
        .create_enum_attribute(Attribute::get_named_enum_kind_id("sanitize_address"), 0);
    for function in module.get_functions() {
        if function.count_basic_blocks() > 0 {
            function.add_attribute(AttributeLoc::Function, attribute);
        }
    }
}

/// Whether `op` reads or moves `target`, including inside index projections.
fn operand_mentions_local(op: &Operand, target: LocalId) -> bool {
    match op {
        Operand::Const(_) => false,
        Operand::Move(local) | Operand::Use(local) | Operand::Guarded(local) => *local == target,
        Operand::Read(place) => {
            place.local == target
                || place.projections.iter().any(|proj| match proj {
                    Projection::Index { index, .. } => operand_mentions_local(index, target),
                    Projection::StructField { .. }
                    | Projection::Payload { .. }
                    | Projection::Some
                    | Projection::Box => false,
                })
        }
    }
}

/// Whether `ty` is a flat scalar whose `==` is exact bitwise equality (no `NaN` or `-0.0`
/// special cases).
pub(super) fn is_bitwise_eq_scalar(ty: Type) -> bool {
    ty.is_int() || matches!(ty.kind(), TypeKind::Bool | TypeKind::Char)
}

/// Compiles `module`, which `optimize` ran, to object code for `machine`, in memory.
pub(crate) fn object_code(
    module: &Module<'_>,
    machine: &TargetMachine,
) -> Result<MemoryBuffer<'static>, String> {
    machine
        .write_to_memory_buffer(module, FileType::Object)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod asan_tests;
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests;

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod test_mode_tests {
    use std::fs;
    use std::process::Command;

    use inkwell::context::Context;

    use super::{Analyses, OptLevel, compile_unit, object_code, optimize, target_machine, units};
    use crate::link::{self, Linking, test_runtime};
    use crate::tir::CompileMode;
    use crate::{
        Allocator, Sanitizer, check, fresh_names, front_end, lexer, mir, mono, parser, run,
    };

    fn parse_report(bytes: &[u8]) -> (u64, Vec<u8>, Vec<u8>) {
        assert!(bytes.len() >= 28, "report too short: {} bytes", bytes.len());
        assert_eq!(&bytes[..4], b"SSRT", "bad report magic");
        let assert_count = u64::from_le_bytes(bytes[4..12].try_into().expect("assert_count"));
        let panic_len = usize::try_from(u64::from_le_bytes(
            bytes[12..20].try_into().expect("panic_len"),
        ))
        .expect("panic_len fits in usize");
        let cov_len = usize::try_from(u64::from_le_bytes(
            bytes[20..28].try_into().expect("cov_len"),
        ))
        .expect("cov_len fits in usize");
        assert_eq!(bytes.len(), 28 + panic_len + cov_len, "bad report length");
        let panic_bytes = bytes[28..28 + panic_len].to_vec();
        let cov_bytes = bytes[28 + panic_len..].to_vec();
        (assert_count, panic_bytes, cov_bytes)
    }

    fn run_test_case(
        exe: &std::path::Path,
        dir: &std::path::Path,
        index: usize,
        asan_options: Option<&str>,
    ) -> (std::process::Output, (u64, Vec<u8>, Vec<u8>)) {
        let report_path = dir.join(format!("report-{index}.bin"));
        let mut cmd = Command::new(exe);
        cmd.args([
            "--sisu-test-index",
            &index.to_string(),
            "--sisu-report-file",
        ])
        .arg(&report_path)
        .env_remove("LSAN_OPTIONS");
        if let Some(options) = asan_options {
            cmd.env("ASAN_OPTIONS", options);
        }
        let out = cmd.output().expect("test binary should run");
        let bytes = fs::read(&report_path).expect("report file should exist");
        (out, parse_report(&bytes))
    }

    fn build_split_test_binary(
        src: &str,
        dir: &std::path::Path,
        sanitize: Option<Sanitizer>,
    ) -> std::path::PathBuf {
        let lexed = lexer::lex(src).expect("test source should lex");
        let parsed = parser::parse(lexed, false);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let prelude = front_end::prelude_program(front_end::PRELUDE_SOURCE);
        let (checked, check_diags) = check::check_with_mode(
            &parsed.program,
            &prelude,
            src,
            &[],
            CompileMode::Verify,
            false,
        );
        assert!(check_diags.is_empty(), "{check_diags:?}");
        let checked = checked.expect("test-only program should check in Verify mode");
        let mono = mono::instantiate_with_mode(checked, CompileMode::Verify)
            .expect("test-only program should monomorphize in Verify mode");
        let mir = mir::build_for_mode(&mono, CompileMode::Verify);
        let analyses = Analyses::new(&mono, &mir, src);
        let split_units = units::split(&mir, &mono, Some(2), OptLevel::O0);
        assert_eq!(split_units.len(), 2, "two tests should split into 2 units");
        assert!(
            split_units[0].exported.iter().any(|&e| e),
            "unit 1 test function should be exported for unit 0"
        );
        let allocator = if sanitize.is_some() {
            Allocator::System
        } else {
            Allocator::Mimalloc
        };
        let machine = target_machine(OptLevel::O0).expect("host target machine");
        let mut objects = Vec::new();
        for unit in &split_units {
            let context = Context::create();
            let module = compile_unit(
                &context,
                &mono,
                &mir,
                &analyses,
                unit,
                "tests.sisu",
                src,
                &machine,
                OptLevel::O0,
                true,
                CompileMode::Verify,
                2,
            );
            module.verify().unwrap_or_else(|e| {
                panic!(
                    "unit {} IR invalid: {e}\n{}",
                    unit.index,
                    module.print_to_string()
                )
            });
            let cov = module
                .get_global("__sisu_cov")
                .expect("Verify mode with cov_len > 0 should declare __sisu_cov in every unit");
            assert_eq!(
                cov.get_initializer().is_some(),
                unit.index == 0,
                "only unit 0 should define __sisu_cov"
            );
            optimize(&module, &machine, OptLevel::O0, sanitize).expect("optimize should pass");
            let obj = object_code(&module, &machine).expect("object emission should pass");
            let obj_path = dir.join(format!("unit-{}.o", unit.index));
            fs::write(&obj_path, obj.as_slice()).expect("write object");
            objects.push(obj_path);
        }
        let exe = dir.join("tests");
        link::link(
            &objects,
            &Linking {
                runtime: &test_runtime(allocator),
                output: &exe,
                linker: None,
                sanitize,
            },
        )
        .expect("split test binary should link");
        exe
    }

    /// GIVEN a test-only source file with a passing asserting test, a `panic` test, and a
    /// divide-by-zero test
    /// WHEN compiled and linked across two codegen units with `--rc-checks` and `ASan` on Linux
    /// THEN test 0 exits 0 with `assert_count == 1` and no leaked array allocation
    /// AND test 1 exits 101 with report payload `"boom"` and no `"panic at"` prefix
    /// AND test 2 exits 101 with report payload `"division by zero"` and no location prefix
    #[test]
    fn test_mode_build_should_run_without_main_across_split_units_with_rc_checks_and_asan() {
        let src = "\
@test
fn first_passes() {
    let s = [1, 2, 3]
    assert(s.len() == 3)
}

@test
fn second_panics() {
    panic(\"boom\")
}

@test
fn third_divides_by_zero() {
    let z = 0
    print(1 / z)
}
";
        let sanitize = cfg!(target_os = "linux").then_some(Sanitizer::Address);
        let dir = run::private_dir(&std::env::temp_dir(), fresh_names("-test-mode"))
            .expect("private temp dir");
        let exe = build_split_test_binary(src, &dir, sanitize);

        let (out0, (asserts0, panic0, cov0)) = run_test_case(
            &exe,
            &dir,
            0,
            sanitize.map(|_| "fast_unwind_on_malloc=0:detect_stack_use_after_return=1"),
        );
        assert_eq!(
            out0.status.code(),
            Some(0),
            "test 0 failed: {}",
            String::from_utf8_lossy(&out0.stderr)
        );
        assert_eq!(asserts0, 1);
        assert!(panic0.is_empty(), "unexpected panic: {panic0:?}");
        assert_eq!(cov0.len(), 2);

        let (out1, (asserts1, panic1, cov1)) = run_test_case(
            &exe,
            &dir,
            1,
            sanitize
                .map(|_| "fast_unwind_on_malloc=0:detect_stack_use_after_return=1:detect_leaks=0"),
        );
        assert_eq!(
            out1.status.code(),
            Some(101),
            "test 1 status mismatch: {}",
            String::from_utf8_lossy(&out1.stderr)
        );
        let panic_text = String::from_utf8_lossy(&panic1);
        assert_eq!(asserts1, 0);
        assert_eq!(panic_text, "boom");
        assert!(!panic_text.contains("panic at"), "{panic_text:?}");
        assert_eq!(cov1.len(), 2);

        let (out2, (asserts2, panic2, cov2)) = run_test_case(
            &exe,
            &dir,
            2,
            sanitize
                .map(|_| "fast_unwind_on_malloc=0:detect_stack_use_after_return=1:detect_leaks=0"),
        );
        assert_eq!(
            out2.status.code(),
            Some(101),
            "test 2 status mismatch: {}",
            String::from_utf8_lossy(&out2.stderr)
        );
        assert_eq!(asserts2, 0);
        assert_eq!(String::from_utf8_lossy(&panic2), "division by zero");
        assert_eq!(cov2.len(), 2);

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn compile_unit_should_ignore_cov_len_in_test_mode() {
        let src = "@test\nfn ok() { assert(true) }\n";
        let lexed = lexer::lex(src).expect("test source should lex");
        let parsed = parser::parse(lexed, false);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let prelude = front_end::prelude_program(front_end::PRELUDE_SOURCE);
        let (checked, check_diags) = check::check_with_mode(
            &parsed.program,
            &prelude,
            src,
            &[],
            CompileMode::Test,
            false,
        );
        assert!(check_diags.is_empty(), "{check_diags:?}");
        let checked = checked.expect("test-only program should check in Test mode");
        let mono = mono::instantiate_with_mode(checked, CompileMode::Test)
            .expect("test-only program should monomorphize in Test mode");
        let mir = mir::build_for_mode(&mono, CompileMode::Test);
        let analyses = Analyses::new(&mono, &mir, src);
        let unit = units::Unit::whole(mir.functions.len());
        let machine = target_machine(OptLevel::O0).expect("host target machine");
        let context = Context::create();
        let module = compile_unit(
            &context,
            &mono,
            &mir,
            &analyses,
            &unit,
            "tests.sisu",
            src,
            &machine,
            OptLevel::O0,
            false,
            CompileMode::Test,
            4,
        );
        assert!(module.verify().is_ok(), "{}", module.print_to_string());
        assert!(module.get_global("__sisu_cov").is_none());
    }
}
