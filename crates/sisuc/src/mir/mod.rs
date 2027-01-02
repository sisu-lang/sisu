//! mir: the mid-level IR between `tir` and LLVM IR (ADR 0025). A function is a list of typed
//! locals and a list of basic blocks; each block is a list of statements and one terminator.
//! mir is not SSA: a local is a mutable slot, and a value that `tir` gives an `if` or a block
//! is assigned to a destination local on each path to the join.
//!
//! Lowering (`lower.rs`) evaluates operands in source order and writes the count work that the
//! source implies as statements. It emits a `copy` for each string literal and a `release` for
//! each temporary that a borrowing statement read. It emits a scope release (`release?`) for each
//! move-only non-token local on every edge leaving its scope. It also emits `check`, `make_unique`
//! and `take` for each write through a place. A `match` arm on an owned enum commits with a
//! `take_apart` (ADR 0030). Two forms are left for a later pass to decide: `Use`, a consuming read
//! of a whole counted local, and a borrow site, a place whose root a statement reads in place.
//!
//! Inference (`params.rs`) then decides which counted parameters are borrowed: those their
//! function never consumes, across the whole program's calls (ADR 0029). Each function is lowered
//! under assumed flags, and lowered again only where a flag that decided the form of a `match` or
//! an `if let` came out owned. The rewrite then gives each function and each call its flags: a
//! call reads a borrowed argument in place, and the caller releases a temporary it passed there
//! after the call. A borrowed parameter has no scope release.
//!
//! A call through the table of an `any` value (`DynCall`) has a fixed convention: its receiver is
//! borrowed, read in place, unless `muts[0]` is true, when it is consumed and `Out { index: 0 }`
//! restores it; every other argument is owned. The entry of the table adapts to the concrete
//! method's own flags (ADR 0029). It may run any written method, so it is a clobber
//! (`may_call_written`). A conversion to `any` (`ToAny`) consumes its operand.
//!
//! A `mut` parameter (ADR 0043, ADR 0063) crosses as one in-out pointer in its own position to
//! the caller's slot. The function changes that slot in place. `Out` and `SetOut` stay in the
//! mir as ownership markers: `SetOut` emits no store when the parameter sits in its own slot,
//! and `Out` emits no load when the call mutated the destination slot directly. A plain
//! non-aliased local `mut` argument passes directly without a temporary copy; other places move
//! or copy through a temporary and store back. A `mut` parameter is owned, never borrowed.
//! A `DynCall` flags its `mut` arguments (`modes`), as the callee is not known: its table entry
//! takes each `mut` parameter after `self` as an in-out pointer in its own position and forwards
//! it to the method.
//!
//! The reuse pass (`reuse.rs`) gives each boxed field of a struct or enum construction a token
//! of the same type that every path holds.
//!
//! The ownership pass (`ownership.rs`) decides them by liveness (`liveness.rs`): a `Use` moves
//! the local when nothing reads it later and copies it otherwise, and a borrow site reads its
//! root in place unless that is the root's last use, when the root moves into a temporary that
//! is released after the statement. A `match` binding read in its arm's test or guard is
//! borrowed, as is a binding of a `match` or an `if let` on a borrowed place through its arm, so
//! it is copied or read in place whatever liveness says.
//!
//! The hoist (`hoist.rs`) then moves the `make_unique` of an array that a loop writes, and never
//! shares or replaces, to the loop's pre-header (ADR 0021).
//!
//! Precise drops (`drops.rs`) insert `release` for copyable counted locals and `free` for reuse
//! tokens at exact liveness points. It drops dead owned parameters at entry, unused definitions
//! and last non-consuming reads after their statements, and dead values on branch edges. It skips
//! open-borrow regions. It also skips edges into always-aborting subgraphs dominated by the
//! local's scope when no aborting block redefines the local.
//!
//! Elaboration (`elaborate.rs`) decides each remaining scope release (move-only locals and
//! explicit guarded temporaries) from the states that reach it. It removes any release where the
//! local is empty on every path. It turns one that is owned on every path into a plain `release`,
//! and keeps every other one as `release?`.
//!
//! Pair removal (`pairs.rs`) then turns a copy that is only read within its block, and released
//! there, into a borrow, and its release into `end`s: the retain and the release are gone. It
//! keeps a copy whose root may change while the copy is open, one that a call or a counted write
//! may free when it came through a field or an element, and one that is written when it is an
//! array or a string, which copy-on-write must still copy.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::conformance::Written;
use crate::source::Span;
use crate::tir::TypeKind;
use crate::tir::{
    self, BinaryOp, CompareOp, Endian, EnumId, FileOp, Format, FuncId, MathOp, Stream, StructId,
};
pub(crate) use crate::tir::{LocalId, Type, UnaryOp};

mod adapt;
mod certify;
mod drops;
mod effects;
mod elaborate;
mod hoist;
mod liveness;
mod lower;
pub(crate) mod nonneg;
mod ownership;
mod pairs;
mod params;
mod print;
mod reuse;
mod shifts;

#[cfg(test)]
pub(crate) use adapt::{BORROW_ADAPTER_COPIES, VALUE_THUNK_COPIES};
pub(crate) use elaborate::flagged;
#[cfg(test)]
pub(crate) use lower::{PRELUDE_OPERANDS, lower};
#[cfg(test)]
pub(crate) use params::TAIL_ARGUMENTS;
pub(crate) use params::cleanup;
pub(crate) use print::print;

/// The mir of `program` as lowering leaves it under the assumed flags, before any pass: enough
/// to see which `Equal` may call a written method, and much cheaper than `build`.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn lowered(program: &tir::Program) -> Program {
    let main = program.entry.or_else(|| {
        program
            .functions
            .iter()
            .position(|f| f.name == "main")
            .map(FuncId)
    });
    lower(program, &params::assumed(program, main))
}

/// A program's functions, in `tir`'s order, followed by generated thunks and borrowing adapters.
#[derive(Debug)]
pub(crate) struct Program {
    pub(crate) functions: Vec<Function>,
    /// The id of the entry function, `main`. `None` in a test lowering that does not look for it.
    pub(crate) main: Option<usize>,
    /// Borrowing adapters keyed by written `Display.to_string` method.
    pub(crate) display_adapters: FxHashMap<FuncId, FuncId>,
    /// Borrowing adapters keyed by written `Eq.eq` method.
    pub(crate) eq_adapters: FxHashMap<FuncId, FuncId>,
}

impl Program {
    /// Returns the borrowing adapter for a written `Display.to_string` method, or `method` itself.
    pub(crate) fn display_adapter(&self, method: FuncId) -> FuncId {
        self.display_adapters
            .get(&method)
            .copied()
            .unwrap_or(method)
    }

    /// Returns the borrowing adapter for a written `Eq.eq` method, or `method` itself.
    pub(crate) fn eq_adapter(&self, method: FuncId) -> FuncId {
        self.eq_adapters.get(&method).copied().unwrap_or(method)
    }

    /// Returns every generated borrowing adapter ID so split builds pin them for helpers.
    pub(crate) fn adapters(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.display_adapters
            .values()
            .chain(self.eq_adapters.values())
            .copied()
    }
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag tracks an independent ABI or lowering property"
)]
pub(crate) struct Function {
    pub(crate) name: String,
    /// `locals[..params]` are the parameters.
    pub(crate) params: usize,
    /// Per parameter, whether it is borrowed: the caller keeps its reference, and the function
    /// reads the value in place and never consumes it. An uncounted parameter is never borrowed.
    pub(crate) borrowed: Vec<bool>,
    /// Per parameter, whether it is `mut`: the parameter crosses as one in-out pointer in its own
    /// position. The function changes the caller's slot in place, and `SetOut` marks ownership at
    /// each return. A `mut` parameter is never borrowed.
    pub(crate) muts: Vec<bool>,
    /// Per parameter, whether it is a `move` parameter (or `move self` at slot 0): the callee
    /// owns it and never borrows it.
    pub(crate) move_params: Vec<bool>,
    pub(crate) ret: Type,
    /// Whether the function is a `@test` entry point.
    pub(crate) is_test: bool,
    /// Whether the prelude writes the function. Codegen gives it two hidden last parameters, the
    /// location of its caller, which its panics report. They are no locals, so no pass sees them.
    pub(crate) prelude: bool,
    /// Whether a call of the function writes and frees nothing its caller can reach: no statement
    /// of its body is a clobber (see `Statement::clobbers`), a call of a quiet function aside.
    /// Only a prelude function is quiet; `params::quiet` decides it.
    pub(crate) quiet: bool,
    /// Whether this function is a compiler-generated wrapper whose ABI must not be changed.
    pub(crate) fixed: bool,
    /// Whether parameter 0 in LLVM IR is an untyped opaque `env` pointer (`CallSig::raw_receiver`).
    pub(crate) raw_receiver: bool,
    /// Captured outer values stored in a closure's environment; empty for non-closure functions.
    pub(crate) env: Vec<tir::EnvSlot>,
    /// How an attribute asks codegen to inline the function.
    pub(crate) inlining: tir::Inlining,
    /// The parameters, then `tir`'s locals with `tir`'s ids, then the temporaries.
    pub(crate) locals: Vec<Local>,
    /// `blocks[0]` is the entry.
    pub(crate) blocks: Vec<Block>,
    /// In pre-order: an outer loop before the loops inside it.
    pub(crate) loops: Vec<Loop>,
    /// Each `match` binding, and the scrutinee local it borrows from; and each member of a pair
    /// that pair removal made a borrow, and the local its copy read.
    pub(crate) owners: FxHashMap<LocalId, LocalId>,
}

impl Function {
    /// The functions this one calls directly, in the order of its call sites, with a repeat for
    /// each call. A call through a table (`DynCall`) or a function value (`CallValue`) names no
    /// function. This is the one place that lists the functions that a function calls.
    pub(crate) fn callees(&self) -> Vec<usize> {
        let mut called = Vec::new();
        for block in &self.blocks {
            for stmt in &block.stmts {
                if let Statement::Assign {
                    value: Rvalue::Call { func, .. },
                    ..
                } = stmt
                {
                    called.push(func.0);
                }
            }
        }
        called
    }

    /// The functions this one calls directly or references via `FuncRef` or `Closure`, in order.
    pub(crate) fn references(&self) -> Vec<usize> {
        let mut referenced = Vec::new();
        for block in &self.blocks {
            for stmt in &block.stmts {
                if let Statement::Assign {
                    value:
                        Rvalue::Call { func, .. }
                        | Rvalue::FuncRef { func, .. }
                        | Rvalue::Closure { func, .. },
                    ..
                } = stmt
                {
                    referenced.push(func.0);
                }
            }
        }
        referenced
    }

    /// Per-local mask of borrowed closure environment slots, or `None` when `env` is empty.
    pub(crate) fn env_mask(&self) -> Option<Vec<bool>> {
        (!self.env.is_empty()).then(|| {
            let mut mask = vec![false; self.locals.len()];
            for slot in &self.env {
                mask[slot.local.0] = true;
            }
            mask
        })
    }
}

#[derive(Debug)]
pub(crate) struct Local {
    /// `None` for a temporary, and for a local the checker made up.
    pub(crate) name: Option<String>,
    pub(crate) ty: Type,
    /// Whether the local holds a reference that codegen counts: `ty.is_counted`.
    pub(crate) counted: bool,
    /// Whether the local's type is transitively move-only (`NoCopy`).
    pub(crate) move_only: bool,
    /// The block that was current when lowering created the local, which dominates every
    /// block that mentions it. A source local that lowering never reaches keeps the entry block.
    pub(crate) scope: BlockId,
    /// Whether the local is a reuse token: a pointer to a box of the enum `ty` that `take_apart`
    /// emptied, owned until a `free`, `null` when the box was shared.
    pub(crate) token: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BlockId(pub(crate) usize);

#[derive(Debug)]
pub(crate) struct Block {
    pub(crate) stmts: Vec<Statement>,
    pub(crate) term: Terminator,
}

/// A loop: the block that enters it, its head, and every block inside it, the head included.
#[derive(Debug)]
pub(crate) struct Loop {
    pub(crate) pre_header: BlockId,
    pub(crate) header: BlockId,
    pub(crate) blocks: Vec<BlockId>,
}

/// A local and a path into it: a class field, a payload field under a known variant, an
/// element. `borrow` marks a borrow site: a statement reads the counted root in place, and the
/// ownership pass decides whether the root stays put or is moved into a temporary first.
/// `guard` marks a borrow site whose root is a borrowed binding: a `match` binding inside its
/// arm's test or guard, or a binding of a `match` or an `if let` on a borrowed place inside its
/// arm. It always reads in place, as a borrow site rooted at a borrowed parameter does without
/// the mark.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub(crate) local: LocalId,
    pub(crate) projections: Vec<Projection>,
    pub(crate) borrow: bool,
    pub(crate) guard: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Projection {
    Payload {
        variant: usize,
        field: usize,
    },
    /// An element; reading it checks the index against the length, and panics at `span`.
    Index {
        index: Operand,
        span: Span,
    },
    /// The payload of an optional that holds one; anywhere in a path, after a `TestPresent`
    /// that proved the optional holds one, or as the last projection of `IfPresent`'s binding.
    Some,
    /// A field of a struct, which the struct holds inline, or a box of it when the field closes a
    /// cycle (`tir::Payload::boxed`).
    StructField {
        index: usize,
    },
    /// The value in the box of a boxed struct field of a type that is not optional: it comes
    /// right after that `StructField`. A boxed optional field has none: its slot is the box.
    Box,
}

impl Projection {
    /// The type that the projection reaches from a value of type `ty` of `program`.
    pub(crate) fn projected(&self, program: &tir::Program, ty: Type) -> Type {
        match (self, ty.kind()) {
            (Projection::Payload { variant, field }, TypeKind::Enum(id, _)) => {
                program.enums[id.0].variants[*variant].fields[*field].ty
            }
            (Projection::Index { .. }, TypeKind::Array(element)) => element,
            (Projection::Some, TypeKind::Optional(payload)) => payload,
            (Projection::StructField { index }, TypeKind::Struct(id, _)) => {
                program.structs[id.0].fields[*index].ty
            }
            (Projection::Box, _) => ty,
            _ => unreachable!("lowering should project only a value of the projection's kind"),
        }
    }

    /// Whether nothing a call or a write does can replace or free what the projection reaches while
    /// its root lives. A field that is not `mut` cannot be replaced nor written through (E0001). A
    /// payload or a present optional's value is fixed with its container. A struct field is stable
    /// because a write through a struct path is a write of its root local. So condition 3 of
    /// `pairs` stops the pair, and the certifier's kills end the borrow. A struct's box is
    /// stable for the same reason.
    pub(crate) const fn stable(&self) -> bool {
        match self {
            Projection::Payload { .. }
            | Projection::Some
            | Projection::StructField { .. }
            | Projection::Box => true,
            Projection::Index { .. } => false,
        }
    }
}

/// A constant operand, with the type an integer or a `None` needs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Const {
    Int(i64, Type),
    Float(f64, Type),
    Bool(bool),
    Char(char),
    /// `counted` when `ty` is counted, so a store of the `None` into a place holding a reference
    /// needs a take before it, as a counted value does.
    None {
        ty: Type,
        counted: bool,
    },
    /// A string pattern's literal, which a test compares with in place.
    Str(Arc<str>),
    /// The one `unit` value, `()`.
    Unit,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Operand {
    Const(Const),
    /// A read that takes no reference: an uncounted value, or a counted root read in place.
    Read(Place),
    /// A consuming read of an owned local, which is empty after it.
    Move(LocalId),
    /// A consuming read of a whole counted local, which the ownership pass turns into a move
    /// or a copy.
    Use(LocalId),
    /// A `Use` of a borrowed binding (see `Place::guard`): the ownership pass makes it a copy,
    /// whatever liveness says, as it makes a `Use` of a borrowed parameter without the mark.
    Guarded(LocalId),
}

/// The right side of an assignment. The count work inside one is the emitter's: the rows of
/// the spec's table say which operands each consumes and which it borrows.
#[derive(Debug)]
pub(crate) enum Rvalue {
    Use(Operand),
    /// Adds a reference to the block the place holds.
    Copy(Place),
    /// An owned value backed by a read-only string literal global, with no count write.
    CopyStr(Arc<str>),
    /// An independent RC=1 `[u8]` array initialized by copying a private read-only global.
    ByteStr(Arc<[u8]>),
    /// A named function value `{ @sisu.<thunk>, null }`. `adapt::build` rewrites `func` to its
    /// thunk and uses `span` for per-site prelude thunks.
    FuncRef {
        func: FuncId,
        span: Span,
    },
    /// A lifted closure value `{ @sisu.<func>, env }`. Each capture is owned by the new
    /// environment block; capture-free closures store `env = null`.
    Closure {
        func: FuncId,
        captures: Vec<Operand>,
    },
    /// An indirect call through a function value `{ code, env }`. `callee` is a held read at
    /// position 0; `modes` has one entry per argument in `args`.
    CallValue {
        callee: Operand,
        args: Vec<Operand>,
        modes: Vec<tir::DynArgMode>,
    },
    /// A read of a place in place, with no count: a `match` binding's, or a copy that pair
    /// removal turned into one.
    Borrow(Place),
    /// The payload of an optional that holds one.
    Unwrap(Operand),
    /// `borrowed` holds one flag per argument, the callee's `Function::borrowed`: a borrowed
    /// argument is read in place, and the caller keeps its reference. `span` is where the call
    /// starts: a prelude callee reports its panics there, and `--emit mir` does not print it.
    /// `quiet` is the callee's `Function::quiet`.
    Call {
        func: FuncId,
        args: Vec<Operand>,
        borrowed: Vec<bool>,
        span: Span,
        quiet: bool,
    },
    /// A struct value, which consumes its fields. `reuse` holds one entry per field: `Some(tok)`
    /// at a boxed `F` or `F?` field builds its box into the token `tok` of `F`.
    Struct {
        id: StructId,
        args: Vec<Operand>,
        reuse: Vec<Option<LocalId>>,
    },
    /// `reuse` holds one entry per field: `Some(tok)` at a boxed `F`, `F?`, or `F??` field builds
    /// its box into the token `tok` of `F`, which the reuse pass gave it.
    Variant {
        id: EnumId,
        variant: usize,
        args: Vec<Operand>,
        reuse: Vec<Option<LocalId>>,
    },
    ArrayLit(Vec<Operand>),
    /// `[value; len]`; a negative or oversized length panics at `span`.
    ArrayFill {
        value: Operand,
        len: Operand,
        span: Span,
    },
    /// `base[start..end]`, or `..=` with `inclusive`: the part of the array or string `base`
    /// that the range covers, as a new value that shares `base`'s block. It takes `base`'s
    /// reference, so a `base` at its last use gives the slice its count and a copy of `base`
    /// gives it one. Pair removal can turn a `base` that is a move, in a slice that is not
    /// `safe`, into a read of a whole local: the slice then holds no count, and the block is the
    /// local's. A missing bound is `None`. A range that fails a check panics at `span`,
    /// the whole range; with `safe` it releases `base` and gives `None`.
    Slice {
        base: Operand,
        start: Option<Operand>,
        end: Option<Operand>,
        inclusive: bool,
        safe: bool,
        span: Span,
    },
    Wrap(Operand),
    /// The object or `any` value of the operand, as the destination's `any` type: it takes the
    /// operand's reference, and the destination holds the data pointer and its table.
    ToAny(Operand),
    /// The array or string of the operand, or one inside `?` at any depth, where it is placed
    /// inside another value: it takes the operand's reference and gives the value itself when
    /// that covers its block, when its bytes are more than a quarter of the block's capacity in
    /// bytes, or when that capacity is below 256 bytes; else a copy in a block of its own (see
    /// ADR 0042). Its type is the operand's.
    Trim(Operand),
    /// A call through the table of the receiver (the first of `args`, an `any` value). It calls
    /// `method` of `interface`, with `iargs` as its type arguments (the receiver's type first). The
    /// receiver is read in place unless `modes[0]` is `Mut`. When it is `Mut`, the call consumes
    /// the receiver and `Out { index: 0 }` restores it. `modes` has one entry for each of `args`:
    /// `MoveOnlyRead` reads a plain move-only argument in place without releasing it in the
    /// entry glue; `Owned` transfers ownership; `Mut` passes an in-out pointer in place.
    DynCall {
        interface: tir::InterfaceId,
        iargs: tir::TypeArgs,
        method: u32,
        args: Vec<Operand>,
        modes: Vec<tir::DynArgMode>,
    },
    Concat {
        lhs: Operand,
        rhs: Operand,
    },
    Interpolate {
        parts: Vec<Operand>,
        formats: Vec<Format>,
        /// Whether the helper for a compound part may call a written `to_string`.
        calls: bool,
    },
    ReadLine,
    /// Calls `sisu_main_failed` with the formatted error lines and whether causes were truncated.
    MainFailed {
        lines: Operand,
        left_out: Operand,
    },
    /// Ownership marker for the final value of argument `index` of the nearest call before it in
    /// the same block. No call stands between them; a `release` or an `end` may (the certifier
    /// checks this). When the call already mutated the destination slot in place, codegen emits
    /// no instructions; otherwise it copies from the call's slot.
    Out {
        index: usize,
    },
    /// Ownership marker for the final value of this function's `mut` parameter `index`, which
    /// `value` consumes. The parameter already mutates the caller's slot in place, so codegen
    /// emits no store.
    SetOut {
        index: usize,
        value: Operand,
    },
    Chars(Operand),
    Bytes(Operand),
    ToBytes {
        value: Operand,
        endian: Endian,
    },
    FromBytes {
        bytes: Operand,
        target: crate::number::NumberType,
        endian: Endian,
    },
    Words(Operand),
    Lines(Operand),
    File {
        op: FileOp,
        args: Vec<Operand>,
    },
    FromChars(Operand),
    Len(Operand),
    /// `s.words().len()`, which counts the words without building them.
    LenWords(Operand),
    /// `s.lines().len()`, which counts the lines without building them.
    LenLines(Operand),
    /// The operand converted to the destination's type. `wrapping` keeps the low bits between
    /// integer types and never fails.
    Convert {
        operand: Operand,
        wrapping: bool,
    },
    Math {
        op: MathOp,
        operands: Vec<Operand>,
    },
    /// An overflow panics at `span`.
    Unary {
        op: UnaryOp,
        operand: Operand,
        span: Span,
    },
    /// An overflow or a division by zero panics at `span`.
    Binary {
        op: BinaryOp,
        lhs: Operand,
        rhs: Operand,
        span: Span,
    },
    /// One step of a comparison chain.
    Compare {
        op: CompareOp,
        lhs: Operand,
        rhs: Operand,
    },
    Equal {
        negated: bool,
        lhs: Operand,
        rhs: Operand,
        /// Whether the helper for the operand's type may call a written `eq`.
        calls: bool,
        /// The operand that is the literal `None`, when one is: the comparison tests whether the
        /// other operand holds a value, and compares no payload. The operand itself may be a
        /// temporary that holds the `None`, so this is the one place that tells.
        none: Option<Side>,
    },
    Print {
        stream: Stream,
        operand: Operand,
        /// Whether the helper for the operand's type may call a written `to_string`.
        calls: bool,
    },
    /// `dbg(operand)`: writes the position `at`, the source `text` of the operand and its value
    /// to standard error. It reads the operand in place and has no result.
    Dbg {
        at: Span,
        text: Arc<str>,
        operand: Operand,
        /// Whether the `dbg` helper for the operand's type may call a written `to_string`. The
        /// helper also shows the fields of a class (`conformance::calls_written` in `dbg` mode).
        calls: bool,
    },
}

impl Rvalue {
    /// Whether the statement may run a written method, which can store through a `mut` field and
    /// free what a borrow reads: a `Call` that is not quiet, a `DynCall`, whose table may hold any
    /// written method, an `Equal` whose helper reaches a written `eq`, and a `Print`, `Dbg` or
    /// `Interpolate` whose helper reaches a written `to_string`.
    /// `Statement::clobbers` asks this.
    #[deny(clippy::wildcard_enum_match_arm)]
    fn may_call_written(&self) -> bool {
        match self {
            Rvalue::Call { quiet, .. } => !*quiet,
            // The table of an `any` value or a function value may hold any written code.
            Rvalue::DynCall { .. } | Rvalue::CallValue { .. } => true,
            Rvalue::Equal { calls, .. }
            | Rvalue::Print { calls, .. }
            | Rvalue::Dbg { calls, .. }
            | Rvalue::Interpolate { calls, .. } => *calls,
            Rvalue::Use(_)
            | Rvalue::Copy(_)
            | Rvalue::CopyStr(_)
            | Rvalue::ByteStr(_)
            | Rvalue::FuncRef { .. }
            | Rvalue::Closure { .. }
            | Rvalue::Borrow(_)
            | Rvalue::Unwrap(_)
            | Rvalue::Struct { .. }
            | Rvalue::Variant { .. }
            | Rvalue::ArrayLit(_)
            | Rvalue::ArrayFill { .. }
            | Rvalue::Slice { .. }
            | Rvalue::Wrap(_)
            | Rvalue::Concat { .. }
            | Rvalue::ReadLine
            | Rvalue::MainFailed { .. }
            | Rvalue::Out { .. }
            | Rvalue::SetOut { .. }
            | Rvalue::Chars(_)
            | Rvalue::Bytes(_)
            | Rvalue::ToBytes { .. }
            | Rvalue::FromBytes { .. }
            | Rvalue::Words(_)
            | Rvalue::Lines(_)
            | Rvalue::File { .. }
            | Rvalue::FromChars(_)
            | Rvalue::Len(_)
            | Rvalue::LenWords(_)
            | Rvalue::LenLines(_)
            | Rvalue::Convert { .. }
            | Rvalue::Math { .. }
            | Rvalue::Unary { .. }
            | Rvalue::Binary { .. }
            | Rvalue::Compare { .. }
            | Rvalue::ToAny(_)
            | Rvalue::Trim(_) => false,
        }
    }
}

/// One of the two operands of a binary `Rvalue`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Lhs,
    Rhs,
}

#[derive(Debug)]
pub(crate) enum Statement {
    /// `dest = value`; `None` for a `unit` result.
    Assign {
        dest: Option<LocalId>,
        value: Rvalue,
    },
    /// Moves the place's reference into `dest`; the place owns nothing until its store.
    /// When `dest` is a reuse token, it releases the old payload or drops the shared count
    /// and stores the empty box or `null` into `dest`.
    Take {
        dest: LocalId,
        place: Place,
    },
    /// Moves a field value out of `place` into `dest` and zeroes `place`'s storage.
    MoveOut {
        dest: LocalId,
        place: Place,
    },
    Store {
        place: Place,
        value: Operand,
        /// Optional reuse token filled by a preceding token `Take` on a boxed field slot.
        reuse: Option<LocalId>,
    },
    /// Appends the operand, which it consumes, to the array in `place`. A block that nothing else
    /// holds takes the element in place when it has room. A full block grows. A shared block is
    /// copied first. The place holds the resulting block, so the statement writes it. It may
    /// free the old block. `at` is the call, where "array is too large" is reported.
    Push {
        place: Place,
        value: Operand,
        at: Span,
    },
    Release(LocalId),
    /// Releases the local if it still owns a reference.
    ScopeRelease(LocalId),
    /// Makes each box and array along `place` unique from `start`, outermost first, checking
    /// each active index before making its array unique. When `place` has no projections, it
    /// makes that local's array unique (`UniqueStart::Root`), which `hoist` can move to a
    /// loop's pre-header (ADR 0021).
    MakeUnique {
        place: Place,
        start: UniqueStart,
    },
    /// Checks bounds along `place` up to and including its last index.
    Check(Place),
    /// A borrow ends.
    End(LocalId),
    /// A `match` arm's commit on an owned scrutinee: each tested box's block becomes its token,
    /// outermost first, each counted binding moves out of its place, and each value that keeps
    /// a counted part nothing moved is released. Every place is rooted at `scrutinee`, which the
    /// statement consumes.
    TakeApart {
        scrutinee: LocalId,
        tokens: Vec<(LocalId, Place)>,
        bindings: Vec<(LocalId, Place)>,
        rest: Vec<Place>,
    },
    /// Removes and returns the last element of an array place as `T?`, or `None`.
    Pop {
        dest: LocalId,
        place: Place,
    },
    /// Frees a token's block, if it holds one; the block's contents were moved out.
    Free(LocalId),
    /// Increments the runtime assertion counter in `CompileMode::Verify`.
    RecordAssert,
    /// Marks coverage point `id` as hit in `@__sisu_cov`.
    Cover(u32),
}

impl Statement {
    /// Whether this statement may free or change what a borrow through a `mut` field or an
    /// element reads. `params::quiet`, `pairs::kind` and `certify::Clobbers` all ask this, so
    /// they agree.
    #[deny(clippy::wildcard_enum_match_arm)]
    pub(super) fn clobbers(&self, function: &Function) -> bool {
        match self {
            Statement::Assign { value, .. } => value.may_call_written(),
            Statement::Take { dest, .. } | Statement::MoveOut { dest, .. } => {
                function.locals[dest.0].counted
            }
            Statement::Store { value, reuse, .. } => {
                reuse.is_some() || effects::counted_value(function, value)
            }
            Statement::MakeUnique { .. } | Statement::Push { .. } | Statement::Pop { .. } => true,
            Statement::Release(_)
            | Statement::ScopeRelease(_)
            | Statement::Check(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Free(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => false,
        }
    }
}

/// Where a `MakeUnique` statement starts checking bounds and making boxes or arrays unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UniqueStart {
    /// From the root of the place, including a whole-local array with no projections.
    Root,
    /// After the first projection (`Projection::Index`), which level-0 `Check` and
    /// `MakeUnique` already handled so ADR 0021 loop hoisting can move the root check.
    AfterRootIndex,
}

#[derive(Debug)]
pub(crate) enum Terminator {
    Goto(BlockId),
    Branch {
        cond: Operand,
        then: BlockId,
        else_: BlockId,
    },
    /// Branches on whether the optional local holds a value.
    IfPresent {
        optional: LocalId,
        some: BlockId,
        none: BlockId,
    },
    SwitchTag {
        place: Place,
        arms: Vec<(usize, BlockId)>,
        otherwise: Option<BlockId>,
    },
    /// Branches on whether the optional at `place` holds a value. It reads the place where it
    /// is, as `SwitchTag` does, and moves nothing.
    TestPresent {
        place: Place,
        some: BlockId,
        none: BlockId,
    },
    /// Branches on whether every `Projection::Some` along `place` and the final optional slot at
    /// `place` hold a value, checking bounds at each index in order. Moves nothing.
    TestPresentChain {
        place: Place,
        some: BlockId,
        none: BlockId,
        /// The absent and present coverage point of each step, in verify mode.
        cover: Vec<(u32, u32)>,
    },
    SwitchValue {
        operand: Operand,
        arms: Vec<(Const, BlockId)>,
        otherwise: Option<BlockId>,
    },
    Return(Option<Operand>),
    /// Ends the program; the message is consumed.
    Panic {
        message: Operand,
        span: Span,
    },
    /// Fails an `assert` (or comparison `assert` when `sides` is `Some`). Never returns.
    AssertPanic {
        at: Span,
        text: Arc<str>,
        message: Option<Operand>,
        sides: Option<(Operand, Operand)>,
    },
    Unreachable,
}

impl Terminator {
    /// The blocks this terminator can jump to.
    pub(crate) fn successors(&self) -> impl Iterator<Item = BlockId> + '_ {
        let (fixed, tags, values, otherwise): ([Option<BlockId>; 2], &[_], &[_], _) = match self {
            Terminator::Goto(to) => ([Some(*to), None], &[], &[], None),
            Terminator::Branch { then, else_, .. } => ([Some(*then), Some(*else_)], &[], &[], None),
            Terminator::IfPresent { some, none, .. }
            | Terminator::TestPresent { some, none, .. }
            | Terminator::TestPresentChain { some, none, .. } => {
                ([Some(*some), Some(*none)], &[], &[], None)
            }
            Terminator::SwitchTag {
                arms, otherwise, ..
            } => ([None, None], arms.as_slice(), &[], *otherwise),
            Terminator::SwitchValue {
                arms, otherwise, ..
            } => ([None, None], &[], arms.as_slice(), *otherwise),
            Terminator::Return(_)
            | Terminator::Panic { .. }
            | Terminator::AssertPanic { .. }
            | Terminator::Unreachable => ([None, None], &[], &[], None),
        };
        fixed
            .into_iter()
            .flatten()
            .chain(tags.iter().map(|(_, to)| *to))
            .chain(values.iter().map(|(_, to)| *to))
            .chain(otherwise)
    }
}

/// Whether lowering takes a marked `mut` argument out of its place instead of copying it in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Takes {
    #[default]
    On,
    Off,
}

/// The mir of `program`, with each parameter that its function does not consume borrowed, each
/// box that a token can hold built into it, its copies, moves and releases placed, and each
/// loop's `make_unique` of the arrays it writes hoisted to its pre-header, each scope release and
/// `free` elaborated, and each retain/release pair within a block removed. A debug build
/// certifies each function and panics on a violation.
pub(crate) fn build(program: &tir::Program) -> Program {
    build_for_mode_with(program, tir::CompileMode::Program, Takes::On)
}

/// The mir of `program` lowered for `mode`: `CompileMode::Verify` records runtime assertions, and
/// `CompileMode::Test` / `CompileMode::Verify` allow programs with no `fn main`.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn build_for_mode(program: &tir::Program, mode: tir::CompileMode) -> Program {
    build_for_mode_with(program, mode, Takes::On)
}

/// `build` with `takes` choosing whether marked `mut` arguments are taken or copied.
pub(crate) fn build_with(program: &tir::Program, takes: Takes) -> Program {
    build_for_mode_with(program, tir::CompileMode::Program, takes)
}

/// The mir of `program` lowered for `mode` and `takes`.
// `scripts/scaling.py` reads this function's instruction count.
#[inline(never)]
pub(crate) fn build_for_mode_with(
    program: &tir::Program,
    mode: tir::CompileMode,
    takes: Takes,
) -> Program {
    #[cfg(debug_assertions)]
    tir::assert_exit_flags(program);
    let verify = mode == tir::CompileMode::Verify;
    let main = program
        .entry
        .map(|id| id.0)
        .or_else(|| program.functions.iter().position(|f| f.name == "main"));
    let assumed = params::assumed(program, main.map(FuncId));
    let mut written = Written::default();
    let (mut functions, (consulted, reuses)): (Vec<_>, (Vec<_>, Vec<_>)) = assumed
        .iter()
        .enumerate()
        .map(|(id, borrowed)| {
            let (function, consulted, reuses) =
                lower::function(program, FuncId(id), borrowed, &mut written, verify, takes);
            (function, (consulted, reuses))
        })
        .unzip();
    assert!(
        mode != tir::CompileMode::Program || main.is_some(),
        "the checker should reject a program without a `main` function"
    );
    let modes = params::infer(&functions, main.map(FuncId), &reuses);
    for (id, consulted) in consulted.iter().enumerate() {
        if consulted
            .iter()
            .zip(&modes[id])
            .any(|(&consulted, &borrowed)| consulted && !borrowed)
        {
            functions[id] =
                lower::function(program, FuncId(id), &modes[id], &mut written, verify, takes).0;
        }
    }
    params::rewrite(&mut functions, &modes);
    if cfg!(debug_assertions) {
        modes_checked(&functions);
    }
    let (display_adapters, eq_adapters) = adapt::build(&mut functions, program);
    finish(&mut functions, program);
    Program {
        functions,
        main,
        display_adapters,
        eq_adapters,
    }
}

/// The passes that follow `params::rewrite`. The first four add clobbers, so they run for every
/// function before `params::quiet` decides which functions are quiet from their final bodies.
/// Pair removal and the certifier run last, for they read each call's `quiet`.
fn finish(functions: &mut [Function], program: &tir::Program) {
    for function in &mut *functions {
        if function.fixed {
            continue;
        }
        reuse::reuse(function, program);
        ownership::place(function);
        hoist::hoist(function);
        drops::place(function);
        elaborate::elaborate(function);
    }
    params::quiet(functions);
    if cfg!(debug_assertions) {
        quiet_checked(functions);
    }
    let muts: Vec<Vec<bool>> = functions.iter().map(|f| f.muts.clone()).collect();
    for function in &mut *functions {
        if function.fixed {
            continue;
        }
        shifts::elide(function, &muts, program);
        pairs::remove_pairs(function);
    }
    if cfg!(debug_assertions) {
        for function in &*functions {
            certified(function, functions);
        }
    }
}

/// Panics on a call whose `quiet` is not its callee's, and on a quiet function with a clobber
/// that is not a call of a quiet function.
fn quiet_checked(functions: &[Function]) {
    for function in functions {
        for stmt in function.blocks.iter().flat_map(|block| &block.stmts) {
            if let Statement::Assign {
                value: Rvalue::Call { func, quiet, .. },
                ..
            } = stmt
            {
                let callee = &functions[func.0];
                assert_eq!(
                    *quiet, callee.quiet,
                    "fn {}'s call to {} should carry its callee's quiet flag",
                    function.name, callee.name
                );
            }
            assert!(
                !function.quiet || !stmt.clobbers(function),
                "quiet fn {} should hold no clobber but a call of a quiet function",
                function.name
            );
        }
    }
}

/// Panics on a call whose flags are not its callee's `borrowed`.
fn modes_checked(functions: &[Function]) {
    for function in functions {
        for stmt in function.blocks.iter().flat_map(|block| &block.stmts) {
            if let Statement::Assign {
                value: Rvalue::Call { func, borrowed, .. },
                ..
            } = stmt
            {
                let callee = &functions[func.0];
                assert_eq!(
                    borrowed, &callee.borrowed,
                    "fn {}'s call to {} should carry its parameters' modes",
                    function.name, callee.name
                );
            }
        }
    }
}

/// Panics on the first rule `function`, one of `functions`, breaks.
fn certified(function: &Function, functions: &[Function]) {
    if let Err(violation) = certify::certify_in(function, functions) {
        panic!(
            "mir certifier: fn {}, bb{}, {}: {}",
            function.name,
            violation.block.0,
            print::local_name(function, violation.local),
            violation.rule
        );
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) mod tests;
