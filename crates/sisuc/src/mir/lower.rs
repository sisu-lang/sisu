//! `tir` to mir. The patterns of `IfSome` and `Match` are in `pattern.rs`.
//!
//! Operands are evaluated in source order. Each helper returns `None` once the code it lowered
//! cannot fall through (a `return`, `break`, `continue` or `panic`); lowering then stops
//! emitting into that block, and a block is created only when an edge reaches it, so every
//! block is reachable from the entry. The order, which the ownership pass reads off the blocks:
//! - `Call`, `New`, `Variant`, `ArrayLit` and `Math` evaluate their arguments left to right, and
//!   `Interpolate` its parts; `Index` evaluates base then index; `Slice` its base, start and end;
//!   `ArrayFill` value then length; `Equal`, `Is`, `Concat`, arithmetic and a string comparison
//!   lhs then rhs.
//! - `If` and `IfSome` evaluate the condition or scrutinee, then one branch. `Match` evaluates
//!   its scrutinee once, then tests the arms' patterns in order, a guard after its arm's test,
//!   and runs the body of the first arm that holds.
//! - Assigning a counted local evaluates the value, releases the old value when `tracks_scope`
//!   holds, then assigns. Assigning a field evaluates the base, then the value, then stores.
//!   Assigning an element evaluates a field root's base, then each index outwards, then the value.
//!   It then runs bounds checks, `make_unique`, and the store per level. An `Append` follows the
//!   element write, after a copy of its place.
//! - `Return` evaluates its value, then releases the scope; `break` and `continue` release the
//!   scope their loop's frame marks, then jump.
//! - `&&`, `||` and each step of a comparison chain have an edge that skips the rest.
//! - An operand that reads a whole local which a later operand of the same statement mentions
//!   is read into a temporary at once, so the statement sees the value the local had there.
//!
//! The scope stack holds the borrowed counted locals and move-only non-token counted locals in
//! scope, oldest first. A block, a loop's body and the function each mark its height; an edge
//! that leaves one scope-releases (`release?`) the move-only locals above the mark, newest first,
//! and ends the borrowed ones: the bindings of a `match` or an `if let` on a borrowed place, and
//! the `if let`'s optional. Copyable locals and reuse tokens are dropped by `mir::drops`.

mod pattern;

use std::iter::once;
use std::ptr;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    Block as MirBlock, BlockId, Const, Function, Local, Loop, Operand, Place as MirPlace,
    Projection, Rvalue, Side, Statement, Takes, Terminator, UniqueStart,
};
use crate::conformance::{Written, calls_written, prints_by_helper};
use crate::source::Span;
use crate::tir::{
    self, Block, CompareOp, Expr, ExprKind, FuncId, LocalId, Place, Stmt, Type, TypeKind,
};

/// The mir of `program`, before any pass, each function lowered under its parameters' `modes`:
/// `Use` operands and borrow sites are still undecided.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn lower(program: &tir::Program, modes: &[Vec<bool>]) -> super::Program {
    #[cfg(debug_assertions)]
    tir::assert_exit_flags(program);
    let mut written = Written::default();
    super::Program {
        functions: modes
            .iter()
            .enumerate()
            .map(|(id, borrowed)| {
                function(
                    program,
                    FuncId(id),
                    borrowed,
                    &mut written,
                    false,
                    Takes::On,
                )
                .0
            })
            .collect(),
        main: None,
        display_adapters: FxHashMap::default(),
        eq_adapters: FxHashMap::default(),
    }
}

/// The mir of function `id`, before any pass, lowered as if each parameter that `borrowed` marks
/// is borrowed; the parameters whose flag decided the form of a `match` or an `if let`; and those
/// a `match` would reuse a box of in the owned form (`Lowering::reuses`).
pub(super) fn function(
    program: &tir::Program,
    id: FuncId,
    borrowed: &[bool],
    written: &mut Written,
    verify: bool,
    takes: Takes,
) -> (Function, Vec<bool>, Vec<bool>) {
    let f = &program.functions[id.0];
    debug_assert_eq!(
        borrowed.len(),
        f.params.len(),
        "a function should have one flag per parameter"
    );
    Lowering::function(program, f, borrowed, written, verify, takes)
}

/// What lowering an expression gave: `None` when it cannot fall through, and otherwise the
/// local that holds its value, `None` for `unit`.
type Lowered = Option<Option<LocalId>>;

/// A written place's root, its steps from the root outwards, and the temporary that holds a
/// field root's base.
type WrittenRoot<'p> = (MirPlace, Vec<Step<'p>>, Option<LocalId>);

/// One step of a written place after its root.
enum Step<'p> {
    /// An element, with its index and the index's operand.
    Index(&'p Expr, Operand),
    /// A field of a struct, and whether its value is in a box (`opens_box`).
    Field(usize, bool),
    /// An optional unwrap (`?.`), and whether it unwraps a single-layer boxed optional field.
    Some(bool),
}

struct Lowering<'a> {
    program: &'a tir::Program,
    /// The function's locals as the checker declared them: `let ... else` asks which is `mut`.
    declared: &'a [tir::Local],
    /// The types whose equality may call a written method, settled for the whole program.
    written: &'a mut Written,
    /// Per parameter, whether lowering takes it as borrowed.
    borrowed: &'a [bool],
    /// Whether marked `mut` arguments take their place instead of copying it in.
    takes: Takes,
    /// The indexes of the `mut` parameters, in order: each return hands on their final values.
    mut_params: Vec<usize>,
    /// Per parameter, whether its flag decided the form of a `match` or an `if let`.
    consulted: Vec<bool>,
    /// Per parameter, whether a `match` on it takes a box of `F` apart and builds a `Variant` or
    /// `Struct` with a non-`None` boxed `F` field. `F` is an enum or struct. Only a `match` that
    /// holds the parameter's last mention and is in no loop counts.
    reuses: Vec<bool>,
    /// Per enum or struct seen so far, constructions with a non-`None` boxed field of that type,
    /// paired with the last construction or arm stamp. Missing entries have count zero.
    built: FxHashMap<tir::Inline, (usize, usize)>,
    /// The stamp of the last construction or arm that looked at `built`.
    stamp: usize,
    locals: Vec<Local>,
    blocks: Vec<MirBlock>,
    loops: Vec<Loop>,
    /// The block statements go to; `None` after an expression that cannot fall through.
    current: Option<BlockId>,
    /// The borrowed counted locals and move-only non-token counted locals in scope, oldest first.
    /// An edge that leaves the scope ends a borrowed one and scope-releases a move-only one.
    scope: Vec<(LocalId, bool)>,
    /// The loops around the code being lowered, innermost last.
    frames: Vec<Frame>,
    /// Where the function's body mentions each local, which the pin rule asks.
    mentions: Mentions,
    /// Each binding of a `match`, of a borrowed `if let` or of a `let ... else`, and the local it
    /// borrows from; and the optional of a borrowed `if let` or of a borrowed `let ... else`, and
    /// the root of the place it borrows.
    owners: FxHashMap<LocalId, LocalId>,
    /// The bindings of the arms whose test or guard is being lowered, outermost first: they
    /// are borrowed, so an edge that leaves the test or guard ends them.
    guard: Vec<LocalId>,
    /// Whether each source local is on `guard`, so that a read asks in constant time.
    guarded: Vec<bool>,
    /// Whether `assert` expressions emit `Statement::RecordAssert`.
    verify: bool,
    /// The failure targets of the patterns lowered so far (`pattern.rs`).
    targets: Vec<pattern::Lazy>,
}

/// A loop being lowered: where `continue` goes, where `break` goes once one has, the heights
/// of the scope stack and of the guard bindings outside it, and the local a `break` value goes to.
struct Frame {
    header: BlockId,
    exit: Option<BlockId>,
    mark: usize,
    guards: usize,
    dest: Option<LocalId>,
}

/// Whether a local of type `ty` holds anything: `unit` and `never` do not.
fn valued(ty: Type) -> bool {
    !matches!(ty, Type::UNIT | Type::NEVER)
}

/// `local` with no projections, not a borrow site.
fn whole(local: LocalId) -> MirPlace {
    MirPlace {
        local,
        projections: Vec::new(),
        borrow: false,
        guard: false,
    }
}

/// Whether `e` is a string literal, or a `Some` of one at any depth.
fn is_string_literal(mut e: &Expr) -> bool {
    while let ExprKind::Wrap(inner) = &e.kind {
        e = inner;
    }
    matches!(e.kind, ExprKind::Str(_))
}

/// Packs the low 64 two's-complement bits of `n` into an `i64` payload for `Const::Int`.
pub(super) const fn pack_i64(n: i128) -> i64 {
    let bytes = n.to_le_bytes();
    i64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// The constant `e` is, if it is one; `counted` tells whether a type is counted.
fn constant(e: &Expr, counted: impl Fn(Type) -> bool) -> Option<Const> {
    if let ExprKind::Int(n) = e.kind {
        return Some(Const::Int(pack_i64(n), e.ty));
    }
    if let ExprKind::Float(x) = e.kind {
        return Some(Const::Float(x, e.ty));
    }
    if let ExprKind::Bool(b) = e.kind {
        return Some(Const::Bool(b));
    }
    if let ExprKind::Char(c) = e.kind {
        return Some(Const::Char(c));
    }
    // A `unit` local holds nothing to read: its value is always `()`.
    let unit_local = matches!(e.kind, ExprKind::Local(_)) && e.ty == Type::UNIT;
    if matches!(e.kind, ExprKind::Unit) || unit_local {
        return Some(Const::Unit);
    }
    if let ExprKind::None = e.kind {
        return Some(Const::None {
            ty: e.ty,
            counted: counted(e.ty),
        });
    }
    None
}

/// The local that `e` reads whole.
fn local_of(e: &Expr) -> Option<LocalId> {
    #[cfg(test)]
    LOCAL_OF_READS.set(LOCAL_OF_READS.get() + 1);
    if let ExprKind::Local(local) = e.kind {
        Some(local)
    } else {
        None
    }
}

impl<'a> Lowering<'a> {
    fn function(
        program: &'a tir::Program,
        f: &'a tir::Function,
        borrowed: &'a [bool],
        written: &'a mut Written,
        verify: bool,
        takes: Takes,
    ) -> (Function, Vec<bool>, Vec<bool>) {
        let locals = f
            .locals
            .iter()
            .map(|local| Local {
                name: local.name.clone(),
                ty: local.ty,
                counted: local.ty.is_counted(&program.enums, &program.structs),
                move_only: local.ty.is_move_only(
                    |id| program.structs[id.0].move_only,
                    |id| program.enums[id.0].move_only,
                ),
                scope: BlockId(0),
                token: false,
            })
            .collect();
        let mut lowering = Lowering {
            program,
            declared: &f.locals,
            written,
            borrowed,
            takes,
            mut_params: (0..f.params.len())
                .filter(|&i| f.locals[i].mutable)
                .collect(),
            consulted: vec![false; f.params.len()],
            reuses: vec![false; f.params.len()],
            built: FxHashMap::default(),
            stamp: 0,
            locals,
            blocks: Vec::new(),
            loops: Vec::new(),
            current: None,
            scope: Vec::new(),
            frames: Vec::new(),
            mentions: Mentions::of(&f.body, f.locals.len()),
            owners: FxHashMap::default(),
            guard: Vec::new(),
            guarded: vec![false; f.locals.len()],
            verify,
            targets: Vec::new(),
        };
        lowering.current = Some(lowering.new_block());
        if verify && let Some(id) = f.cover_entry {
            lowering.push(Statement::Cover(id));
        }
        for (i, param) in f.params.iter().enumerate() {
            assert_eq!(param.0, i, "the checker should number the parameters first");
            if lowering.tracks_scope(*param) {
                lowering.scope.push((*param, false));
            }
        }
        if let Some(value) = lowering.block(&f.body, None) {
            // A `unit` function discards any value its body has.
            let value = if valued(f.ret) {
                Some(value.expect(
                    "the checker should give a body that falls through a value of the function's return type",
                ))
            } else {
                lowering.discard(value);
                None
            };
            lowering.set_outs();
            lowering.release_scope(0);
            let value = value.map(|value| lowering.owned(value));
            lowering.terminate(Terminator::Return(value));
        }
        let function = Function {
            name: f.name.clone(),
            params: f.params.len(),
            borrowed: vec![false; f.params.len()],
            muts: f.params.iter().map(|p| f.locals[p.0].mutable).collect(),
            move_params: (0..f.params.len()).map(|i| f.is_move_param(i)).collect(),
            ret: f.ret,
            is_test: f.test.is_some(),
            prelude: f.prelude,
            quiet: false,
            fixed: false,
            raw_receiver: false,
            inlining: f.inlining,
            locals: lowering.locals,
            blocks: lowering.blocks,
            loops: lowering.loops,
            owners: lowering.owners,
        };
        #[cfg(test)]
        COUNTERS.set(lowering.built.len());
        (function, lowering.consulted, lowering.reuses)
    }

    fn counted(&self, ty: Type) -> bool {
        ty.is_counted(&self.program.enums, &self.program.structs)
    }

    /// Whether `self.scope` tracks `local` for lexical scope release: counted, move-only, and
    /// not a reuse token.
    fn tracks_scope(&self, local: LocalId) -> bool {
        let local = &self.locals[local.0];
        local.counted && local.move_only && !local.token
    }

    /// Whether comparing values of `ty` may call a written `eq`: the type, or a part of it, has
    /// a written `Eq`. The answer is kept for the program (`calls_written`).
    fn calls_eq(&mut self, ty: Type) -> bool {
        self.calls_interface(ty, self.program.lang.eq)
    }

    /// Whether printing a value of `ty` may call a written `to_string`: the type, or a part of
    /// it, has a written `Display`.
    fn calls_display(&mut self, ty: Type) -> bool {
        prints_by_helper(ty) && self.calls_interface(ty, self.program.lang.display)
    }

    /// Whether `dbg` of a value of `ty` may call a written `to_string`.
    fn calls_dbg(&mut self, ty: Type) -> bool {
        self.calls_interface(ty, self.program.lang.display)
    }

    fn calls_interface(&mut self, ty: Type, interface: tir::InterfaceId) -> bool {
        calls_written(
            &self.program.conformances,
            (
                self.program.enums.as_slice(),
                self.program.structs.as_slice(),
            ),
            ty,
            interface,
            self.written,
        )
    }

    /// Counts a construction once per enum or struct `F` in its boxed `F`, `F?`, or `F??` fields.
    /// Skips literal `None` arguments.
    fn count_built_fields(&mut self, fields: &[tir::Payload], args: &[Expr]) {
        self.stamp += 1;
        for (field, arg) in fields.iter().zip(args) {
            if !field.boxed || matches!(arg.kind, ExprKind::None) {
                continue;
            }
            let Some(f) = field.ty.inline_type() else {
                continue;
            };
            #[cfg(test)]
            DEDUPED.set(DEDUPED.get() + 1);
            let (count, stamp) = self.built.entry(f).or_default();
            if *stamp != self.stamp {
                *stamp = self.stamp;
                *count += 1;
                #[cfg(test)]
                SEEDED.set(SEEDED.get() + 1);
            }
        }
    }

    /// How many constructions with a boxed field of enum or struct `f` lowering has counted.
    fn built_of(&self, f: tir::Inline) -> usize {
        self.built.get(&f).map_or(0, |&(count, _)| count)
    }

    /// Pushes onto `place` the projection to field `index` of a value of the class or struct type
    /// `base`. When the field is a boxed struct field of a type that is not optional, it also
    /// pushes `Box`. So the place reaches the field's value.
    fn push_field(&self, place: &mut MirPlace, base: Type, index: usize) {
        place.projections.push(Self::field(base, index));
        if self.opens_box(base, index) {
            place.projections.push(Projection::Box);
        }
    }

    /// Whether field `index` of a value of type `base` is a boxed struct field whose type is not
    /// optional: its value is in the box, past a `Projection::Box`.
    fn opens_box(&self, base: Type, index: usize) -> bool {
        let TypeKind::Struct(id, _) = base.kind() else {
            return false;
        };
        let field = &self.program.structs[id.0].fields[index];
        field.boxed && !matches!(field.ty.kind(), TypeKind::Optional(_))
    }

    /// The projection to field `index` of a value of the struct type `base`.
    fn field(base: Type, index: usize) -> Projection {
        match base.kind() {
            TypeKind::Struct(..) => Projection::StructField { index },
            _ => unreachable!("the checker should allow a field only on a struct"),
        }
    }

    fn new_block(&mut self) -> BlockId {
        self.blocks.push(MirBlock {
            stmts: Vec::new(),
            term: Terminator::Unreachable,
        });
        BlockId(self.blocks.len() - 1)
    }

    fn here(&self) -> BlockId {
        self.current
            .expect("lowering should emit only into a block that falls through")
    }

    fn push(&mut self, stmt: Statement) {
        let block = self.here();
        self.blocks[block.0].stmts.push(stmt);
    }

    /// Ends the current block with `term`; nothing falls through after it.
    fn terminate(&mut self, term: Terminator) {
        let block = self.here();
        self.blocks[block.0].term = term;
        self.current = None;
    }

    fn goto(&mut self, to: BlockId) {
        self.terminate(Terminator::Goto(to));
    }

    fn is_move_only(&self, ty: Type) -> bool {
        ty.is_move_only(
            |id| self.program.structs[id.0].move_only,
            |id| self.program.enums[id.0].move_only,
        )
    }

    /// A new temporary of type `ty`, whose scope is the current block.
    fn temp(&mut self, ty: Type) -> LocalId {
        let scope = self.here();
        self.locals.push(Local {
            name: None,
            ty,
            counted: self.counted(ty),
            move_only: self.is_move_only(ty),
            scope,
            token: false,
        });
        LocalId(self.locals.len() - 1)
    }

    /// A new reuse token for a box of the enum or struct `ty`, whose scope is the current block.
    fn token(&mut self, ty: Type) -> LocalId {
        let scope = self.here();
        self.locals.push(Local {
            name: None,
            ty,
            counted: true,
            move_only: self.is_move_only(ty),
            scope,
            token: true,
        });
        LocalId(self.locals.len() - 1)
    }

    /// `dest = value`, into a new temporary when `dest` is `None`, or with no destination
    /// when `ty` has no value. Gives the local assigned.
    fn assign(&mut self, ty: Type, dest: Option<LocalId>, value: Rvalue) -> Option<LocalId> {
        let dest = valued(ty).then(|| dest.unwrap_or_else(|| self.temp(ty)));
        self.push(Statement::Assign { dest, value });
        dest
    }

    /// The operand that consumes the owned `local`: a move when it is counted, a read
    /// otherwise.
    fn owned(&self, local: LocalId) -> Operand {
        if self.locals[local.0].counted {
            Operand::Move(local)
        } else {
            Operand::Read(whole(local))
        }
    }

    /// A consuming read of the source local `local`: `Use` when it is counted, marked when it
    /// is a binding of a guard being lowered, and a read otherwise.
    fn read(&self, local: LocalId) -> Operand {
        if !self.locals[local.0].counted {
            Operand::Read(whole(local))
        } else if self.is_guarded(local) {
            Operand::Guarded(local)
        } else {
            Operand::Use(local)
        }
    }

    /// Whether `local` is a binding of an arm whose test or guard is being lowered.
    fn is_guarded(&self, local: LocalId) -> bool {
        // A temporary is never a binding, and its id is past the source locals.
        self.guarded.get(local.0).is_some_and(|&flag| {
            #[cfg(test)]
            PROBED.set(PROBED.get() + 1);
            flag
        })
    }

    /// Puts `bindings` on the guard stack: their arm's test and guard are being lowered.
    fn open_guards(&mut self, bindings: &[LocalId]) {
        for &binding in bindings {
            self.guarded[binding.0] = true;
        }
        self.guard.extend(bindings);
    }

    /// Takes the guard bindings above `mark` off the stack: their arm committed or failed.
    fn close_guards(&mut self, mark: usize) {
        for binding in self.guard.drain(mark..) {
            self.guarded[binding.0] = false;
        }
    }

    /// The `end` of each guard binding above `mark`: an edge leaves their test or guard.
    fn end_guards(&mut self, mark: usize) {
        for i in mark..self.guard.len() {
            self.push(Statement::End(self.guard[i]));
        }
    }

    /// Hands on the final value of each `mut` parameter, just before a return.
    fn set_outs(&mut self) {
        for i in 0..self.mut_params.len() {
            let index = self.mut_params[i];
            #[cfg(test)]
            SET_OUT_STEPS.set(SET_OUT_STEPS.get() + 1);
            let value = self.read(LocalId(index));
            self.push(Statement::Assign {
                dest: None,
                value: Rvalue::SetOut { index, value },
            });
        }
    }

    /// Rebuilds the root and steps of a taken `mut` argument's `read` expression.
    /// The checker already bound each index to a literal or an immutable local, so this adds no
    /// temporaries.
    fn taken_place<'p>(&self, read: &'p Expr) -> (MirPlace, Vec<Step<'p>>) {
        enum Raw<'p> {
            Index(&'p Expr),
            Field(usize),
        }
        let mut path = Vec::new();
        let mut root = read;
        loop {
            if let ExprKind::Index { base, index } = &root.kind {
                path.push(Raw::Index(index));
                root = base;
            } else if let ExprKind::StructField { base, index } = &root.kind {
                path.push(Raw::Field(*index));
                root = base;
            } else {
                break;
            }
        }
        path.reverse();
        let ExprKind::Local(local) = root.kind else {
            unreachable!("a taken `mut` argument should start at a local")
        };
        let mut ty = self.locals[local.0].ty;
        let mut steps = Vec::with_capacity(path.len());
        for step in path {
            steps.push(match step {
                Raw::Index(index) => {
                    let op = self.leaf(index).expect(
                        "the checker should bind each index of a taken place to a literal or immutable local",
                    );
                    let TypeKind::Array(element) = ty.kind() else {
                        unreachable!("the checker should index only an array")
                    };
                    ty = element;
                    Step::Index(index, op)
                }
                Raw::Field(index) => {
                    let boxed = self.opens_box(ty, index);
                    ty = Projection::StructField { index }.projected(self.program, ty);
                    Step::Field(index, boxed)
                }
            });
        }
        (whole(local), steps)
    }

    /// Copies an unmarked `mut` argument's value into its temporary.
    fn copy_in_part(&mut self, m: &tir::MutArg) -> Option<()> {
        self.locals[m.temp.0].scope = self.here();
        let temp = valued(self.locals[m.temp.0].ty).then_some(m.temp);
        self.into(&m.read, temp)?;
        Some(())
    }

    /// Take flags for a fallback copy path: copyable parts fall back, move-only parts stay taken.
    fn no_take_flags(&self, muts: &[tir::MutArg]) -> Vec<bool> {
        muts.iter()
            .map(|m| m.take && self.locals[m.temp.0].move_only)
            .collect()
    }

    /// Computes per-part take flags using `root0` for part 0 when it is a `?.` `mut self`
    /// receiver instead of a plain `taken_root`.
    fn mut_take_flags(&self, muts: &[tir::MutArg], root0: Option<LocalId>) -> Vec<bool> {
        if self.takes != Takes::On {
            return self.no_take_flags(muts);
        }
        // Demote copyable parts on a root when any marked copyable part is uncounted after
        // monomorphization. This keeps ADR 0043's store order unchanged. Move-only parts are
        // always taken.
        let part_root = |i: usize, m: &tir::MutArg| {
            if i == 0
                && let Some(root) = root0
            {
                root
            } else {
                taken_root(&m.read)
            }
        };
        let mut demoted: FxHashSet<LocalId> = FxHashSet::default();
        for (i, m) in muts.iter().enumerate() {
            if m.take && !self.locals[m.temp.0].counted && !self.locals[m.temp.0].move_only {
                demoted.insert(part_root(i, m));
            }
        }
        muts.iter()
            .enumerate()
            .map(|(i, m)| {
                if self.locals[m.temp.0].move_only {
                    m.take
                } else {
                    m.take && !demoted.contains(&part_root(i, m))
                }
            })
            .collect()
    }

    /// Lowers a `?.` `mut self` call in the two-test order. It tests the receiver path, runs
    /// `safe.lets`, re-tests the path, branches on `apart` when needed, calls, and wraps.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the two-test order, apart branch, scope reset, and single join block stay together"
    )]
    fn safe_mut_call(
        &mut self,
        call: &Expr,
        muts: &[tir::MutArg],
        back: &Block,
        apart: &[tir::ApartTest],
        safe: &tir::SafeReceiver,
        opt_ty: Type,
        dest: Option<LocalId>,
    ) -> Lowered {
        let (ExprKind::Call { .. } | ExprKind::DynCall { .. }) = &call.kind else {
            panic!(
                "the call of a `?.` `mut self` call should be a call of a function or through a table"
            );
        };
        let dest = valued(opt_ty).then(|| dest.unwrap_or_else(|| self.temp(opt_ty)));
        let join = self.new_block();
        let write_none = |lowering: &mut Self| {
            if let Some(d) = dest {
                lowering.assign(
                    opt_ty,
                    Some(d),
                    Rvalue::Use(Operand::Const(Const::None {
                        ty: opt_ty,
                        counted: lowering.counted(opt_ty),
                    })),
                );
            }
            lowering.goto(join);
        };
        let marker = safe
            .lets
            .stmts
            .iter()
            .chain(muts.iter().flat_map(|m| &m.setup))
            .find_map(|stmt| match stmt {
                Stmt::Let { init, .. } if init.exits() => Some(init),
                _ => None,
            })
            .unwrap_or(call);
        let (root, steps, temp) = self.written_root(&safe.place, Some(marker))?;
        self.if_present_all(&root, &steps, &safe.cover, |lowering| {
            lowering.release(temp);
            write_none(lowering);
        });
        let step2_mark = self.scope.len();
        for stmt in &safe.lets.stmts {
            if self.stmt(stmt).is_none() {
                debug_assert!(
                    temp.is_none(),
                    "exiting `safe.lets` should bind any class base to a TIR local"
                );
                self.scope.truncate(step2_mark);
                self.current = Some(join);
                return Some(dest);
            }
        }
        let Some(prelude_temps) = self.eval_mut_call_prelude(call, muts, safe.plain) else {
            self.scope.truncate(step2_mark);
            self.current = Some(join);
            return Some(dest);
        };
        let (ExprKind::Call { args, .. } | ExprKind::DynCall { args, .. }) = &call.kind else {
            panic!(
                "the call of a `?.` `mut self` call should be a call of a function or through a table"
            );
        };
        let root0 = safe.plain.is_none().then_some(root.local);
        let take_flags = self.mut_take_flags(muts, root0);
        let active_apart: Vec<&tir::ApartTest> = apart
            .iter()
            .filter(|test| take_flags[test.first] && take_flags[test.second])
            .collect();
        if !take_flags.iter().any(|&t| t) || active_apart.is_empty() {
            self.safe_mut_call_body(
                call,
                args,
                &prelude_temps,
                muts,
                back,
                safe,
                &root,
                &steps,
                temp,
                &take_flags,
                step2_mark,
                opt_ty,
                dest,
                join,
            );
            self.scope.truncate(step2_mark);
            self.current = Some(join);
            return Some(dest);
        }
        // Re-test the receiver path before `apart_test` so a `None` step 3 never evaluates it.
        self.if_present_all(&root, &steps, &[], |lowering| {
            lowering.release_scope(step2_mark);
            lowering.release(temp);
            write_none(lowering);
        });
        let cond = self.apart_test(&active_apart, call.span);
        let test_block = self.here();
        let (take_block, copy_block) = (self.new_block(), self.new_block());
        self.terminate(Terminator::Branch {
            cond: Operand::Read(whole(cond)),
            then: take_block,
            else_: copy_block,
        });
        self.current = Some(take_block);
        self.safe_mut_call_body(
            call,
            args,
            &prelude_temps,
            muts,
            back,
            safe,
            &root,
            &steps,
            temp,
            &take_flags,
            step2_mark,
            opt_ty,
            dest,
            join,
        );
        let no_take = self.no_take_flags(muts);
        self.current = Some(copy_block);
        self.safe_mut_call_body(
            call,
            args,
            &prelude_temps,
            muts,
            back,
            safe,
            &root,
            &steps,
            temp,
            &no_take,
            step2_mark,
            opt_ty,
            dest,
            join,
        );
        // Reset scopes of TIR locals lowered on both edges to `test_block` so it dominates both.
        if let Some(plain_temp) = safe.plain {
            self.locals[plain_temp.0].scope = test_block;
        }
        for m in muts {
            self.locals[m.temp.0].scope = test_block;
        }
        reset_block_let_scopes(&mut self.locals, back, test_block);
        self.scope.truncate(step2_mark);
        self.current = Some(join);
        Some(dest)
    }

    /// Lowers one edge of a `?.` `mut self` call in two phases. It walks or copies parts,
    /// emits all `Take`s, calls, stores taken parts, then runs branching store-backs.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "one edge of a safe mut call shares the receiver proof, join block, and two-phase take/store order"
    )]
    fn safe_mut_call_body(
        &mut self,
        call: &Expr,
        args: &[Expr],
        prelude_temps: &CallPrelude,
        muts: &[tir::MutArg],
        back: &Block,
        safe: &tir::SafeReceiver,
        root: &MirPlace,
        steps: &[Step<'_>],
        temp: Option<LocalId>,
        take_flags: &[bool],
        step2_mark: usize,
        opt_ty: Type,
        dest: Option<LocalId>,
        join: BlockId,
    ) {
        let rest_offset = usize::from(safe.plain.is_none());
        let write_none = |lowering: &mut Self| {
            if let Some(d) = dest {
                lowering.assign(
                    opt_ty,
                    Some(d),
                    Rvalue::Use(Operand::Const(Const::None {
                        ty: opt_ty,
                        counted: lowering.counted(opt_ty),
                    })),
                );
            }
            lowering.goto(join);
        };
        let take_receiver = safe.plain.is_none() && take_flags[0];
        let mut borrow_plain = None;
        let walked_receiver = if take_receiver {
            // Take the receiver right after `rewalk_optional_place` so sibling `copy_in_part`
            // releases cannot sit between `TestPresent` and `Take`.
            let place = self.rewalk_optional_place(
                root,
                steps,
                |lowering| {
                    lowering.release_scope(step2_mark);
                    lowering.release(temp);
                    write_none(lowering);
                },
                false,
            );
            let m0 = &muts[0];
            let ty = self.locals[m0.temp.0].ty;
            self.locals[m0.temp.0].scope = self.here();
            debug_assert!(valued(ty), "a taken `mut` receiver should hold a value");
            self.push(Statement::Take {
                dest: m0.temp,
                place: place.clone(),
            });
            Some(place)
        } else {
            self.if_present_all(root, steps, &[], |lowering| {
                lowering.release_scope(step2_mark);
                lowering.release(temp);
                write_none(lowering);
            });
            let read_place = Self::indexed(root, steps);
            if let Some(plain_temp) = safe.plain {
                let ty = self.locals[plain_temp.0].ty;
                if self.locals[plain_temp.0].counted && self.is_move_only(ty) {
                    borrow_plain = Some((plain_temp, read_place));
                } else {
                    self.locals[plain_temp.0].scope = self.here();
                    let target = valued(ty).then_some(plain_temp);
                    self.read_place(ty, read_place, None, target);
                }
            } else {
                let m0 = &muts[0];
                let ty = self.locals[m0.temp.0].ty;
                self.locals[m0.temp.0].scope = self.here();
                let target = valued(ty).then_some(m0.temp);
                self.read_place(ty, read_place, None, target);
            }
            None
        };
        // Phase 1: walk all taken sibling parts and copy in all non-taken sibling parts in order.
        let mut rest_walked = Vec::with_capacity(muts.len() - rest_offset);
        for (m, &take_part) in muts[rest_offset..].iter().zip(&take_flags[rest_offset..]) {
            if take_part {
                let (m_root, m_steps) = self.taken_place(&m.read);
                rest_walked.push(Some(self.walk(m_root, &m_steps, false)));
            } else {
                if self.copy_in_part(m).is_none() {
                    return;
                }
                rest_walked.push(None);
            }
        }
        // Phase 2: emit all sibling `Statement::Take`s together after every walk and copy-in.
        for (m, place) in muts[rest_offset..].iter().zip(&rest_walked) {
            if let Some(place) = place {
                self.locals[m.temp.0].scope = self.here();
                debug_assert!(
                    valued(self.locals[m.temp.0].ty),
                    "a taken `mut` argument should hold a value"
                );
                self.push(Statement::Take {
                    dest: m.temp,
                    place: place.clone(),
                });
            }
        }
        // Phase 3: run the call and read `Out` values into temporaries.
        let borrow_plain_temp = if let Some((plain_temp, read_place)) = borrow_plain {
            self.locals[plain_temp.0].scope = self.here();
            self.owners.insert(plain_temp, read_place.local);
            self.guarded[plain_temp.0] = true;
            self.push(Statement::Assign {
                dest: Some(plain_temp),
                value: Rvalue::Borrow(read_place),
            });
            Some(plain_temp)
        } else {
            None
        };
        let call_dest = valued(call.ty).then(|| self.temp(call.ty));
        let call_value = self.call_with_prelude(call, prelude_temps, call_dest);
        if let Some(plain_temp) = borrow_plain_temp {
            self.guarded[plain_temp.0] = false;
        }
        let Some(call_value) = call_value else {
            return;
        };
        let mut rest = muts.iter().peekable();
        for (index, arg) in args.iter().enumerate() {
            #[cfg(test)]
            OUT_STEPS.set(OUT_STEPS.get() + 1);
            if let Some(m) = rest.next_if(|m| local_of(arg) == Some(m.temp))
                && valued(self.locals[m.temp.0].ty)
            {
                self.push(Statement::Assign {
                    dest: Some(m.temp),
                    value: Rvalue::Out { index },
                });
            }
        }
        assert!(
            rest.next().is_none(),
            "each `mut` argument of the call should be its temporary, in order"
        );
        if let Some(plain_temp) = borrow_plain_temp {
            self.push(Statement::End(plain_temp));
        }
        // Phase 4a: store back all taken parts in the same block before any branching store-back.
        if let Some(place) = walked_receiver {
            let m0 = &muts[0];
            let ty = self.locals[m0.temp.0].ty;
            let op = if ty.is_trimmable() {
                let trimmed = self.assign(ty, None, Rvalue::Trim(self.owned(m0.temp)));
                self.owned(trimmed.expect("a trimmed value should have a value"))
            } else {
                self.owned(m0.temp)
            };
            self.push(Statement::Store {
                place,
                value: op,
                reuse: None,
            });
        }
        for (m, place) in muts[rest_offset..].iter().zip(&rest_walked) {
            if let Some(place) = place {
                let ty = self.locals[m.temp.0].ty;
                let op = if ty.is_trimmable() {
                    let trimmed = self.assign(ty, None, Rvalue::Trim(self.owned(m.temp)));
                    self.owned(trimmed.expect("a trimmed value should have a value"))
                } else {
                    self.owned(m.temp)
                };
                self.push(Statement::Store {
                    place: place.clone(),
                    value: op,
                    reuse: None,
                });
            }
        }
        // Phase 4b: run branching store-backs for non-taken receiver and non-taken siblings.
        if let Some(plain_temp) = safe.plain {
            if self.locals[plain_temp.0].counted && !self.is_move_only(self.locals[plain_temp.0].ty)
            {
                self.push(Statement::ScopeRelease(plain_temp));
            }
        } else if !take_receiver {
            let m0 = &muts[0];
            let ty = self.locals[m0.temp.0].ty;
            let op = if ty.is_trimmable() {
                let trimmed = self.assign(ty, None, Rvalue::Trim(self.owned(m0.temp)));
                self.owned(trimmed.expect("a trimmed value should have a value"))
            } else {
                self.owned(m0.temp)
            };
            let store_join = self.new_block();
            self.guard_steps_in_range(root, steps, call.span, |lowering| {
                lowering.discard_operand(&op);
                lowering.goto(store_join);
            });
            let place = self.rewalk_optional_place(
                root,
                steps,
                |lowering| {
                    lowering.discard_operand(&op);
                    lowering.goto(store_join);
                },
                true,
            );
            self.store(place, op, ty);
            self.goto(store_join);
            self.current = Some(store_join);
        }
        for (i, place) in rest_walked.iter().enumerate() {
            if place.is_none() && self.stmt(&back.stmts[rest_offset + i]).is_none() {
                return;
            }
        }
        for (m, place) in muts[rest_offset..].iter().zip(&rest_walked).rev() {
            if place.is_none() && self.locals[m.temp.0].counted {
                self.push(Statement::ScopeRelease(m.temp));
            }
        }
        self.release_scope(step2_mark);
        self.release(temp);
        if let Some(d) = dest {
            let wrapped = if call.ty == opt_ty {
                Rvalue::Use(
                    self.owned(call_value.expect("an optional call result should hold a local")),
                )
            } else if call.ty == Type::UNIT {
                Rvalue::Wrap(Operand::Const(Const::Unit))
            } else {
                Rvalue::Wrap(
                    self.owned(call_value.expect("a valued call result should hold a local")),
                )
            };
            self.assign(opt_ty, Some(d), wrapped);
        }
        self.goto(join);
    }

    /// Guards each `Step::Some` and `Step::Index` before a non-taken optional store-back. It
    /// jumps through `on_skip` if an optional is `None` or an index is out of range.
    fn guard_steps_in_range(
        &mut self,
        root: &MirPlace,
        steps: &[Step<'_>],
        span: Span,
        mut on_skip: impl FnMut(&mut Self),
    ) {
        let mut prefix = root.clone();
        for step in steps {
            match step {
                Step::Some(_) => {
                    let (some, none) = (self.new_block(), self.new_block());
                    self.terminate(Terminator::TestPresent {
                        place: prefix.clone(),
                        some,
                        none,
                    });
                    self.current = Some(none);
                    on_skip(self);
                    self.current = Some(some);
                    prefix.projections.push(Self::projection(step));
                }
                Step::Index(_, index) => {
                    let len = self
                        .assign(Type::I64, None, Rvalue::Len(Operand::Read(prefix.clone())))
                        .expect("array length should produce a local");
                    let ge_zero = self
                        .assign(
                            Type::BOOL,
                            None,
                            Rvalue::Compare {
                                op: CompareOp::Ge,
                                lhs: index.clone(),
                                rhs: Operand::Const(Const::Int(0, Type::I64)),
                            },
                        )
                        .expect("lower bound check should produce a local");
                    let lt_len = self
                        .assign(
                            Type::BOOL,
                            None,
                            Rvalue::Compare {
                                op: CompareOp::Lt,
                                lhs: index.clone(),
                                rhs: Operand::Read(whole(len)),
                            },
                        )
                        .expect("upper bound check should produce a local");
                    let ok = self
                        .assign(
                            Type::BOOL,
                            None,
                            Rvalue::Binary {
                                op: tir::BinaryOp::And,
                                lhs: Operand::Read(whole(ge_zero)),
                                rhs: Operand::Read(whole(lt_len)),
                                span,
                            },
                        )
                        .expect("range check should produce a local");
                    let (in_range, out_of_range) = (self.new_block(), self.new_block());
                    self.terminate(Terminator::Branch {
                        cond: Operand::Read(whole(ok)),
                        then: in_range,
                        else_: out_of_range,
                    });
                    self.current = Some(out_of_range);
                    on_skip(self);
                    self.current = Some(in_range);
                    prefix.projections.push(Self::projection(step));
                }
                Step::Field(_, boxed) => {
                    prefix.projections.push(Self::projection(step));
                    if *boxed {
                        prefix.projections.push(Projection::Box);
                    }
                }
            }
        }
    }

    /// `call` with its `mut` arguments: each marked part is walked, taken, passed, trimmed if
    /// needed, and stored back with no release when `self.takes` is `Takes::On`. When `apart` is
    /// non-empty and at least one part is taken, a straight-line index test branches between the
    /// take path and the copy path.
    /// Evaluates per-`MutArg` `setup` statements and complex non-mut arguments left-to-right
    /// before any `Take` or `copy_in_part`. Returns `Vec::new()` when nothing needed prelude
    /// evaluation so callers keep the original `Expr` pointers for `Mentions`.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps mut-call argument evaluation order and receiver snapshotting in one place"
    )]
    fn eval_mut_call_prelude(
        &mut self,
        call: &Expr,
        muts: &[tir::MutArg],
        plain_receiver: Option<LocalId>,
    ) -> Option<CallPrelude> {
        let (callee_expr, args) = if let ExprKind::Call { args, .. }
        | ExprKind::DynCall { args, .. } = &call.kind
        {
            (None, args.as_slice())
        } else if let ExprKind::CallValue { callee, args, .. } = &call.kind {
            (Some(callee.as_ref()), args.as_slice())
        } else {
            panic!(
                "the call of a `mut` argument should be a call of a function, through a table, or of a function value"
            );
        };
        let callee = if let Some(callee) = callee_expr {
            let t = self.temp(callee.ty);
            self.locals[t.0].scope = self.here();
            self.into(callee, Some(t))?;
            if self.tracks_scope(t) {
                self.scope.push((t, false));
            }
            Some(t)
        } else {
            None
        };
        let mut later_has_move = vec![false; args.len()];
        let mut seen_move = false;
        let mut mut_idx = muts.len();
        for arg in args.iter().rev() {
            if mut_idx > 0 && local_of(arg) == Some(muts[mut_idx - 1].temp) {
                mut_idx -= 1;
            }
        }
        for m in &muts[..mut_idx] {
            seen_move |= m.setup.iter().any(tir::stmt_has_move);
        }
        let mut back_mut = muts.len();
        for i in (0..args.len()).rev() {
            later_has_move[i] = seen_move;
            if back_mut > mut_idx && local_of(&args[i]) == Some(muts[back_mut - 1].temp) {
                back_mut -= 1;
                seen_move |= muts[back_mut].setup.iter().any(tir::stmt_has_move);
            } else {
                seen_move |= args[i].has_move();
            }
        }
        let has_setup = muts.iter().any(|m| !m.setup.is_empty());
        let mut rest_check = muts.iter().peekable();
        let has_complex_arg = args.iter().enumerate().any(|(i, arg)| {
            if rest_check
                .next_if(|m| local_of(arg) == Some(m.temp))
                .is_some()
            {
                return false;
            }
            if plain_receiver.is_some_and(|p| local_of(arg) == Some(p)) {
                return false;
            }
            !self.is_simple_call_arg(arg, later_has_move[i]) || self.has_non_simple_index(arg)
        });
        let is_move_self_call = matches!(&call.kind, ExprKind::Call { func, .. }
            if self.program.functions[func.0].owner.is_some()
                && self.program.functions[func.0].is_move_param(0));
        let copyable_move_self_place = is_move_self_call
            && args.first().is_some_and(is_place_expr)
            && !self.is_move_only(args[0].ty);
        if callee.is_none() && !has_setup && !has_complex_arg && !copyable_move_self_place {
            return Some(CallPrelude {
                callee: None,
                args: Vec::new(),
            });
        }
        let mut rest = muts.iter().peekable();
        let mut temps = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            if let Some(m) = rest.next_if(|m| local_of(arg) == Some(m.temp)) {
                for stmt in &m.setup {
                    self.stmt(stmt)?;
                }
                temps.push(ArgPrelude::None);
            } else if plain_receiver.is_some_and(|p| local_of(arg) == Some(p)) {
                temps.push(ArgPrelude::None);
            } else if self.is_move_only_place_read(arg)
                || (is_move_self_call && i == 0 && is_place_expr(arg))
            {
                let (_, steps) = collect_place_steps(arg);
                let mut idx_temps = Vec::new();
                let mut any = false;
                for step in steps {
                    if let PlaceStep::Index(index) = step {
                        if self.is_simple_index(index) {
                            idx_temps.push(None);
                        } else {
                            let t = self.temp(index.ty);
                            self.locals[t.0].scope = self.here();
                            self.into(index, Some(t))?;
                            idx_temps.push(Some(t));
                            any = true;
                        }
                    }
                }
                temps.push(if any {
                    ArgPrelude::IndexTemps(idx_temps)
                } else {
                    ArgPrelude::None
                });
            } else if self.is_simple_call_arg(arg, later_has_move[i]) {
                temps.push(ArgPrelude::None);
            } else {
                let t = self.temp(arg.ty);
                self.locals[t.0].scope = self.here();
                self.into(arg, Some(t))?;
                if self.tracks_scope(t) {
                    self.scope.push((t, false));
                }
                temps.push(ArgPrelude::Temp(t));
            }
        }
        for m in rest {
            for stmt in &m.setup {
                self.stmt(stmt)?;
            }
        }
        // Snapshot copyable `move self` receivers after later args run and before `Take`.
        if copyable_move_self_place {
            let t0 = match &temps[0] {
                ArgPrelude::IndexTemps(idx_temps) => {
                    let Operand::Read(place) =
                        self.prelude_place_operand(&args[0], idx_temps, true)?
                    else {
                        unreachable!("a place prelude operand should return a read place");
                    };
                    self.read_place(args[0].ty, place, None, None)?
                }
                ArgPrelude::None => {
                    let t = self.temp(args[0].ty);
                    self.locals[t.0].scope = self.here();
                    self.into(&args[0], Some(t))?;
                    t
                }
                ArgPrelude::Temp(t) => *t,
            };
            self.locals[t0.0].scope = self.here();
            temps[0] = ArgPrelude::Temp(t0);
        }
        Some(CallPrelude {
            callee,
            args: temps,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "handles Call, move self, DynCall, and CallValue prelude modes in one place"
    )]
    fn call_with_prelude(
        &mut self,
        call: &Expr,
        prelude_temps: &CallPrelude,
        dest: Option<LocalId>,
    ) -> Lowered {
        if prelude_temps.callee.is_none() && prelude_temps.args.is_empty() {
            return self.into(call, dest);
        }
        let value = if let ExprKind::Call { func, args, .. } = &call.kind {
            let is_move_self = self.program.functions[func.0].owner.is_some()
                && self.program.functions[func.0].is_move_param(0);
            let defer_receiver = is_move_self
                && args.first().is_some_and(is_place_expr)
                && self.is_move_only(args[0].ty);
            let mut ops = Vec::with_capacity(args.len());
            if defer_receiver {
                let prepared = match &prelude_temps.args[0] {
                    ArgPrelude::IndexTemps(idx_temps) => {
                        Some(self.prelude_place_operand(&args[0], idx_temps, true)?)
                    }
                    ArgPrelude::None | ArgPrelude::Temp(_) => None,
                };
                ops.push(Operand::Const(Const::Unit));
                for (arg, pt) in args[1..].iter().zip(&prelude_temps.args[1..]) {
                    match pt {
                        ArgPrelude::Temp(t) => ops.push(self.prelude_operand(*t)),
                        ArgPrelude::IndexTemps(idx_temps) => {
                            ops.push(self.prelude_place_operand(arg, idx_temps, true)?);
                        }
                        ArgPrelude::None => ops.push(self.operand(arg)?),
                    }
                }
                ops[0] = if let Some(Operand::Read(place)) = prepared {
                    self.finish_move_self_receiver((place, None), &args[0], &args[1..])?
                } else {
                    let prep = self.prepare_move_self_receiver(&args[0], &args[1..])?;
                    self.finish_move_self_receiver(prep, &args[0], &args[1..])?
                };
            } else {
                for (arg, pt) in args.iter().zip(&prelude_temps.args) {
                    match pt {
                        ArgPrelude::Temp(t) => ops.push(self.prelude_operand(*t)),
                        ArgPrelude::IndexTemps(idx_temps) => {
                            ops.push(self.prelude_place_operand(arg, idx_temps, true)?);
                        }
                        ArgPrelude::None => ops.push(self.operand(arg)?),
                    }
                }
            }
            Rvalue::Call {
                func: *func,
                args: ops,
                borrowed: vec![false; args.len()],
                span: call.span,
                quiet: false,
            }
        } else if let ExprKind::DynCall {
            interface,
            iargs,
            method,
            args,
            modes,
        } = &call.kind
        {
            let (receiver, rest) = args
                .split_first()
                .expect("a call through a table should have a receiver");
            let (mut ops, mut temps) = match &prelude_temps.args[0] {
                ArgPrelude::Temp(t) if modes.first() == Some(&tir::DynArgMode::Mut) => {
                    (vec![self.prelude_operand(*t)], Vec::new())
                }
                ArgPrelude::Temp(t) => (vec![Operand::Read(whole(*t))], Vec::new()),
                ArgPrelude::IndexTemps(idx_temps) => (
                    vec![self.prelude_place_operand(
                        receiver,
                        idx_temps,
                        modes.first() != Some(&tir::DynArgMode::Mut),
                    )?],
                    Vec::new(),
                ),
                ArgPrelude::None if modes.first() == Some(&tir::DynArgMode::Mut) => {
                    (self.operands(&[receiver])?, Vec::new())
                }
                ArgPrelude::None => self.borrowed(&[receiver])?,
            };
            for ((arg, pt), &mode) in rest.iter().zip(&prelude_temps.args[1..]).zip(&modes[1..]) {
                match pt {
                    ArgPrelude::Temp(t) if mode == tir::DynArgMode::MoveOnlyRead => {
                        ops.push(Operand::Read(whole(*t)));
                    }
                    ArgPrelude::Temp(t) => ops.push(self.prelude_operand(*t)),
                    ArgPrelude::IndexTemps(idx_temps) => {
                        ops.push(self.prelude_place_operand(
                            arg,
                            idx_temps,
                            mode == tir::DynArgMode::MoveOnlyRead,
                        )?);
                    }
                    ArgPrelude::None if mode == tir::DynArgMode::MoveOnlyRead => {
                        let (mut arg_ops, mut arg_temps) = self.borrowed(&[arg])?;
                        ops.append(&mut arg_ops);
                        temps.append(&mut arg_temps);
                    }
                    ArgPrelude::None => ops.push(self.operand(arg)?),
                }
            }
            let out = self.assign(
                call.ty,
                dest,
                Rvalue::DynCall {
                    interface: *interface,
                    iargs: *iargs,
                    method: *method,
                    args: ops,
                    modes: modes.clone(),
                },
            );
            for temp in temps {
                self.release(Some(temp));
            }
            return Some(out);
        } else if let ExprKind::CallValue {
            callee: _,
            args,
            modes,
        } = &call.kind
        {
            let callee_local = prelude_temps
                .callee
                .expect("eval_mut_call_prelude should save a function value callee");
            let callee_op = Operand::Read(whole(callee_local));
            let mut ops = Vec::with_capacity(args.len());
            let mut temps = Vec::new();
            for ((arg, pt), &mode) in args.iter().zip(&prelude_temps.args).zip(modes) {
                match pt {
                    ArgPrelude::Temp(t) if mode == tir::DynArgMode::MoveOnlyRead => {
                        ops.push(Operand::Read(whole(*t)));
                    }
                    ArgPrelude::Temp(t) => ops.push(self.prelude_operand(*t)),
                    ArgPrelude::IndexTemps(idx_temps) => {
                        ops.push(self.prelude_place_operand(
                            arg,
                            idx_temps,
                            mode == tir::DynArgMode::MoveOnlyRead,
                        )?);
                    }
                    ArgPrelude::None if mode == tir::DynArgMode::MoveOnlyRead => {
                        let (mut arg_ops, mut arg_temps) = self.borrowed(&[arg])?;
                        ops.append(&mut arg_ops);
                        temps.append(&mut arg_temps);
                    }
                    ArgPrelude::None => ops.push(self.operand(arg)?),
                }
            }
            let out = self.assign(
                call.ty,
                dest,
                Rvalue::CallValue {
                    callee: callee_op,
                    args: ops,
                    modes: modes.clone(),
                },
            );
            for temp in temps {
                self.release(Some(temp));
            }
            return Some(out);
        } else {
            panic!(
                "the call of a `mut` argument should be a call of a function, through a table, or of a function value"
            );
        };
        Some(self.assign(call.ty, dest, value))
    }

    fn prelude_place_operand(
        &mut self,
        arg: &Expr,
        idx_temps: &[Option<LocalId>],
        borrow: bool,
    ) -> Option<Operand> {
        let (root, steps) = collect_place_steps(arg);
        let mut place = if self.locals[root.0].counted {
            MirPlace {
                borrow: true,
                guard: self.is_guarded(root),
                ..whole(root)
            }
        } else {
            whole(root)
        };
        let mut idx_iter = idx_temps.iter().copied();
        for step in steps {
            match step {
                PlaceStep::Field(base_ty, index) => self.push_field(&mut place, base_ty, index),
                PlaceStep::Index(index) => {
                    let at = match idx_iter.next().flatten() {
                        Some(t) => Operand::Read(whole(t)),
                        None => self.leaf(index)?,
                    };
                    place.projections.push(Projection::Index {
                        index: at,
                        span: index.span,
                    });
                }
            }
        }
        if borrow {
            Some(Operand::Read(place))
        } else {
            let value = self.read_place(arg.ty, place, None, None)?;
            Some(self.owned(value))
        }
    }

    fn is_simple_index(&self, e: &Expr) -> bool {
        if matches!(
            e.kind,
            ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::Bool(_)
                | ExprKind::Char(_)
                | ExprKind::Str(_)
                | ExprKind::None
                | ExprKind::Unit
        ) {
            return true;
        }
        matches!(e.kind, ExprKind::Local(id) if !self.declared[id.0].mutable)
    }

    fn has_non_simple_index(&self, e: &Expr) -> bool {
        if !self.is_move_only_place_read(e) {
            return false;
        }
        let (_, steps) = collect_place_steps(e);
        steps
            .iter()
            .any(|step| matches!(step, PlaceStep::Index(index) if !self.is_simple_index(index)))
    }

    fn prelude_operand(&mut self, t: LocalId) -> Operand {
        let ty = self.locals[t.0].ty;
        if self.locals[t.0].counted {
            let copy = self.temp(ty);
            self.push(Statement::Assign {
                dest: Some(copy),
                value: Rvalue::Copy(whole(t)),
            });
            Operand::Move(copy)
        } else {
            Operand::Read(whole(t))
        }
    }

    /// Whether `e` is a constant, an immutable local with no later move, or a move-only place
    /// read. Such arguments need no prelude temporary before a `MutCall`.
    fn is_simple_call_arg(&self, e: &Expr, later_has_move: bool) -> bool {
        if matches!(
            e.kind,
            ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::Bool(_)
                | ExprKind::Char(_)
                | ExprKind::Str(_)
                | ExprKind::None
                | ExprKind::Unit
        ) {
            return true;
        }
        if let ExprKind::Local(id) = e.kind
            && !self.declared[id.0].mutable
            && !later_has_move
        {
            return true;
        }
        self.is_move_only_place_read(e)
    }

    /// Whether `e` reads a move-only value directly from a local place.
    fn is_move_only_place_read(&self, e: &Expr) -> bool {
        if !e.ty.is_move_only(
            |id| self.program.structs[id.0].move_only,
            |id| self.program.enums[id.0].move_only,
        ) {
            return false;
        }
        let mut cur = e;
        loop {
            if matches!(cur.kind, ExprKind::Local(_)) {
                return true;
            }
            if let ExprKind::StructField { base, .. } | ExprKind::Index { base, .. } = &cur.kind {
                cur = base;
            } else {
                return false;
            }
        }
    }

    fn mut_call(
        &mut self,
        call: &Expr,
        muts: &[tir::MutArg],
        back: &Block,
        apart: &[tir::ApartTest],
        dest: Option<LocalId>,
    ) -> Lowered {
        let prelude_mark = self.scope.len();
        let Some(prelude_temps) = self.eval_mut_call_prelude(call, muts, None) else {
            self.scope.truncate(prelude_mark);
            return None;
        };
        let (ExprKind::Call { args, .. }
        | ExprKind::DynCall { args, .. }
        | ExprKind::CallValue { args, .. }) = &call.kind
        else {
            panic!(
                "the call of a `mut` argument should be a call of a function, through a table, or of a function value"
            );
        };
        let take_flags = self.mut_take_flags(muts, None);
        let active_apart: Vec<&tir::ApartTest> = apart
            .iter()
            .filter(|test| take_flags[test.first] && take_flags[test.second])
            .collect();
        if !take_flags.iter().any(|&t| t) || active_apart.is_empty() {
            let res = self.mut_call_body(call, args, &prelude_temps, muts, back, &take_flags, dest);
            if self.current.is_some() {
                self.release_scope(prelude_mark);
            }
            self.scope.truncate(prelude_mark);
            return res;
        }
        let cond = self.apart_test(&active_apart, call.span);
        let dest = valued(call.ty).then(|| dest.unwrap_or_else(|| self.temp(call.ty)));
        let test_block = self.here();
        let (take_block, copy_block) = (self.new_block(), self.new_block());
        self.terminate(Terminator::Branch {
            cond: Operand::Read(whole(cond)),
            then: take_block,
            else_: copy_block,
        });
        let mut join = None;
        self.current = Some(take_block);
        if self
            .mut_call_body(call, args, &prelude_temps, muts, back, &take_flags, dest)
            .is_some()
        {
            let to = *join.get_or_insert_with(|| self.new_block());
            self.goto(to);
        }
        let no_take = self.no_take_flags(muts);
        self.current = Some(copy_block);
        if self
            .mut_call_body(call, args, &prelude_temps, muts, back, &no_take, dest)
            .is_some()
        {
            let to = *join.get_or_insert_with(|| self.new_block());
            self.goto(to);
        }
        // Reset scopes of TIR locals lowered on both edges to `test_block` so it dominates both.
        for m in muts {
            self.locals[m.temp.0].scope = test_block;
        }
        reset_block_let_scopes(&mut self.locals, back, test_block);
        self.current = join;
        if self.current.is_some() {
            self.release_scope(prelude_mark);
        }
        self.scope.truncate(prelude_mark);
        join.map(|_| dest)
    }

    /// Emits straight-line `&&` of `||` of `!=` tests for `apart` and returns the `bool` local.
    fn apart_test(&mut self, apart: &[&tir::ApartTest], span: Span) -> LocalId {
        let mut combined: Option<LocalId> = None;
        for entry in apart {
            let mut clause: Option<LocalId> = None;
            for (lhs, rhs) in &entry.pairs {
                let lhs = self
                    .leaf(lhs)
                    .expect("the checker should bind each index in `apart` to a leaf");
                let rhs = self
                    .leaf(rhs)
                    .expect("the checker should bind each index in `apart` to a leaf");
                let ne = self
                    .assign(
                        Type::BOOL,
                        None,
                        Rvalue::Equal {
                            negated: true,
                            lhs,
                            rhs,
                            calls: false,
                            none: None,
                        },
                    )
                    .expect("a boolean comparison should produce a local");
                clause = Some(match clause {
                    None => ne,
                    Some(prev) => self
                        .assign(
                            Type::BOOL,
                            None,
                            Rvalue::Binary {
                                op: tir::BinaryOp::Or,
                                lhs: Operand::Read(whole(prev)),
                                rhs: Operand::Read(whole(ne)),
                                span,
                            },
                        )
                        .expect("a boolean or should produce a local"),
                });
            }
            let clause = clause.expect("an `apart` entry should hold at least one index pair");
            combined = Some(match combined {
                None => clause,
                Some(prev) => self
                    .assign(
                        Type::BOOL,
                        None,
                        Rvalue::Binary {
                            op: tir::BinaryOp::And,
                            lhs: Operand::Read(whole(prev)),
                            rhs: Operand::Read(whole(clause)),
                            span,
                        },
                    )
                    .expect("a boolean and should produce a local"),
            });
        }
        combined.expect("`apart_test` should be called only when `apart` is non-empty")
    }

    /// Lowers one edge of a `MutCall`, taking each part whose entry in `take_flags` is true.
    #[expect(
        clippy::too_many_arguments,
        reason = "the call, prelude temps, mut arguments, take flags, and destination stay together"
    )]
    fn mut_call_body(
        &mut self,
        call: &Expr,
        args: &[Expr],
        prelude_temps: &CallPrelude,
        muts: &[tir::MutArg],
        back: &Block,
        take_flags: &[bool],
        dest: Option<LocalId>,
    ) -> Lowered {
        let take = take_flags.iter().any(|&t| t);
        let mut walked = Vec::new();
        if take {
            walked.reserve(muts.len());
            for (m, &take_part) in muts.iter().zip(take_flags) {
                if take_part {
                    let (root, steps) = self.taken_place(&m.read);
                    walked.push(Some(self.walk(root, &steps, false)));
                } else {
                    self.copy_in_part(m)?;
                    walked.push(None);
                }
            }
            for (m, place) in muts.iter().zip(&walked) {
                if let Some(place) = place {
                    self.locals[m.temp.0].scope = self.here();
                    debug_assert!(
                        valued(self.locals[m.temp.0].ty),
                        "a taken `mut` argument should hold a value"
                    );
                    self.push(Statement::Take {
                        dest: m.temp,
                        place: place.clone(),
                    });
                }
            }
        } else {
            for m in muts {
                self.copy_in_part(m)?;
            }
        }
        // No temporary joins the scope: no exit comes between a copy-in and its store-back, and a
        // call in the branch of an `&&` has no block of its own to release in.
        let value = self.call_with_prelude(call, prelude_temps, dest)?;
        // The temporaries stand in the arguments in the order of `muts`: one pass finds them.
        let mut rest = muts.iter().peekable();
        for (index, arg) in args.iter().enumerate() {
            #[cfg(test)]
            OUT_STEPS.set(OUT_STEPS.get() + 1);
            // A `unit` temporary holds no value, so no final value comes back into it.
            if let Some(m) = rest.next_if(|m| local_of(arg) == Some(m.temp))
                && valued(self.locals[m.temp.0].ty)
            {
                self.push(Statement::Assign {
                    dest: Some(m.temp),
                    value: Rvalue::Out { index },
                });
            }
        }
        assert!(
            rest.next().is_none(),
            "each `mut` argument of the call should be its temporary, in order"
        );
        if take {
            for (m, place) in muts.iter().zip(&walked) {
                if let Some(place) = place {
                    let ty = self.locals[m.temp.0].ty;
                    let op = if ty.is_trimmable() {
                        let trimmed = self.assign(ty, None, Rvalue::Trim(self.owned(m.temp)));
                        self.owned(trimmed.expect("a trimmed value should have a value"))
                    } else {
                        self.owned(m.temp)
                    };
                    self.push(Statement::Store {
                        place: place.clone(),
                        value: op,
                        reuse: None,
                    });
                }
            }
            debug_assert_eq!(
                back.stmts.len(),
                muts.len(),
                "the store-back should hold one statement per part"
            );
            for (place, stmt) in walked.iter().zip(&back.stmts) {
                if place.is_none() {
                    self.stmt(stmt)?;
                }
            }
        } else {
            self.block(back, None)?;
        }
        // A store-back that its index test skipped leaves the temporary owned: the lost write. The
        // kept objects live until here.
        for (i, m) in muts.iter().enumerate().rev() {
            if (!take || walked[i].is_none()) && self.locals[m.temp.0].counted {
                self.push(Statement::ScopeRelease(m.temp));
            }
        }
        Some(value)
    }

    /// Releases `local`, a temporary that owns its value, when there is one.
    fn release(&mut self, local: Option<LocalId>) {
        if let Some(local) = local {
            self.push(Statement::Release(local));
        }
    }

    /// Releases a value nobody keeps: a counted one.
    fn discard(&mut self, value: Option<LocalId>) {
        if let Some(local) = value.filter(|local| self.locals[local.0].counted) {
            self.push(Statement::Release(local));
        }
    }

    /// Scope-releases the locals above `mark`, or ends the borrowed ones, newest first, without
    /// popping them.
    fn release_scope(&mut self, mark: usize) {
        for i in (mark..self.scope.len()).rev() {
            let (local, borrowed) = self.scope[i];
            self.push(if borrowed {
                Statement::End(local)
            } else {
                Statement::ScopeRelease(local)
            });
        }
    }

    /// The statements of `block`, then its value into `dest`, then the scope releases of the
    /// locals it declared.
    fn block(&mut self, block: &Block, dest: Option<LocalId>) -> Lowered {
        let mark = self.scope.len();
        let value = self.block_body(block, dest);
        if value.is_some() {
            self.release_scope(mark);
        }
        self.scope.truncate(mark);
        value
    }

    fn block_body(&mut self, block: &Block, dest: Option<LocalId>) -> Lowered {
        for stmt in &block.stmts {
            self.stmt(stmt)?;
        }
        match &block.value {
            Some(value) => self.into(value, dest),
            None => Some(None),
        }
    }

    fn stmt(&mut self, stmt: &Stmt) -> Option<()> {
        match stmt {
            Stmt::Let { local, init } => {
                self.locals[local.0].scope = self.here();
                let dest = valued(self.locals[local.0].ty).then_some(*local);
                self.into(init, dest)?;
                if self.tracks_scope(*local) {
                    self.scope.push((*local, false));
                }
            }
            Stmt::Assign {
                place: Place::Local(local),
                value,
                ..
            } => {
                // The new value first, then the release of the old one.
                if self.locals[local.0].counted {
                    let value = self.temp_of(value)?;
                    if self.tracks_scope(*local) {
                        self.push(Statement::ScopeRelease(*local));
                    }
                    self.push(Statement::Assign {
                        dest: Some(*local),
                        value: Rvalue::Use(Operand::Move(value)),
                    });
                } else {
                    let value = self.operand(value)?;
                    self.push(Statement::Assign {
                        dest: Some(*local),
                        value: Rvalue::Use(value),
                    });
                }
            }
            Stmt::Assign {
                place: place @ (Place::Index { .. } | Place::StructField { .. } | Place::Some(_)),
                value,
                cover,
                ..
            } => self.element_write(place, value, cover)?,
            Stmt::Append {
                place,
                value,
                cover,
            } => self.append(place, value, cover)?,
            Stmt::Push {
                place,
                value,
                span,
                cover,
            } => self.array_push(place, value, *span, cover)?,
            Stmt::Compound {
                place,
                op,
                value,
                span,
                cover,
            } => self.compound(place, *op, value, *span, cover)?,
            Stmt::LetElse {
                scrutinee,
                test,
                else_block,
                cover,
            } => self.let_else(scrutinee, test, else_block, cover.as_deref())?,
            Stmt::ForArray {
                item,
                iterable,
                body,
                span,
                cover,
            } => self.for_array(*item, iterable, body, *span, cover.as_deref())?,
            Stmt::Expr(e) => {
                let value = self.into(e, None)?;
                self.discard(value);
            }
        }
        Some(())
    }

    /// The value of `e`, which the checker gives one, in a new temporary. A `unit` expression
    /// lowers to no local, so its `()` goes into a new one.
    fn temp_of(&mut self, e: &Expr) -> Option<LocalId> {
        let value = self.into(e, None)?;
        Some(value.unwrap_or_else(|| self.unit_temp(e.ty)))
    }

    /// A new temporary that holds `()`, for an expression of type `ty` that lowered to no local.
    fn unit_temp(&mut self, ty: Type) -> LocalId {
        assert_eq!(
            ty,
            Type::UNIT,
            "an expression that lowers to no local should be a `unit`"
        );
        let temp = self.temp(Type::UNIT);
        self.push(Statement::Assign {
            dest: Some(temp),
            value: Rvalue::Use(Operand::Const(Const::Unit)),
        });
        temp
    }

    /// `e` as an operand: a constant, a read of a source local, an in-place read of a projected
    /// move-only place, or a temporary.
    fn operand(&mut self, e: &Expr) -> Option<Operand> {
        if let Some(leaf) = self.leaf(e) {
            return Some(leaf);
        }
        if self.is_projected_move_only_place_read(e) {
            let (place, temp) = self.path(e)?;
            debug_assert!(
                temp.is_none(),
                "a move-only place read should borrow its root in place"
            );
            return Some(Operand::Read(place));
        }
        let value = self.temp_of(e)?;
        Some(self.owned(value))
    }

    /// Whether `e` is a projected (`StructField`, `Index`) move-only place read.
    fn is_projected_move_only_place_read(&self, e: &Expr) -> bool {
        matches!(
            e.kind,
            ExprKind::StructField { .. } | ExprKind::Index { .. }
        ) && self.is_move_only_place_read(e)
    }

    /// `e` as an operand that is placed inside another value, at a trim point: when its type is
    /// an array or a string, or one inside `?`, it goes through a `trim` first. The `trim` reads
    /// the value where it stands, so a later operand cannot change what it reads. A string
    /// literal, or a `Some` of one, skips `trim`. Its block is static and never copies, so
    /// lowering avoids emitting trim IR for literals.
    fn placed(&mut self, e: &Expr) -> Option<Operand> {
        let op = self.operand(e)?;
        if !e.ty.is_trimmable() || is_string_literal(e) {
            return Some(op);
        }
        let trimmed = self.assign(e.ty, None, Rvalue::Trim(op));
        Some(self.owned(trimmed.expect("a trimmed value should have a value")))
    }

    /// `e` as an operand when it is a constant or a read of a source local.
    fn leaf(&self, e: &Expr) -> Option<Operand> {
        constant(e, |ty| self.counted(ty))
            .map(Operand::Const)
            .or_else(|| local_of(e).map(|local| self.read(local)))
    }

    /// Pins each index operand in `place`'s projections against `later`.
    fn pin_place(&mut self, place: &mut MirPlace, later: &[&Expr]) {
        for projection in &mut place.projections {
            if let Projection::Index { index, .. } = projection {
                let prev = std::mem::replace(index, Operand::Const(Const::Unit));
                *index = self.pinned(prev, later);
            }
        }
    }

    /// `op`, an operand of a statement whose later operands are `later`. When `op` is a `Use`,
    /// `Guarded`, or uncounted whole `Read` and `later` mentions its local, `pinned` reads `op`
    /// into a temporary now. Projected reads and whole counted `Read` operands stay in place, and
    /// `pin_place` pins their index operands against `later`.
    fn pinned(&mut self, mut op: Operand, later: &[&Expr]) -> Operand {
        let local = match &mut op {
            Operand::Use(local) | Operand::Guarded(local) => *local,
            Operand::Read(place)
                if !place.projections.is_empty() || self.locals[place.local.0].counted =>
            {
                debug_assert!(
                    !place.projections.is_empty() || self.locals[place.local.0].move_only,
                    "a whole counted `Operand::Read` reaching `pinned` should be move-only"
                );
                self.pin_place(place, later);
                return op;
            }
            Operand::Read(place) => place.local,
            Operand::Const(_) | Operand::Move(_) => return op,
        };
        if !self.mentions.within(local, later) {
            return op;
        }
        let ty = self.locals[local.0].ty;
        let temp = self.assign(ty, None, Rvalue::Use(op));
        self.owned(temp.expect("a local read as an operand should have a value"))
    }

    /// The operands of one statement, in order, each pinned against the ones after it.
    fn operands(&mut self, es: &[&Expr]) -> Option<Vec<Operand>> {
        let track = es.iter().any(|e| e.exits());
        let mark = self.scope.len();
        let mut ops = Vec::with_capacity(es.len());
        for (i, e) in es.iter().enumerate() {
            let Some(op) = self.operand(e) else {
                if track {
                    self.scope.truncate(mark);
                }
                return None;
            };
            let op = self.pinned(op, &es[i + 1..]);
            if track
                && let Operand::Move(t) = op
                && self.tracks_scope(t)
            {
                self.scope.push((t, false));
            }
            ops.push(op);
        }
        if track {
            self.scope.truncate(mark);
        }
        Some(ops)
    }

    /// `operands` for the values placed by a statement that is a trim point: each goes through
    /// `placed`.
    fn placed_operands(&mut self, es: &[&Expr]) -> Option<Vec<Operand>> {
        let track = es.iter().any(|e| e.exits());
        let mark = self.scope.len();
        let mut ops = Vec::with_capacity(es.len());
        for (i, e) in es.iter().enumerate() {
            let Some(op) = self.placed(e) else {
                if track {
                    self.scope.truncate(mark);
                }
                return None;
            };
            let op = self.pinned(op, &es[i + 1..]);
            if track
                && let Operand::Move(t) = op
                && self.tracks_scope(t)
            {
                self.scope.push((t, false));
            }
            ops.push(op);
        }
        if track {
            self.scope.truncate(mark);
        }
        Some(ops)
    }

    /// The operands of a statement that reads them without consuming them. A counted one is
    /// read into a temporary that owns it, which the caller releases after the statement, as
    /// codegen releases these operands today; a borrowed binding is read in place.
    fn borrowed_one(
        &mut self,
        e: &Expr,
        later: &[&Expr],
        track: bool,
        mark: usize,
    ) -> Option<(Operand, Option<LocalId>)> {
        if !self.counted(e.ty) {
            let Some(op) = self.operand(e) else {
                if track {
                    self.scope.truncate(mark);
                }
                return None;
            };
            let op = self.pinned(op, later);
            Some((op, None))
        } else if self.is_move_only_place_read(e) {
            let Some((place, temp)) = self.path(e) else {
                if track {
                    self.scope.truncate(mark);
                }
                return None;
            };
            debug_assert!(
                temp.is_none(),
                "a move-only place read should borrow its root in place"
            );
            Some((self.pinned(Operand::Read(place), later), None))
        } else if let Some(local) = local_of(e).filter(|&local| self.is_guarded(local)) {
            Some((Operand::Read(whole(local)), None))
        } else {
            let Some(temp) = self.temp_of(e) else {
                if track {
                    self.scope.truncate(mark);
                }
                return None;
            };
            if track && self.tracks_scope(temp) {
                self.scope.push((temp, false));
            }
            Some((Operand::Read(whole(temp)), Some(temp)))
        }
    }

    fn borrowed(&mut self, es: &[&Expr]) -> Option<(Vec<Operand>, Vec<LocalId>)> {
        let track = es.iter().any(|e| e.exits());
        let mark = self.scope.len();
        let (mut ops, mut temps) = (Vec::with_capacity(es.len()), Vec::new());
        for (i, e) in es.iter().enumerate() {
            let (op, temp) = self.borrowed_one(e, &es[i + 1..], track, mark)?;
            ops.push(op);
            temps.extend(temp);
        }
        if track {
            self.scope.truncate(mark);
        }
        Some((ops, temps))
    }

    /// The operands of an interpolation, and the temporaries that own its counted parts. The
    /// caller releases the temporaries after the statement. An interpolation writes its parts
    /// into a new string and keeps none of them. So a part is read as `print` reads its operand,
    /// with one more rule: a part that is a whole source local is a borrow site, read in place
    /// at the statement. A later part could change what the local holds (see `pinned`). So when
    /// a later part mentions the local other than as a whole read, the part is read into a
    /// temporary now. An uncounted part is pinned against the later parts, as for any statement.
    fn interpolation_parts(&mut self, es: &[&Expr]) -> Option<(Vec<Operand>, Vec<LocalId>)> {
        // For each part, the whole reads of its local among the later parts: one backward pass.
        let mut later_reads: FxHashMap<LocalId, usize> = FxHashMap::default();
        let mut reads_after = vec![0; es.len()];
        for (i, e) in es.iter().enumerate().rev() {
            if let Some(local) = local_of(e) {
                let reads = later_reads.entry(local).or_default();
                reads_after[i] = *reads;
                *reads += 1;
            }
        }
        let track = es.iter().any(|e| e.exits());
        let mark = self.scope.len();
        let (mut ops, mut temps) = (Vec::with_capacity(es.len()), Vec::new());
        for (i, e) in es.iter().enumerate() {
            let later = &es[i + 1..];
            if !self.counted(e.ty) {
                let Some(op) = self.operand(e) else {
                    if track {
                        self.scope.truncate(mark);
                    }
                    return None;
                };
                let op = self.pinned(op, later);
                ops.push(op);
                continue;
            }
            let bare = local_of(e)
                .filter(|&local| !self.is_guarded(local))
                .filter(|&local| self.mentions.count_within(local, later) == reads_after[i]);
            if let Some(local) = bare {
                ops.push(Operand::Read(MirPlace {
                    borrow: true,
                    ..whole(local)
                }));
                continue;
            }
            let Some((mut op, mut owned)) = self.borrowed(&[e]) else {
                if track {
                    self.scope.truncate(mark);
                }
                return None;
            };
            if track {
                for &t in &owned {
                    if self.tracks_scope(t) {
                        self.scope.push((t, false));
                    }
                }
            }
            ops.append(&mut op);
            temps.append(&mut owned);
        }
        if track {
            self.scope.truncate(mark);
        }
        Some((ops, temps))
    }

    /// The place a read at a borrow position starts from. When `borrow` holds, a source local
    /// is read in place, as a borrow site when it is counted. A struct field is then a projection
    /// of its base's place (`path`), so no field is copied on the way. Any other base is
    /// evaluated into a temporary that owns it, which the caller releases after the read. So
    /// without `borrow`, a struct field is read before what follows can replace it.
    fn base(&mut self, base: &Expr, borrow: bool) -> Option<(MirPlace, Option<LocalId>)> {
        if borrow && let ExprKind::StructField { base: inner, index } = &base.kind {
            let (mut place, temp) = self.path(inner)?;
            self.push_field(&mut place, inner.ty, *index);
            return Some((place, temp));
        }
        if borrow && self.is_move_only(base.ty) && matches!(base.kind, ExprKind::Index { .. }) {
            return self.path(base);
        }
        if borrow && let Some(local) = local_of(base) {
            if !self.locals[local.0].counted {
                return Some((whole(local), None));
            }
            let place = MirPlace {
                borrow: true,
                guard: self.is_guarded(local),
                ..whole(local)
            };
            return Some((place, None));
        }
        let temp = self.temp_of(base)?;
        Some((whole(temp), Some(temp)))
    }

    /// `base` with `borrow` for the base of a struct field. A class field or an element is a
    /// projection of its own base's place, as a read of it is. So the struct inside is not copied.
    /// An element borrows its base only when its index runs no code that can write the base.
    fn path(&mut self, e: &Expr) -> Option<(MirPlace, Option<LocalId>)> {
        match &e.kind {
            ExprKind::Index { base, index } => {
                let borrow_base = leaves_locals(index) || self.is_move_only(base.ty);
                let (mut place, temp) = self.base(base, borrow_base)?;
                let mark = self.scope.len();
                if let Some(t) = temp
                    && self.tracks_scope(t)
                {
                    self.scope.push((t, false));
                }
                if !leaves_locals(index) && self.is_move_only(base.ty) {
                    self.pin_place(&mut place, &[index]);
                }
                let at = self.operand(index);
                self.scope.truncate(mark);
                let at = at?;
                place.projections.push(Projection::Index {
                    index: at,
                    span: index.span,
                });
                Some((place, temp))
            }
            _ => self.base(e, true),
        }
    }

    /// A field or element read of `place` into `dest`: a move-out from a temporary move-only
    /// base, a copy of a counted copyable value, or a read of an uncounted one. Then the release
    /// of the base's temporary.
    fn read_place(
        &mut self,
        ty: Type,
        place: MirPlace,
        base: Option<LocalId>,
        dest: Option<LocalId>,
    ) -> Option<LocalId> {
        if self.counted(ty) && self.is_move_only(ty) {
            debug_assert!(
                base.is_some() || self.locals[place.local.0].name.is_none(),
                "a counted move-only read from a live local should borrow in place"
            );
            let out = dest.unwrap_or_else(|| self.temp(ty));
            self.push(Statement::MoveOut {
                dest: out,
                place: MirPlace {
                    borrow: false,
                    guard: false,
                    ..place
                },
            });
            self.release(base);
            return Some(out);
        }
        let value = if self.counted(ty) {
            Rvalue::Copy(place)
        } else {
            Rvalue::Use(Operand::Read(place))
        };
        let dest = self.assign(ty, dest, value);
        self.release(base);
        dest
    }

    /// A statement that reads `base` in place when it is a source local (B2, B3, B6), or
    /// evaluates it into a temporary released after.
    fn borrowing(
        &mut self,
        e: &Expr,
        base: &Expr,
        dest: Option<LocalId>,
        rvalue: impl FnOnce(Operand) -> Rvalue,
    ) -> Lowered {
        let (place, temp) = self.base(base, true)?;
        let dest = self.assign(e.ty, dest, rvalue(Operand::Read(place)));
        self.release(temp);
        Some(dest)
    }

    /// The value of `e` into `dest`, or into a new temporary when `dest` is `None`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the lowering reads in one place"
    )]
    fn into(&mut self, e: &Expr, dest: Option<LocalId>) -> Lowered {
        let value = match &e.kind {
            // A `unit` has no value to hold, as a call that returns `unit` has none. A read of a
            // `unit` local has nothing to read.
            ExprKind::Unit => return Some(None),
            ExprKind::Local(_) if e.ty == Type::UNIT => return Some(None),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::None
            | ExprKind::Local(_) => Rvalue::Use(
                self.leaf(e)
                    .expect("a constant or a local should be a leaf operand"),
            ),
            ExprKind::Str(text) => Rvalue::CopyStr(Arc::clone(text)),
            ExprKind::Call { func, args, .. } => {
                let is_move_self = self.program.functions[func.0].owner.is_some()
                    && self.program.functions[func.0].is_move_param(0);
                let call_args = if is_move_self && args.first().is_some_and(is_place_expr) {
                    let prep = self.prepare_move_self_receiver(&args[0], &args[1..])?;
                    let mut ops = Vec::with_capacity(args.len());
                    ops.push(Operand::Const(Const::Unit));
                    let rest_ops = self.operands(&args[1..].iter().collect::<Vec<_>>())?;
                    ops.extend(rest_ops);
                    ops[0] = self.finish_move_self_receiver(prep, &args[0], &args[1..])?;
                    ops
                } else {
                    self.operands(&args.iter().collect::<Vec<_>>())?
                };
                Rvalue::Call {
                    func: *func,
                    args: call_args,
                    borrowed: vec![false; args.len()],
                    span: e.span,
                    quiet: false,
                }
            }
            ExprKind::FuncRef { func, .. } => Rvalue::FuncRef {
                func: *func,
                span: e.span,
            },
            ExprKind::CallValue {
                callee,
                args,
                modes,
            } => {
                let track = args.iter().any(Expr::exits);
                let mark = self.scope.len();
                let temp = self.temp_of(callee)?;
                if track && self.tracks_scope(temp) {
                    self.scope.push((temp, false));
                }
                let callee_op = Operand::Read(whole(temp));
                let mut temps = vec![temp];
                let mut call_args = Vec::with_capacity(args.len());
                let mut failed = false;
                for (i, (arg, &mode)) in args.iter().zip(modes).enumerate() {
                    let later: Vec<&Expr> = args[i + 1..].iter().collect();
                    let next = if mode == tir::DynArgMode::MoveOnlyRead {
                        self.borrowed_one(arg, &later, track, mark)
                            .map(|(op, temp)| {
                                temps.extend(temp);
                                op
                            })
                    } else {
                        self.operand(arg).map(|op| self.pinned(op, &later))
                    };
                    let Some(op) = next else {
                        failed = true;
                        break;
                    };
                    if track
                        && let Operand::Move(t) = op
                        && self.tracks_scope(t)
                    {
                        self.scope.push((t, false));
                    }
                    call_args.push(op);
                }
                if track {
                    self.scope.truncate(mark);
                }
                if failed {
                    return None;
                }
                let out = self.assign(
                    e.ty,
                    dest,
                    Rvalue::CallValue {
                        callee: callee_op,
                        args: call_args,
                        modes: modes.clone(),
                    },
                );
                for temp in temps {
                    self.release(Some(temp));
                }
                return Some(out);
            }
            ExprKind::InterfaceCall { .. } => {
                panic!("mono should replace every interface call")
            }
            ExprKind::ToAny(operand) => Rvalue::ToAny(self.placed(operand)?),
            ExprKind::DynCall {
                interface,
                iargs,
                method,
                args,
                modes,
            } => {
                // The receiver is consumed when `modes[0]` is `Mut`, so `out 0` restores the
                // updated `any` value; otherwise it is read in place. `MoveOnlyRead` arguments
                // are read in place too; other arguments are consumed.
                let (receiver, rest) = args
                    .split_first()
                    .expect("a call through a table should have a receiver");
                let (mut operands, mut temps) = if modes.first() == Some(&tir::DynArgMode::Mut) {
                    (self.operands(&[receiver])?, Vec::new())
                } else {
                    self.borrowed(&[receiver])?
                };
                let track = rest.iter().any(Expr::exits);
                let mark = self.scope.len();
                if track {
                    if let Some(Operand::Move(t)) = operands.first()
                        && self.tracks_scope(*t)
                    {
                        self.scope.push((*t, false));
                    }
                    for &t in &temps {
                        if self.tracks_scope(t) {
                            self.scope.push((t, false));
                        }
                    }
                }
                let mut rest_ops = Vec::with_capacity(rest.len());
                let mut failed = false;
                for (i, (arg, &mode)) in rest.iter().zip(&modes[1..]).enumerate() {
                    let later: Vec<&Expr> = rest[i + 1..].iter().collect();
                    let next = if mode == tir::DynArgMode::MoveOnlyRead {
                        self.borrowed_one(arg, &later, track, mark)
                            .map(|(op, temp)| {
                                temps.extend(temp);
                                op
                            })
                    } else {
                        self.operand(arg).map(|op| self.pinned(op, &later))
                    };
                    let Some(op) = next else {
                        failed = true;
                        break;
                    };
                    if track
                        && let Operand::Move(t) = op
                        && self.tracks_scope(t)
                    {
                        self.scope.push((t, false));
                    }
                    rest_ops.push(op);
                }
                if track {
                    self.scope.truncate(mark);
                }
                if failed {
                    return None;
                }
                operands.extend(rest_ops);
                let dest = self.assign(
                    e.ty,
                    dest,
                    Rvalue::DynCall {
                        interface: *interface,
                        iargs: *iargs,
                        method: *method,
                        args: operands,
                        modes: modes.clone(),
                    },
                );
                for temp in temps {
                    self.release(Some(temp));
                }
                return Some(dest);
            }
            ExprKind::Struct { id, args } => {
                let operands = self.placed_operands(&args.iter().collect::<Vec<_>>())?;
                let program = self.program;
                self.count_built_fields(&program.structs[id.0].fields, args);
                Rvalue::Struct {
                    id: *id,
                    reuse: vec![None; operands.len()],
                    args: operands,
                }
            }
            ExprKind::StructField { .. } => {
                let (place, temp) = self.base(e, true)?;
                return Some(self.read_place(e.ty, place, temp, dest));
            }
            ExprKind::Variant { id, variant, args } => {
                let operands = self.placed_operands(&args.iter().collect::<Vec<_>>())?;
                let program = self.program;
                self.count_built_fields(&program.enums[id.0].variants[*variant].fields, args);
                Rvalue::Variant {
                    id: *id,
                    variant: *variant,
                    reuse: vec![None; operands.len()],
                    args: operands,
                }
            }
            ExprKind::Wrap(operand) => Rvalue::Wrap(self.operand(operand)?),
            ExprKind::Convert { operand, wrapping } => Rvalue::Convert {
                operand: self.operand(operand)?,
                wrapping: *wrapping,
            },
            ExprKind::Print { stream, operand } => {
                let printed = operand.ty;
                let (ops, temps) = self.borrowed(&[operand])?;
                let [operand] = <[Operand; 1]>::try_from(ops)
                    .expect("`borrowed` should give one operand for each expression");
                let calls = self.calls_display(printed);
                self.assign(
                    e.ty,
                    None,
                    Rvalue::Print {
                        stream: *stream,
                        operand,
                        calls,
                    },
                );
                for temp in temps {
                    self.release(Some(temp));
                }
                return Some(None);
            }
            ExprKind::Dbg { at, text, operand } => {
                // The operand runs once, into the result; the statement reads it in place.
                let value = self.into(operand, dest)?;
                let value = value.unwrap_or_else(|| self.unit_temp(operand.ty));
                let calls = self.calls_dbg(operand.ty);
                self.assign(
                    Type::UNIT,
                    None,
                    Rvalue::Dbg {
                        at: *at,
                        text: Arc::clone(text),
                        operand: Operand::Read(whole(value)),
                        calls,
                    },
                );
                // A `unit` lowers to no local, as everywhere else.
                return Some(valued(e.ty).then_some(value));
            }
            ExprKind::Panic(message) => {
                let message = self.operand(message)?;
                self.terminate(Terminator::Panic {
                    message,
                    span: e.span,
                });
                return None;
            }
            ExprKind::Assert {
                at,
                text,
                kind,
                message,
            } => {
                return self.assert_expr(*at, text, kind, message.as_deref());
            }
            ExprKind::ReadLine => Rvalue::ReadLine,
            ExprKind::TypeName(_) => unreachable!("mono should fold TypeName"),
            ExprKind::ArrayLit(elements) => {
                Rvalue::ArrayLit(self.placed_operands(&elements.iter().collect::<Vec<_>>())?)
            }
            ExprKind::ArrayFill { value, len } => {
                let ops = self.placed_operands(&[value, len])?;
                let [value_op, len_op] = <[Operand; 2]>::try_from(ops)
                    .expect("`placed_operands` should give one operand for each expression");
                Rvalue::ArrayFill {
                    value: value_op,
                    len: len_op,
                    span: len.span,
                }
            }
            ExprKind::Slice {
                base,
                start,
                end,
                inclusive,
                safe,
                span,
            } => {
                // The base, then the bounds, each pinned against the ones after it: a bound
                // that assigns the base's local does not change the value that is sliced.
                let parts: Vec<&Expr> = once(&**base)
                    .chain(start.iter().chain(end).map(|bound| &**bound))
                    .collect();
                let mut ops = self.operands(&parts)?.into_iter();
                let base = ops.next().expect("a slice should have a base");
                let start = start.as_ref().and_then(|_| ops.next());
                let end = end.as_ref().and_then(|_| ops.next());
                Rvalue::Slice {
                    base,
                    start,
                    end,
                    inclusive: *inclusive,
                    safe: *safe,
                    span: *span,
                }
            }
            ExprKind::Index { .. } => {
                let (place, temp) = self.path(e)?;
                return Some(self.read_place(e.ty, place, temp, dest));
            }
            ExprKind::Len(base) => {
                if let ExprKind::Words(string) = &base.kind {
                    return self.borrowing(e, string, dest, Rvalue::LenWords);
                }
                return self.borrowing(e, base, dest, Rvalue::Len);
            }
            ExprKind::Chars(base) => return self.borrowing(e, base, dest, Rvalue::Chars),
            ExprKind::Bytes(base) => return self.borrowing(e, base, dest, Rvalue::Bytes),
            ExprKind::ToBytes { value, endian } => Rvalue::ToBytes {
                value: self.operand(value)?,
                endian: *endian,
            },
            ExprKind::FromBytes {
                bytes,
                target,
                endian,
            } => {
                let (target, endian) = (*target, *endian);
                return self.borrowing(e, bytes, dest, |op| Rvalue::FromBytes {
                    bytes: op,
                    target,
                    endian,
                });
            }
            ExprKind::Words(base) => return self.borrowing(e, base, dest, Rvalue::Words),
            ExprKind::FromChars(base) => return self.borrowing(e, base, dest, Rvalue::FromChars),
            ExprKind::Math { op, operands } => Rvalue::Math {
                op: *op,
                operands: self.operands(&operands.iter().collect::<Vec<_>>())?,
            },
            ExprKind::Unary { op, operand } => Rvalue::Unary {
                op: *op,
                operand: self.operand(operand)?,
                span: e.span,
            },
            ExprKind::Move { operand } => {
                return self.move_expr(operand, e.ty, dest);
            }
            ExprKind::Pop { place, span } => {
                return self.array_pop(place, e.ty, dest, *span).map(Some);
            }
            ExprKind::Binary {
                op,
                lhs,
                rhs,
                cover,
            } => match op {
                tir::BinaryOp::And => {
                    return self.short_circuit(true, lhs, rhs, cover.as_deref(), dest);
                }
                tir::BinaryOp::Or => {
                    return self.short_circuit(false, lhs, rhs, cover.as_deref(), dest);
                }
                tir::BinaryOp::Add
                | tir::BinaryOp::AddUnchecked
                | tir::BinaryOp::Sub
                | tir::BinaryOp::Mul
                | tir::BinaryOp::Div
                | tir::BinaryOp::Rem
                | tir::BinaryOp::BitAnd
                | tir::BinaryOp::BitOr
                | tir::BinaryOp::BitXor
                | tir::BinaryOp::Shl
                | tir::BinaryOp::ShlUnchecked
                | tir::BinaryOp::Shr
                | tir::BinaryOp::ShrUnchecked
                | tir::BinaryOp::ShrZero
                | tir::BinaryOp::ShrZeroUnchecked => {
                    let [lhs, rhs] = self.pair(lhs, rhs)?;
                    Rvalue::Binary {
                        op: *op,
                        lhs,
                        rhs,
                        span: e.span,
                    }
                }
            },
            ExprKind::Interpolate { parts, formats } => {
                let calls = parts.iter().any(|part| self.calls_display(part.ty));
                let (parts, temps) = self.interpolation_parts(&parts.iter().collect::<Vec<_>>())?;
                let value = Rvalue::Interpolate {
                    parts,
                    formats: formats.clone(),
                    calls,
                };
                let dest = self.assign(e.ty, dest, value);
                for temp in temps {
                    self.release(Some(temp));
                }
                return Some(dest);
            }
            ExprKind::Concat { lhs, rhs } => {
                let [lhs, rhs] = self.pair(lhs, rhs)?;
                Rvalue::Concat { lhs, rhs }
            }
            ExprKind::Compare {
                operands,
                ops,
                cover,
            } => return self.compare(operands, ops, cover, dest),
            ExprKind::Equal { negated, lhs, rhs } => {
                let negated = *negated;
                // `x == None` tests presence and calls nothing.
                let none = if matches!(rhs.kind, ExprKind::None) {
                    Some(Side::Rhs)
                } else if matches!(lhs.kind, ExprKind::None) {
                    Some(Side::Lhs)
                } else {
                    None
                };
                let calls = none.is_none() && self.calls_eq(lhs.ty);
                return self.borrowed_pair(e.ty, lhs, rhs, dest, |lhs, rhs| Rvalue::Equal {
                    negated,
                    lhs,
                    rhs,
                    calls,
                    none,
                });
            }
            ExprKind::If {
                cond,
                then_block,
                else_block,
                cover,
            } => {
                let cond = self.operand(cond)?;
                return self.branches(
                    |then, else_| Terminator::Branch { cond, then, else_ },
                    None,
                    then_block,
                    else_block.as_deref(),
                    cover.as_deref(),
                    e.ty,
                    dest,
                );
            }
            ExprKind::IfSome {
                bind,
                scrutinee,
                then_block,
                else_block,
                cover,
                ..
            } => {
                return self.if_some(
                    *bind,
                    scrutinee,
                    then_block,
                    else_block.as_deref(),
                    cover.as_deref(),
                    e.ty,
                    dest,
                );
            }
            ExprKind::Match {
                scrutinee,
                temp,
                arms,
                cover,
                ..
            } => return self.match_expr(scrutinee, *temp, arms, cover.as_deref(), e.ty, dest),
            ExprKind::Loop { body, .. } => return self.loop_expr(body, e.ty, dest),
            ExprKind::Break { depth, value } => {
                let at = self.jump_target(*depth);
                // A value that never completes leaves no edge to the exit.
                if let Some(value) = value {
                    let dest = self.frames[at].dest;
                    self.into(value, dest)?;
                }
                let frame = &self.frames[at];
                let (exit, mark, guards) = (frame.exit, frame.mark, frame.guards);
                let exit = exit.unwrap_or_else(|| self.new_block());
                self.frames[at].exit = Some(exit);
                self.end_guards(guards);
                self.release_scope(mark);
                self.goto(exit);
                return None;
            }
            ExprKind::Continue { depth } => {
                let frame = &self.frames[self.jump_target(*depth)];
                let (header, mark, guards) = (frame.header, frame.mark, frame.guards);
                self.end_guards(guards);
                self.release_scope(mark);
                self.goto(header);
                return None;
            }
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => self.into(value, None)?.map(|value| self.owned(value)),
                    None => None,
                };
                self.end_guards(0);
                self.set_outs();
                self.release_scope(0);
                self.terminate(Terminator::Return(value));
                return None;
            }
            ExprKind::Block(block) => return self.block(block, dest),
            ExprKind::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                if let Some(safe) = safe {
                    return self.safe_mut_call(call, muts, back, apart, safe, e.ty, dest);
                }
                return self.mut_call(call, muts, back, apart, dest);
            }
        };
        Some(self.assign(e.ty, dest, value))
    }

    /// Two operands of one statement, in order.
    fn pair(&mut self, lhs: &Expr, rhs: &Expr) -> Option<[Operand; 2]> {
        let ops = self.operands(&[lhs, rhs])?;
        Some(
            <[Operand; 2]>::try_from(ops)
                .expect("`operands` should give one operand for each expression"),
        )
    }

    /// A statement that reads two operands without consuming them, then the releases of their
    /// temporaries.
    fn borrowed_pair(
        &mut self,
        ty: Type,
        lhs: &Expr,
        rhs: &Expr,
        dest: Option<LocalId>,
        rvalue: impl FnOnce(Operand, Operand) -> Rvalue,
    ) -> Lowered {
        let (ops, temps) = self.borrowed(&[lhs, rhs])?;
        let [lhs, rhs] = <[Operand; 2]>::try_from(ops)
            .expect("`borrowed` should give one operand for each expression");
        let dest = self.assign(ty, dest, rvalue(lhs, rhs));
        for temp in temps {
            self.release(Some(temp));
        }
        Some(dest)
    }

    /// Emits `Statement::Cover(id)` only in `Verify` mode when an ID was assigned.
    fn cover(&mut self, id: Option<u32>) {
        if self.verify
            && let Some(id) = id
        {
            self.push(Statement::Cover(id));
        }
    }

    /// `lhs && rhs` (`and`) or `lhs || rhs`: `rhs` runs only when `lhs` does not decide the
    /// result. Both go to a fresh `bool` temporary, which no operand mentions.
    fn short_circuit(
        &mut self,
        and: bool,
        lhs: &Expr,
        rhs: &Expr,
        cover: Option<&tir::BranchCover>,
        dest: Option<LocalId>,
    ) -> Lowered {
        let result = self.temp(Type::BOOL);
        self.into(lhs, Some(result))?;
        let (rhs_block, join) = (self.new_block(), self.new_block());
        let sc_id = if self.verify {
            cover.and_then(|c| c.else_id)
        } else {
            None
        };
        let sc_block = sc_id.map_or(join, |_| self.new_block());
        let (then, else_) = if and {
            (rhs_block, sc_block)
        } else {
            (sc_block, rhs_block)
        };
        self.terminate(Terminator::Branch {
            cond: Operand::Read(whole(result)),
            then,
            else_,
        });
        if let Some(id) = sc_id {
            self.current = Some(sc_block);
            self.push(Statement::Cover(id));
            self.goto(join);
        }
        self.current = Some(rhs_block);
        self.cover(cover.and_then(|c| c.then_id));
        if self.into(rhs, Some(result)).is_some() {
            self.goto(join);
        }
        self.current = Some(join);
        match dest {
            Some(dest) => Some(self.assign(
                Type::BOOL,
                Some(dest),
                Rvalue::Use(Operand::Read(whole(result))),
            )),
            None => Some(Some(result)),
        }
    }

    /// Lowers `assert(cond)` or `assert(cond, message)` with a cold failure block and lazy
    /// message evaluation.
    fn assert_expr(
        &mut self,
        at: Span,
        text: &Arc<str>,
        kind: &tir::AssertKind,
        message: Option<&Expr>,
    ) -> Lowered {
        let mark = self.scope.len();
        let (cond, sides) = match kind {
            tir::AssertKind::Bool(cond_expr) => {
                let cond = self.operand(cond_expr)?;
                (cond, None)
            }
            tir::AssertKind::Compare {
                op,
                dispatch,
                lhs,
                rhs,
            } => {
                let l = self
                    .into(lhs, None)?
                    .unwrap_or_else(|| self.unit_temp(lhs.ty));
                if self.locals[l.0].counted {
                    self.scope.push((l, false));
                }
                let Some(r_opt) = self.into(rhs, None) else {
                    self.scope.truncate(mark);
                    return None;
                };
                let r = r_opt.unwrap_or_else(|| self.unit_temp(rhs.ty));
                if self.locals[r.0].counted {
                    self.scope.push((r, false));
                }
                let cond_local = self.eval_assert_compare(*op, *dispatch, lhs.ty, l, r, at);
                (
                    Operand::Read(whole(cond_local)),
                    Some((Operand::Read(whole(l)), Operand::Read(whole(r)))),
                )
            }
        };
        let ok_bb = self.new_block();
        let fail_bb = self.new_block();
        if self.verify {
            self.push(Statement::RecordAssert);
        }
        self.terminate(Terminator::Branch {
            cond,
            then: ok_bb,
            else_: fail_bb,
        });
        self.current = Some(fail_bb);
        let msg = match message {
            Some(msg) => self.operand(msg).map(Some),
            None => Some(None),
        };
        if let Some(msg) = msg {
            self.terminate(Terminator::AssertPanic {
                at,
                text: Arc::clone(text),
                message: msg,
                sides,
            });
        }
        self.current = Some(ok_bb);
        self.release_scope(mark);
        self.scope.truncate(mark);
        Some(None)
    }

    /// Evaluates a 2-operand comparison inside `assert` from already-bound temporaries `l` and
    /// `r`, leaving both owned for the cold failure block and hot-path drop.
    fn eval_assert_compare(
        &mut self,
        op: tir::AssertCompareOp,
        dispatch: tir::AssertCompareDispatch,
        ty: Type,
        l: LocalId,
        r: LocalId,
        at: Span,
    ) -> LocalId {
        let cond = self.temp(Type::BOOL);
        match dispatch {
            tir::AssertCompareDispatch::NonePresence {
                negated,
                none_on_left,
            } => {
                self.push(Statement::Assign {
                    dest: Some(cond),
                    value: Rvalue::Equal {
                        negated,
                        lhs: Operand::Read(whole(l)),
                        rhs: Operand::Read(whole(r)),
                        calls: false,
                        none: Some(if none_on_left { Side::Lhs } else { Side::Rhs }),
                    },
                });
            }
            tir::AssertCompareDispatch::Generated => {
                let value = match op {
                    tir::AssertCompareOp::Eq | tir::AssertCompareOp::Ne => Rvalue::Equal {
                        negated: op == tir::AssertCompareOp::Ne,
                        lhs: Operand::Read(whole(l)),
                        rhs: Operand::Read(whole(r)),
                        calls: self.calls_eq(ty),
                        none: None,
                    },
                    tir::AssertCompareOp::Lt
                    | tir::AssertCompareOp::Le
                    | tir::AssertCompareOp::Gt
                    | tir::AssertCompareOp::Ge => Rvalue::Compare {
                        op: match op {
                            tir::AssertCompareOp::Lt => CompareOp::Lt,
                            tir::AssertCompareOp::Le => CompareOp::Le,
                            tir::AssertCompareOp::Gt => CompareOp::Gt,
                            tir::AssertCompareOp::Ge => CompareOp::Ge,
                            tir::AssertCompareOp::Eq | tir::AssertCompareOp::Ne => {
                                unreachable!("equality ops should take the arm above")
                            }
                        },
                        lhs: Operand::Read(whole(l)),
                        rhs: Operand::Read(whole(r)),
                    },
                };
                self.push(Statement::Assign {
                    dest: Some(cond),
                    value,
                });
            }
            tir::AssertCompareDispatch::Method { func, .. } => {
                let (first, second, negate) = match op {
                    tir::AssertCompareOp::Eq | tir::AssertCompareOp::Lt => (l, r, false),
                    tir::AssertCompareOp::Ne | tir::AssertCompareOp::Ge => (l, r, true),
                    tir::AssertCompareOp::Gt => (r, l, false),
                    tir::AssertCompareOp::Le => (r, l, true),
                };
                let args = vec![self.read(first), self.read(second)];
                let call_dest = if negate { self.temp(Type::BOOL) } else { cond };
                self.push(Statement::Assign {
                    dest: Some(call_dest),
                    value: Rvalue::Call {
                        func,
                        args,
                        span: at,
                        quiet: false,
                        borrowed: vec![false; 2],
                    },
                });
                if negate {
                    self.push(Statement::Assign {
                        dest: Some(cond),
                        value: Rvalue::Unary {
                            op: tir::UnaryOp::Not,
                            operand: Operand::Read(whole(call_dest)),
                            span: at,
                        },
                    });
                }
            }
        }
        cond
    }

    /// Lowers a comparison chain left to right; a link that fails skips the rest. Two strings
    /// compare as borrowed operands.
    fn compare(
        &mut self,
        operands: &[Expr],
        ops: &[CompareOp],
        cover: &[tir::BranchCover],
        dest: Option<LocalId>,
    ) -> Lowered {
        if operands[0].ty == Type::STRING {
            let ([lhs, rhs], [op]) = (operands, ops) else {
                panic!("the checker should split a comparison chain of strings into pairs")
            };
            let op = *op;
            return self.borrowed_pair(Type::BOOL, lhs, rhs, dest, |lhs, rhs| Rvalue::Compare {
                op,
                lhs,
                rhs,
            });
        }
        let es: Vec<&Expr> = operands.iter().collect();
        let result = dest.unwrap_or_else(|| self.temp(Type::BOOL));
        let first = self.operand(es[0])?;
        let mut lhs = self.pinned(first, &es[1..]);
        let mut join = None;
        for (i, op) in ops.iter().enumerate() {
            let next = self.operand(es[i + 1])?;
            let rhs = self.pinned(next, &es[i + 2..]);
            self.push(Statement::Assign {
                dest: Some(result),
                value: Rvalue::Compare {
                    op: *op,
                    lhs,
                    rhs: rhs.clone(),
                },
            });
            if i + 1 < ops.len() {
                let next = self.new_block();
                let end = *join.get_or_insert_with(|| self.new_block());
                let step_cover = cover.get(i);
                let sc_id = if self.verify {
                    step_cover.and_then(|c| c.else_id)
                } else {
                    None
                };
                let sc_block = sc_id.map_or(end, |_| self.new_block());
                self.terminate(Terminator::Branch {
                    cond: Operand::Read(whole(result)),
                    then: next,
                    else_: sc_block,
                });
                if let Some(id) = sc_id {
                    self.current = Some(sc_block);
                    self.push(Statement::Cover(id));
                    self.goto(end);
                }
                self.current = Some(next);
                self.cover(step_cover.and_then(|c| c.then_id));
            }
            lhs = rhs;
        }
        if let Some(end) = join {
            self.goto(end);
            self.current = Some(end);
        }
        Some(Some(result))
    }

    /// Lowers `if` and `if let` branches into `dest` and a shared `join` block that exists only
    /// when an edge reaches it. Each `else` block that holds only an `if` iterates here, so every
    /// branch shares one `join` block and one `dest`. An `else` block with statements or an
    /// `else if let` stays on `self.arm` so its own scope and borrowed-optional `End` guard stay
    /// intact. Without a final `else`, the false edge jumps straight to `join` (or through a
    /// coverage block in `Verify` mode). When `bind` is present, it binds the unwrapped payload at
    /// the start of the `then` block; its third flag marks a borrowed optional, which borrows the
    /// payload through the `then` block.
    #[expect(
        clippy::too_many_arguments,
        reason = "adds optional coverage metadata beside existing branch lowering inputs"
    )]
    fn branches(
        &mut self,
        term: impl FnOnce(BlockId, BlockId) -> Terminator,
        bind: Option<(LocalId, LocalId, bool)>,
        then_block: &Block,
        else_block: Option<&Block>,
        cover: Option<&tir::BranchCover>,
        ty: Type,
        dest: Option<LocalId>,
    ) -> Lowered {
        let dest = valued(ty).then(|| dest.unwrap_or_else(|| self.temp(ty)));
        let (then, else_) = (self.new_block(), self.new_block());
        self.terminate(term(then, else_));
        let mut join = if else_block.is_none() {
            if self.verify
                && let Some(else_id) = cover.and_then(|c| c.else_id)
            {
                let shared = self.new_block();
                self.current = Some(else_);
                self.push(Statement::Cover(else_id));
                self.goto(shared);
                Some(shared)
            } else {
                Some(else_)
            }
        } else {
            None
        };
        self.current = Some(then);
        self.cover(cover.and_then(|c| c.then_id));
        let mark = self.scope.len();
        if let Some((bind, optional, borrowed)) = bind {
            self.bind_payload(bind, optional, borrowed);
        }
        self.arm(mark, then_block, dest, &mut join);
        if let Some((bind, _, true)) = bind {
            self.guarded[bind.0] = false;
        }
        let mut next_else = else_block;
        let mut current_else = else_;
        let mut current_cover = cover;
        while let Some(block) = next_else {
            self.current = Some(current_else);
            self.cover(current_cover.and_then(|c| c.else_id));
            if block.stmts.is_empty()
                && let Some(expr) = &block.value
                && let ExprKind::If {
                    cond,
                    then_block,
                    else_block,
                    cover: inner_cover,
                } = &expr.kind
            {
                let Some(cond) = self.operand(cond) else {
                    break;
                };
                let then = self.new_block();
                let inner_else_id = if self.verify && else_block.is_none() {
                    inner_cover.as_deref().and_then(|c| c.else_id)
                } else {
                    None
                };
                let else_ = match (else_block, inner_else_id) {
                    (Some(_), _) | (None, Some(_)) => self.new_block(),
                    (None, None) => *join.get_or_insert_with(|| self.new_block()),
                };
                self.terminate(Terminator::Branch { cond, then, else_ });
                self.current = Some(then);
                self.cover(inner_cover.as_deref().and_then(|c| c.then_id));
                self.arm(self.scope.len(), then_block, dest, &mut join);
                if let Some(id) = inner_else_id {
                    self.current = Some(else_);
                    self.push(Statement::Cover(id));
                    let shared = *join.get_or_insert_with(|| self.new_block());
                    self.goto(shared);
                }
                next_else = else_block.as_deref();
                current_else = else_;
                current_cover = inner_cover.as_deref();
                continue;
            }
            self.arm(self.scope.len(), block, dest, &mut join);
            break;
        }
        self.current = join;
        join.map(|_| dest)
    }

    /// One block of an `if` or a `match`: its value into `dest`, or discarded when there is
    /// none, then the scope releases of the locals above `mark` that the block did not declare,
    /// the bindings of its arm, then a jump to the join, made on the first jump. The locals
    /// above `mark` leave the scope stack.
    fn arm(
        &mut self,
        mark: usize,
        block: &Block,
        dest: Option<LocalId>,
        join: &mut Option<BlockId>,
    ) {
        #[cfg(test)]
        ARM_STEPS.set(ARM_STEPS.get() + 1);
        if let Some(value) = self.block(block, dest) {
            if dest.is_none() {
                self.discard(value);
            }
            self.release_scope(mark);
            let to = *join.get_or_insert_with(|| self.new_block());
            self.goto(to);
        }
        self.scope.truncate(mark);
    }

    /// The index in `frames` of the loop `depth` loops out from the innermost one.
    fn jump_target(&self, depth: usize) -> usize {
        self.frames
            .len()
            .checked_sub(depth + 1)
            .expect("the checker should reject a jump outside a loop")
    }

    /// `loop`: the current block enters the header, the body runs and jumps back to it, and
    /// Lowers `for item in iterable { body }` over an array to a counted loop.
    #[expect(
        clippy::too_many_lines,
        reason = "lowers counted array loop in place without cloning body"
    )]
    fn for_array(
        &mut self,
        item: LocalId,
        iterable: &Expr,
        body: &Block,
        span: Span,
        cover: Option<&tir::LoopCover>,
    ) -> Option<()> {
        let is_move_only_place = self.is_move_only(iterable.ty) && is_place_expr(iterable);
        let pinned_iterable = if is_move_only_place {
            Some(self.pin_place_for_loop(iterable)?)
        } else {
            None
        };
        let is_fixed = if is_move_only_place {
            true
        } else {
            let mut cur = iterable;
            loop {
                if let ExprKind::Local(id) = &cur.kind {
                    break !self.declared[id.0].mutable;
                } else if let ExprKind::StructField { base, .. } = &cur.kind {
                    cur = base;
                } else {
                    break false;
                }
            }
        };
        let array_mark = self.scope.len();
        let array_temp = if is_fixed {
            None
        } else {
            let arr = self.temp(iterable.ty);
            self.locals[arr.0].scope = self.here();
            self.into(iterable, Some(arr))?;
            if self.tracks_scope(arr) {
                self.scope.push((arr, false));
            }
            Some(arr)
        };
        let temp_expr;
        let array_ref = match array_temp {
            Some(arr) => {
                temp_expr = Expr::new(ExprKind::Local(arr), iterable.ty, iterable.span);
                &temp_expr
            }
            None => iterable,
        };
        let len_local = self.temp(Type::I64);
        let (len_op, len_temps) = if let Some(ref place) = pinned_iterable {
            (Operand::Read(place.clone()), Vec::new())
        } else if let Some(arr) = array_temp {
            (Operand::Read(whole(arr)), Vec::new())
        } else {
            let (len_ops, len_temps) = self.borrowed(&[array_ref])?;
            let op = len_ops
                .into_iter()
                .next()
                .expect("`borrowed` should return one operand per expression");
            (op, len_temps)
        };
        self.push(Statement::Assign {
            dest: Some(len_local),
            value: Rvalue::Len(len_op),
        });
        for temp in len_temps {
            self.release(Some(temp));
        }
        let counter = self.temp(Type::I64);
        self.push(Statement::Assign {
            dest: Some(counter),
            value: Rvalue::Use(Operand::Const(Const::Int(0, Type::I64))),
        });
        let pre_header = self.here();
        let header = self.new_block();
        self.goto(header);
        self.current = Some(header);
        let loop_index = self.loops.len();
        self.loops.push(Loop {
            pre_header,
            header,
            blocks: Vec::new(),
        });
        let cond = self.temp(Type::BOOL);
        self.push(Statement::Assign {
            dest: Some(cond),
            value: Rvalue::Compare {
                op: CompareOp::Lt,
                lhs: Operand::Read(whole(counter)),
                rhs: Operand::Read(whole(len_local)),
            },
        });
        let then_block = self.new_block();
        let exit_block = self.new_block();
        let exit_id = if self.verify {
            cover.and_then(|c| c.exit_id)
        } else {
            None
        };
        let else_target = if let Some(id) = exit_id {
            let exhausted = self.new_block();
            self.terminate(Terminator::Branch {
                cond: Operand::Read(whole(cond)),
                then: then_block,
                else_: exhausted,
            });
            self.current = Some(exhausted);
            self.push(Statement::Cover(id));
            self.goto(exit_block);
            Some(exhausted)
        } else {
            self.terminate(Terminator::Branch {
                cond: Operand::Read(whole(cond)),
                then: then_block,
                else_: exit_block,
            });
            None
        };
        self.frames.push(Frame {
            header,
            exit: Some(exit_block),
            mark: self.scope.len(),
            guards: self.guard.len(),
            dest: None,
        });
        self.current = Some(then_block);
        self.cover(cover.and_then(|c| c.body_id));
        let item_mark = self.scope.len();
        let item_ty = self.locals[item.0].ty;
        let item_move_only = self.is_move_only(item_ty);
        self.locals[item.0].scope = self.here();
        if item_move_only {
            let mut place = if let Some(place) = pinned_iterable {
                place
            } else {
                let (place, temp) = self.path(array_ref)?;
                debug_assert!(
                    temp.is_none(),
                    "a move-only `for` iterable should be a local or a fixed temporary"
                );
                place
            };
            place.projections.push(Projection::Index {
                index: Operand::Read(whole(counter)),
                span,
            });
            if valued(item_ty) {
                if self.locals[item.0].counted {
                    self.owners.insert(item, place.local);
                    self.guarded[item.0] = true;
                    self.push(Statement::Assign {
                        dest: Some(item),
                        value: Rvalue::Borrow(place),
                    });
                    self.scope.push((item, true));
                } else {
                    self.push(Statement::Assign {
                        dest: Some(item),
                        value: Rvalue::Use(Operand::Read(place)),
                    });
                }
            }
        } else {
            let item_expr = Expr::new(
                ExprKind::Index {
                    base: Box::new(array_ref.clone()),
                    index: Box::new(Expr::new(ExprKind::Local(counter), Type::I64, span)),
                },
                item_ty,
                span,
            );
            let item_dest = valued(item_ty).then_some(item);
            self.into(&item_expr, item_dest)?;
        }
        self.push(Statement::Assign {
            dest: Some(counter),
            value: Rvalue::Binary {
                op: tir::BinaryOp::AddUnchecked,
                lhs: Operand::Read(whole(counter)),
                rhs: Operand::Const(Const::Int(1, Type::I64)),
                span,
            },
        });
        if let Some(value) = self.block(body, None) {
            self.discard(value);
            self.release_scope(item_mark);
            self.goto(header);
        }
        if item_move_only && self.locals[item.0].counted {
            self.guarded[item.0] = false;
        }
        self.scope.truncate(item_mark);
        let exit = self
            .frames
            .pop()
            .expect("the loop's frame should still be there")
            .exit;
        let outer_exits: Vec<BlockId> = self
            .frames
            .iter()
            .filter_map(|frame| frame.exit)
            .filter(|block| block.0 >= header.0)
            .collect();
        self.loops[loop_index].blocks = (header.0..self.blocks.len())
            .map(BlockId)
            .filter(|block| {
                Some(*block) != exit && Some(*block) != else_target && !outer_exits.contains(block)
            })
            .collect();
        self.current = exit;
        if array_temp.is_some() {
            self.release_scope(array_mark);
            self.scope.truncate(array_mark);
        }
        Some(())
    }

    /// `break` jumps to an exit block that exists only once a `break` does. A loop of type `ty`,
    /// whose `break`s write its value to `dest`, or to a fresh local.
    fn loop_expr(&mut self, body: &Block, ty: Type, dest: Option<LocalId>) -> Lowered {
        let dest = valued(ty).then(|| dest.unwrap_or_else(|| self.temp(ty)));
        let pre_header = self.here();
        let header = self.new_block();
        self.goto(header);
        self.current = Some(header);
        let index = self.loops.len();
        self.loops.push(Loop {
            pre_header,
            header,
            blocks: Vec::new(),
        });
        self.frames.push(Frame {
            header,
            exit: None,
            mark: self.scope.len(),
            guards: self.guard.len(),
            dest,
        });
        if let Some(value) = self.block(body, None) {
            self.discard(value);
            self.goto(header);
        }
        let exit = self
            .frames
            .pop()
            .expect("the loop's frame should still be there")
            .exit;
        // A labeled `break` in the body makes an outer loop's exit, which lies outside this loop.
        let outer_exits: Vec<BlockId> = self
            .frames
            .iter()
            .filter_map(|frame| frame.exit)
            .filter(|block| block.0 >= header.0)
            .collect();
        self.loops[index].blocks = (header.0..self.blocks.len())
            .map(BlockId)
            .filter(|block| Some(*block) != exit && !outer_exits.contains(block))
            .collect();
        self.current = exit;
        exit.map(|_| dest)
    }

    /// Returns the unboxed inner type when `place` addresses a boxed struct field slot.
    /// Covers `F`, `F?`, `F??`, and the leaf `Projection::Some` of a boxed `F?`.
    fn boxed_slot_inner(&self, place: &MirPlace) -> Option<Type> {
        let last = place.projections.len().checked_sub(1)?;
        let mut ty = self.locals[place.local.0].ty;
        let mut boxed_opt = false;
        for (i, proj) in place.projections.iter().enumerate() {
            match proj {
                Projection::StructField { index } => {
                    let TypeKind::Struct(id, _) = ty.kind() else {
                        return None;
                    };
                    let field = &self.program.structs[id.0].fields[*index];
                    if i == last {
                        return field.boxed.then(|| field.ty.without_optionals());
                    }
                    boxed_opt = field.boxed && matches!(field.ty.kind(), TypeKind::Optional(_));
                    ty = field.ty;
                }
                Projection::Some => {
                    let TypeKind::Optional(payload) = ty.kind() else {
                        return None;
                    };
                    let is_nested = matches!(payload.kind(), TypeKind::Optional(_));
                    if i == last {
                        return (boxed_opt && !is_nested).then_some(payload);
                    }
                    boxed_opt = boxed_opt && is_nested;
                    ty = payload;
                }
                Projection::Payload { .. } | Projection::Index { .. } | Projection::Box => {
                    boxed_opt = false;
                    ty = proj.projected(self.program, ty);
                }
            }
        }
        None
    }

    /// Stores `value` into `place`.
    /// For a counted type, takes out and releases the old value first.
    /// When replacing a boxed struct field, turns the old box into a reuse token.
    fn store(&mut self, place: MirPlace, value: Operand, ty: Type) {
        if let Some(inner_ty) = self.boxed_slot_inner(&place) {
            let tok = self.token(inner_ty);
            self.push(Statement::Take {
                dest: tok,
                place: place.clone(),
            });
            self.push(Statement::Store {
                place,
                value,
                reuse: Some(tok),
            });
            return;
        }
        if !self.counted(ty) {
            self.push(Statement::Store {
                place,
                value,
                reuse: None,
            });
            return;
        }
        let old = self.temp(ty);
        self.push(Statement::Take {
            dest: old,
            place: place.clone(),
        });
        let has_struct_field = place
            .projections
            .iter()
            .any(|p| matches!(p, Projection::StructField { .. }));
        self.push(Statement::Store {
            place,
            value,
            reuse: None,
        });
        if self.locals[old.0].counted && has_struct_field {
            self.push(Statement::ScopeRelease(old));
        } else {
            self.push(Statement::Release(old));
        }
    }

    /// The root of a written place, and its steps from the root outwards: each struct field,
    /// and each index operand, pinned against the indexes after it and `value`. A field root's
    /// base is read into a temporary, never borrowed; the caller releases it after the store.
    /// The exception is a `value` that exits (see below).
    fn written_root<'p>(
        &mut self,
        place: &'p Place,
        value: Option<&Expr>,
    ) -> Option<WrittenRoot<'p>> {
        let mut path = Vec::new();
        let mut root = place;
        while let Place::Index { base, .. } | Place::StructField { base, .. } | Place::Some(base) =
            root
        {
            path.push(root);
            root = base;
        }
        path.reverse();
        let (root, temp) = match root {
            Place::Local(local) => (whole(*local), None),
            Place::Index { .. } | Place::StructField { .. } | Place::Some(_) => {
                unreachable!("the loop above should stop at the root")
            }
        };
        let indexes: Vec<&Expr> = (path.iter())
            .filter_map(|step| match step {
                Place::Index { index, .. } => Some(index),
                _ => None,
            })
            .collect();
        let later: Vec<&Expr> = indexes.iter().copied().chain(value).collect();
        let mut steps = Vec::with_capacity(path.len());
        let mut i = 0;
        let program = self.program;
        let mut ty = (root.projections.iter()).fold(self.locals[root.local.0].ty, |ty, p| {
            p.projected(program, ty)
        });
        let mut boxed_opt = false;
        for step in path {
            steps.push(match step {
                Place::Index { index, .. } => {
                    i += 1;
                    let op = self.operand(index)?;
                    let TypeKind::Array(element) = ty.kind() else {
                        unreachable!("the checker should index only an array")
                    };
                    ty = element;
                    boxed_opt = false;
                    Step::Index(index, self.pinned(op, &later[i..]))
                }
                Place::StructField { index, .. } => {
                    let TypeKind::Struct(id, _) = ty.kind() else {
                        unreachable!("the checker should access a struct field only on a struct")
                    };
                    let field = &self.program.structs[id.0].fields[*index];
                    let boxed = field.boxed && !matches!(field.ty.kind(), TypeKind::Optional(_));
                    boxed_opt = field.boxed && matches!(field.ty.kind(), TypeKind::Optional(_));
                    ty = field.ty;
                    Step::Field(*index, boxed)
                }
                Place::Some(_) => {
                    let TypeKind::Optional(payload) = ty.kind() else {
                        unreachable!("the checker should unwrap only an optional")
                    };
                    let is_nested = matches!(payload.kind(), TypeKind::Optional(_));
                    let boxed_leaf = boxed_opt && !is_nested;
                    boxed_opt = boxed_opt && is_nested;
                    ty = payload;
                    Step::Some(boxed_leaf)
                }
                Place::Local(_) => {
                    unreachable!("the loop above should collect only indexes, fields, and `Some`s")
                }
            });
        }
        Some((root, steps, temp))
    }

    /// The projection of `step`.
    fn projection(step: &Step<'_>) -> Projection {
        match step {
            Step::Index(index, op) => Projection::Index {
                index: op.clone(),
                span: index.span,
            },
            Step::Field(index, _) => Projection::StructField { index: *index },
            Step::Some(_) => Projection::Some,
        }
    }

    /// `root` with the projection of every step, and the `Box` of each boxed field, with no
    /// statement.
    fn indexed(root: &MirPlace, steps: &[Step<'_>]) -> MirPlace {
        let mut place = root.clone();
        for step in steps {
            place.projections.push(Self::projection(step));
            if let Step::Field(_, true) = step {
                place.projections.push(Projection::Box);
            }
        }
        place
    }

    /// Walks a written place's `steps` from `root`. Emits a level-0 `Check` and `MakeUnique` when
    /// `root` is a whole local indexed first (ADR 0021). Emits one `MakeUnique` for the remaining
    /// indexes and boxed struct fields up to the last active step. Gives the written place.
    /// When `replace_last` is true, omits a trailing `Box` or active mark on the final step.
    fn walk(&mut self, root: MirPlace, steps: &[Step<'_>], replace_last: bool) -> MirPlace {
        let mut place = root;
        let (start, rest) = match steps.split_first() {
            Some((first @ Step::Index(..), rest)) if place.projections.is_empty() => {
                let array = copy_place(&place);
                place.projections.push(Self::projection(first));
                self.push(Statement::Check(copy_place(&place)));
                self.push(Statement::MakeUnique {
                    place: array,
                    start: UniqueStart::Root,
                });
                (UniqueStart::AfterRootIndex, rest)
            }
            _ => (UniqueStart::Root, steps),
        };
        let mut last_active = None;
        for (i, step) in rest.iter().enumerate() {
            let is_last = replace_last && i + 1 == rest.len();
            place.projections.push(Self::projection(step));
            match step {
                Step::Index(..) => last_active = Some(place.projections.len()),
                Step::Some(true) => {
                    if !is_last {
                        last_active = Some(place.projections.len());
                    }
                }
                Step::Field(_, true) => {
                    if !is_last {
                        place.projections.push(Projection::Box);
                        last_active = Some(place.projections.len());
                    }
                }
                Step::Field(_, false) | Step::Some(false) => {}
            }
        }
        if let Some(len) = last_active {
            self.push(Statement::MakeUnique {
                place: copy_place_prefix(&place, len),
                start,
            });
        }
        place
    }

    /// `p[i]... = value` or `p.f... = value`: a field root's base, the indexes, the value, then
    /// the write-path `walk` (`check` and `make_unique`), then the store, then the release of the
    /// base. When the place holds a `Some`, tests each `Some` before and after `value`.
    fn element_write(
        &mut self,
        place: &Place,
        value: &Expr,
        cover: &[tir::BranchCover],
    ) -> Option<()> {
        let (root, steps, temp) = self.written_root(place, Some(value))?;
        let has_some = steps.iter().any(|step| matches!(step, Step::Some(_)));
        if !has_some {
            let value_op = self.placed(value)?;
            let place = self.walk(root, &steps, true);
            self.store(place, value_op, value.ty);
            self.release(temp);
            return Some(());
        }
        let join = self.new_block();
        self.if_present_all(&root, &steps, cover, |lowering| {
            lowering.release(temp);
            lowering.goto(join);
        });
        let value_op = self.placed(value)?;
        let place = self.rewalk_optional_place(
            &root,
            &steps,
            |lowering| {
                lowering.discard_operand(&value_op);
                lowering.release(temp);
                lowering.goto(join);
            },
            true,
        );
        self.store(place, value_op, value.ty);
        self.release(temp);
        self.goto(join);
        self.current = Some(join);
        Some(())
    }

    /// `p.push(value)`, in the order of an element write. When the place holds one or more `Some`
    /// steps, tests each before `value` and again after `value`.
    fn array_push(
        &mut self,
        place: &Place,
        value: &Expr,
        at: Span,
        cover: &[tir::BranchCover],
    ) -> Option<()> {
        let (root, steps, temp) = self.written_root(place, Some(value))?;
        let has_some = steps.iter().any(|step| matches!(step, Step::Some(_)));
        if !has_some {
            let value = self.placed(value)?;
            let place = self.walk(root, &steps, false);
            self.push(Statement::Push { place, value, at });
            self.release(temp);
            return Some(());
        }
        // The test reads the element of an indexed place, so a bad index panics here, before the
        // value runs. A push of an array that is not optional runs the value first.
        let join = self.new_block();
        self.if_present_all(&root, &steps, cover, |lowering| {
            lowering.release(temp);
            lowering.goto(join);
        });
        // The checker rejects a value that never finishes (E0043), so the join stays reachable.
        let value = self.placed(value)?;
        let place = self.rewalk_optional_place(
            &root,
            &steps,
            |lowering| {
                lowering.discard_operand(&value);
                lowering.release(temp);
                lowering.goto(join);
            },
            false,
        );
        self.push(Statement::Push { place, value, at });
        self.release(temp);
        self.goto(join);
        self.current = Some(join);
        Some(())
    }

    /// `move operand`: moves a whole local into a fresh temporary (or `dest`), or emits
    /// `Statement::MoveOut` for a struct field path, making any outer copyable box unique first.
    fn move_expr(&mut self, operand: &Expr, ty: Type, dest: Option<LocalId>) -> Lowered {
        if !valued(ty) {
            return Some(None);
        }
        if let ExprKind::Local(local) = operand.kind {
            let value = if self.locals[local.0].counted {
                Rvalue::Use(Operand::Move(local))
            } else {
                Rvalue::Use(Operand::Read(whole(local)))
            };
            return Some(self.assign(ty, dest, value));
        }
        let (place, temp) = self.path(operand)?;
        debug_assert!(
            temp.is_none(),
            "a `move` operand should be rooted at a local"
        );
        if let Some(last_box) = place
            .projections
            .iter()
            .rposition(|p| matches!(p, Projection::Box))
        {
            self.push(Statement::MakeUnique {
                place: MirPlace {
                    local: place.local,
                    projections: place.projections[..=last_box].to_vec(),
                    borrow: false,
                    guard: false,
                },
                start: UniqueStart::Root,
            });
        }
        let out = dest.unwrap_or_else(|| self.temp(ty));
        self.push(Statement::MoveOut {
            dest: out,
            place: MirPlace {
                borrow: false,
                guard: false,
                ..place
            },
        });
        Some(Some(out))
    }

    /// Evaluates every index operand of a move-only place once into a fresh immutable temporary.
    fn pin_place_for_loop(&mut self, iterable: &Expr) -> Option<MirPlace> {
        let (root, steps) = collect_place_steps(iterable);
        let mut place = if self.locals[root.0].counted {
            MirPlace {
                borrow: true,
                guard: self.is_guarded(root),
                ..whole(root)
            }
        } else {
            whole(root)
        };
        for step in steps {
            match step {
                PlaceStep::Field(base_ty, index) => self.push_field(&mut place, base_ty, index),
                PlaceStep::Index(index) => {
                    let at = match self.leaf(index) {
                        Some(Operand::Const(c)) => Operand::Const(c),
                        Some(Operand::Read(p))
                            if p.projections.is_empty()
                                && p.local.0 < self.declared.len()
                                && !self.declared[p.local.0].mutable =>
                        {
                            Operand::Read(p)
                        }
                        _ => {
                            let t = self.temp(index.ty);
                            self.locals[t.0].scope = self.here();
                            self.into(index, Some(t))?;
                            Operand::Read(whole(t))
                        }
                    };
                    place.projections.push(Projection::Index {
                        index: at,
                        span: index.span,
                    });
                }
            }
        }
        Some(place)
    }

    /// Moves a value out of an already-prepared `MirPlace` (used by `move self` calls).
    fn move_self_from_place(
        &mut self,
        place: MirPlace,
        ty: Type,
        dest: Option<LocalId>,
    ) -> Option<Operand> {
        if !valued(ty) {
            return Some(Operand::Const(Const::Unit));
        }
        if place.projections.is_empty() {
            let value = if self.locals[place.local.0].counted {
                Rvalue::Use(Operand::Move(place.local))
            } else {
                Rvalue::Use(Operand::Read(whole(place.local)))
            };
            let out = self.assign(ty, dest, value)?;
            return Some(self.owned(out));
        }
        if let Some(last_box) = place
            .projections
            .iter()
            .rposition(|p| matches!(p, Projection::Box))
        {
            self.push(Statement::MakeUnique {
                place: MirPlace {
                    local: place.local,
                    projections: place.projections[..=last_box].to_vec(),
                    borrow: false,
                    guard: false,
                },
                start: UniqueStart::Root,
            });
        }
        let out = dest.unwrap_or_else(|| self.temp(ty));
        self.push(Statement::MoveOut {
            dest: out,
            place: MirPlace {
                borrow: false,
                guard: false,
                ..place
            },
        });
        Some(self.owned(out))
    }

    /// Evaluates index operands of a `move self` place receiver before `args[1..]`.
    fn prepare_move_self_receiver(
        &mut self,
        receiver: &Expr,
        later: &[Expr],
    ) -> Option<(MirPlace, Option<LocalId>)> {
        let (root, steps) = collect_place_steps(receiver);
        let mut place = if self.locals[root.0].counted {
            MirPlace {
                borrow: true,
                guard: self.is_guarded(root),
                ..whole(root)
            }
        } else {
            whole(root)
        };
        for (k, step) in steps.iter().enumerate() {
            match *step {
                PlaceStep::Field(base_ty, index) => self.push_field(&mut place, base_ty, index),
                PlaceStep::Index(index) => {
                    let mut later_refs: Vec<&Expr> = steps[k + 1..]
                        .iter()
                        .filter_map(|s| match s {
                            PlaceStep::Index(e) => Some(*e),
                            PlaceStep::Field(..) => None,
                        })
                        .collect();
                    later_refs.extend(later);
                    let at = self.operand(index)?;
                    let at = self.pinned(at, &later_refs);
                    place.projections.push(Projection::Index {
                        index: at,
                        span: index.span,
                    });
                }
            }
        }
        Some((place, None))
    }

    /// Reads, copies, or moves a `move self` place receiver after its arguments have run.
    fn finish_move_self_receiver(
        &mut self,
        (place, temp): (MirPlace, Option<LocalId>),
        receiver: &Expr,
        rest: &[Expr],
    ) -> Option<Operand> {
        if self.is_move_only(receiver.ty) {
            debug_assert!(
                temp.is_none(),
                "a move-only receiver should be rooted at a local"
            );
            return self.move_self_from_place(place, receiver.ty, None);
        }
        if place.projections.is_empty() && temp.is_none() {
            if self.locals[place.local.0].counted
                && self
                    .mentions
                    .within(place.local, &rest.iter().collect::<Vec<_>>())
            {
                let copy = self.assign(receiver.ty, None, Rvalue::Copy(whole(place.local)))?;
                return Some(self.owned(copy));
            }
            return self.operand(receiver);
        }
        let val = self.read_place(receiver.ty, place, temp, None)?;
        Some(self.owned(val))
    }

    /// `p.pop()`: removes and returns the last element of `place` as `T?`, or `None`.
    fn array_pop(
        &mut self,
        place: &Place,
        ty: Type,
        dest: Option<LocalId>,
        _span: Span,
    ) -> Option<LocalId> {
        let (root, steps, temp) = self.written_root(place, None)?;
        let place = self.walk(root, &steps, false);
        let dest = dest.unwrap_or_else(|| self.temp(ty));
        self.push(Statement::Pop { dest, place });
        self.release(temp);
        Some(dest)
    }

    /// Step 3 of a `?.` write, append, push, or `mut self` call: tests every `Step::Some`
    /// first so a `None` no-op never copies a shared array or box, then walks `steps` once.
    fn rewalk_optional_place(
        &mut self,
        root: &MirPlace,
        steps: &[Step<'_>],
        on_none: impl FnMut(&mut Self),
        replace_last: bool,
    ) -> MirPlace {
        self.if_present_all(root, steps, &[], on_none);
        self.walk(root.clone(), steps, replace_last)
    }

    /// Ends the block with a test of every `Step::Some` in `steps`, outermost first. `absent`
    /// lowers each branch where an optional holds none, which must leave its block.
    fn if_present_all(
        &mut self,
        root: &MirPlace,
        steps: &[Step<'_>],
        cover: &[tir::BranchCover],
        mut absent: impl FnMut(&mut Self),
    ) {
        let Some(last_some) = steps.iter().rposition(|step| matches!(step, Step::Some(_))) else {
            return;
        };
        let mut place = copy_place(root);
        let mut nested = false;
        let mut some_count = 1;
        for step in &steps[..last_some] {
            if matches!(step, Step::Some(_)) {
                nested = true;
                some_count += 1;
            }
            place.projections.push(Self::projection(step));
            if let Step::Field(_, true) = step {
                place.projections.push(Projection::Box);
            }
        }
        let mut cover: Vec<(u32, u32)> = if self.verify {
            cover
                .iter()
                .filter_map(|c| Some((c.else_id?, c.then_id?)))
                .collect()
        } else {
            Vec::new()
        };
        debug_assert!(
            cover.is_empty() || cover.len() == some_count,
            "optional-chain coverage entries should match `Step::Some` count"
        );
        let (some, none) = (self.new_block(), self.new_block());
        let (term, single) = if nested {
            (
                Terminator::TestPresentChain {
                    place,
                    some,
                    none,
                    cover,
                },
                None,
            )
        } else {
            (Terminator::TestPresent { place, some, none }, cover.pop())
        };
        self.terminate(term);
        self.current = Some(none);
        self.cover(single.map(|(absent_id, _)| absent_id));
        absent(self);
        self.current = Some(some);
        self.cover(single.map(|(_, present_id)| present_id));
    }

    /// Releases the operand of a statement that does not run, when it owns a reference: a
    /// temporary does, and a read of a source local does not.
    fn discard_operand(&mut self, operand: &Operand) {
        if let Operand::Move(local) = operand {
            self.push(Statement::Release(*local));
        }
    }

    /// `p += value` on a string field or element. Copies `p`, evaluates `value`, walks `p`,
    /// releases `p`'s own reference, concatenates, stores, and releases a field root's base.
    /// When `place` holds a `Some`, tests each `Some` before reading `p` and after `value`.
    fn append(&mut self, place: &Place, value: &Expr, cover: &[tir::BranchCover]) -> Option<()> {
        let (root, steps, temp) = self.written_root(place, Some(value))?;
        let has_some = steps.iter().any(|step| matches!(step, Step::Some(_)));
        if !has_some {
            let read = Self::indexed(&root, &steps);
            let old_text = self.assign(Type::STRING, None, Rvalue::Copy(read));
            let value_op = self.operand(value)?;
            let place = self.walk(root, &steps, false);
            let old = self.temp(Type::STRING);
            self.push(Statement::Take {
                dest: old,
                place: place.clone(),
            });
            self.push(Statement::Release(old));
            let lhs = Operand::Move(old_text.expect("a string should have a value"));
            let joined = self.assign(Type::STRING, None, Rvalue::Concat { lhs, rhs: value_op });
            self.push(Statement::Store {
                place,
                value: Operand::Move(joined.expect("a string should have a value")),
                reuse: None,
            });
            self.release(temp);
            return Some(());
        }
        let join = self.new_block();
        self.if_present_all(&root, &steps, cover, |lowering| {
            lowering.release(temp);
            lowering.goto(join);
        });
        let read = Self::indexed(&root, &steps);
        let old_text = self
            .assign(Type::STRING, None, Rvalue::Copy(read))
            .expect("a string should have a value");
        let value_op = self.operand(value)?;
        let place = self.rewalk_optional_place(
            &root,
            &steps,
            |lowering| {
                lowering.push(Statement::Release(old_text));
                lowering.discard_operand(&value_op);
                lowering.release(temp);
                lowering.goto(join);
            },
            false,
        );
        let old = self.temp(Type::STRING);
        self.push(Statement::Take {
            dest: old,
            place: place.clone(),
        });
        self.push(Statement::Release(old));
        let lhs = Operand::Move(old_text);
        let joined = self.assign(Type::STRING, None, Rvalue::Concat { lhs, rhs: value_op });
        self.push(Statement::Store {
            place,
            value: Operand::Move(joined.expect("a string should have a value")),
            reuse: None,
        });
        self.release(temp);
        self.goto(join);
        self.current = Some(join);
        Some(())
    }

    /// `p op= value` where `p` contains a `Some` step: tests each `Some`, reads the old value,
    /// evaluates `value`, re-tests each `Some`, and runs `op` only when still present.
    fn compound(
        &mut self,
        place: &Place,
        op: tir::BinaryOp,
        value: &Expr,
        span: Span,
        cover: &[tir::BranchCover],
    ) -> Option<()> {
        let (root, steps, temp) = self.written_root(place, Some(value))?;
        let join = self.new_block();
        self.if_present_all(&root, &steps, cover, |lowering| {
            lowering.release(temp);
            lowering.goto(join);
        });
        let read = Self::indexed(&root, &steps);
        let elem_ty = read
            .projections
            .iter()
            .fold(self.locals[read.local.0].ty, |ty, p| {
                p.projected(self.program, ty)
            });
        debug_assert!(
            !self.counted(elem_ty),
            "arithmetic compound write should hold an uncounted type"
        );
        let old_val = self
            .assign(elem_ty, None, Rvalue::Use(Operand::Read(read)))
            .expect("a compound write place should have a value");
        let value_op = self.operand(value)?;
        let place = self.rewalk_optional_place(
            &root,
            &steps,
            |lowering| {
                lowering.discard_operand(&value_op);
                lowering.release(temp);
                lowering.goto(join);
            },
            false,
        );
        let result = self
            .assign(
                elem_ty,
                None,
                Rvalue::Binary {
                    op,
                    lhs: Operand::Read(whole(old_val)),
                    rhs: value_op,
                    span,
                },
            )
            .expect("a compound operator should produce a value");
        self.store(place, Operand::Read(whole(result)), elem_ty);
        self.release(temp);
        self.goto(join);
        self.current = Some(join);
        Some(())
    }
}

/// Whether `e` is a place rooted at a local (`Local`, `StructField`, `Index`).
fn is_place_expr(mut e: &Expr) -> bool {
    loop {
        if matches!(e.kind, ExprKind::Local(_)) {
            return true;
        }
        if let ExprKind::StructField { base, .. } | ExprKind::Index { base, .. } = &e.kind {
            e = base;
        } else {
            return false;
        }
    }
}

/// Returns the root local of a taken `mut` argument's `read` expression.
fn taken_root(mut read: &Expr) -> LocalId {
    while let ExprKind::Index { base, .. } | ExprKind::StructField { base, .. } = &read.kind {
        read = base;
    }
    if let ExprKind::Local(local) = read.kind {
        local
    } else {
        unreachable!("a taken `mut` argument should start at a local")
    }
}

/// Resets the scope of every `Stmt::Let` local inside `block` and its nested expressions to
/// `scope`.
fn reset_block_let_scopes(locals: &mut [Local], block: &Block, scope: BlockId) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { local, init } => {
                locals[local.0].scope = scope;
                reset_expr_let_scopes(locals, init, scope);
            }
            Stmt::Assign {
                place: _,
                value,
                span: _,
                cover: _,
            }
            | Stmt::Append {
                place: _,
                value,
                cover: _,
            }
            | Stmt::Push {
                place: _,
                value,
                span: _,
                cover: _,
            }
            | Stmt::Compound {
                place: _,
                op: _,
                value,
                span: _,
                cover: _,
            } => reset_expr_let_scopes(locals, value, scope),
            Stmt::LetElse {
                scrutinee,
                test: _,
                else_block,
                cover: _,
            } => {
                reset_expr_let_scopes(locals, scrutinee, scope);
                reset_block_let_scopes(locals, else_block, scope);
            }
            Stmt::ForArray {
                item,
                iterable,
                body,
                span: _,
                cover: _,
            } => {
                locals[item.0].scope = scope;
                reset_expr_let_scopes(locals, iterable, scope);
                reset_block_let_scopes(locals, body, scope);
            }
            Stmt::Expr(expr) => reset_expr_let_scopes(locals, expr, scope),
        }
    }
    if let Some(value) = &block.value {
        reset_expr_let_scopes(locals, value, scope);
    }
}

fn reset_expr_let_scopes(locals: &mut [Local], expr: &Expr, scope: BlockId) {
    match &expr.kind {
        ExprKind::If {
            cond,
            then_block,
            else_block,
            ..
        } => {
            reset_expr_let_scopes(locals, cond, scope);
            reset_block_let_scopes(locals, then_block, scope);
            if let Some(else_block) = else_block {
                reset_block_let_scopes(locals, else_block, scope);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            reset_expr_let_scopes(locals, lhs, scope);
            reset_expr_let_scopes(locals, rhs, scope);
        }
        ExprKind::Block(block) => reset_block_let_scopes(locals, block, scope),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::None
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::FuncRef { .. }
        | ExprKind::Call { .. }
        | ExprKind::CallValue { .. }
        | ExprKind::InterfaceCall { .. }
        | ExprKind::DynCall { .. }
        | ExprKind::Struct { .. }
        | ExprKind::StructField { .. }
        | ExprKind::Variant { .. }
        | ExprKind::Wrap(_)
        | ExprKind::ToAny(_)
        | ExprKind::Convert { .. }
        | ExprKind::Print { .. }
        | ExprKind::Dbg { .. }
        | ExprKind::Panic(_)
        | ExprKind::Assert { .. }
        | ExprKind::ReadLine
        | ExprKind::TypeName(_)
        | ExprKind::ArrayLit(_)
        | ExprKind::ArrayFill { .. }
        | ExprKind::Index { .. }
        | ExprKind::Slice { .. }
        | ExprKind::Len(_)
        | ExprKind::Chars(_)
        | ExprKind::Bytes(_)
        | ExprKind::ToBytes { .. }
        | ExprKind::FromBytes { .. }
        | ExprKind::Words(_)
        | ExprKind::FromChars(_)
        | ExprKind::Math { .. }
        | ExprKind::Unary { .. }
        | ExprKind::Move { .. }
        | ExprKind::Pop { .. }
        | ExprKind::Interpolate { .. }
        | ExprKind::Concat { .. }
        | ExprKind::Compare { .. }
        | ExprKind::Equal { .. }
        | ExprKind::IfSome { .. }
        | ExprKind::Match { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Break { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Return(_)
        | ExprKind::MutCall { .. } => {}
    }
}

/// Whether evaluating `expr` leaves every local as it was, so a local read before it still
/// holds the same block after it. The sibling condition of B1 and B5.
fn leaves_locals(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Local(_) => true,
        ExprKind::Unary { operand, .. }
        | ExprKind::Convert { operand, .. }
        | ExprKind::Len(operand)
        | ExprKind::StructField { base: operand, .. } => leaves_locals(operand),
        ExprKind::Struct { args, .. } => args.iter().all(leaves_locals),
        ExprKind::Binary { lhs, rhs, .. } => leaves_locals(lhs) && leaves_locals(rhs),
        ExprKind::Compare { operands, .. } => operands.iter().all(leaves_locals),
        ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Move { .. }
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::None
        | ExprKind::Unit
        | ExprKind::FuncRef { .. }
        | ExprKind::Call { .. }
        | ExprKind::CallValue { .. }
        | ExprKind::InterfaceCall { .. }
        | ExprKind::DynCall { .. }
        | ExprKind::Variant { .. }
        | ExprKind::Wrap(_)
        | ExprKind::ToAny(_)
        | ExprKind::Print { .. }
        | ExprKind::Dbg { .. }
        | ExprKind::Panic(_)
        | ExprKind::Assert { .. }
        | ExprKind::ReadLine
        | ExprKind::TypeName(_)
        | ExprKind::ArrayLit(_)
        | ExprKind::ArrayFill { .. }
        | ExprKind::Index { .. }
        | ExprKind::Slice { .. }
        | ExprKind::Chars(_)
        | ExprKind::Bytes(_)
        | ExprKind::ToBytes { .. }
        | ExprKind::FromBytes { .. }
        | ExprKind::Words(_)
        | ExprKind::FromChars(_)
        | ExprKind::Math { .. }
        | ExprKind::Interpolate { .. }
        | ExprKind::Concat { .. }
        | ExprKind::Equal { .. }
        | ExprKind::If { .. }
        | ExprKind::IfSome { .. }
        | ExprKind::Match { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Break { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Return(_)
        | ExprKind::Block(_)
        | ExprKind::MutCall { .. }
        | ExprKind::Pop { .. } => false,
    }
}

/// Each local's mentions in a function body, in the order `block_mentions` walks it, and the
/// stretch of that order each expression covers. Whether any of a run of sibling expressions
/// mentions a local is then a binary search, not a walk: the body is walked once.
pub(super) struct Mentions {
    /// The local of each mention, in walk order.
    found: Vec<usize>,
    /// Each expression's mentions: `found[start..end]`.
    spans: FxHashMap<*const Expr, (usize, usize)>,
    /// Each local's positions in `found`, ascending.
    at: Vec<Vec<usize>>,
}

impl Mentions {
    /// The mentions of `body`, whose function has `locals` locals.
    pub(super) fn of(body: &Block, locals: usize) -> Mentions {
        let mut mentions = Mentions {
            found: Vec::new(),
            spans: FxHashMap::default(),
            at: vec![Vec::new(); locals],
        };
        block_mentions(body, &mut mentions);
        for (position, &local) in mentions.found.iter().enumerate() {
            mentions.at[local].push(position);
        }
        mentions
    }

    /// Whether any of `siblings`, adjacent expressions in walk order, mentions `local`.
    fn within(&self, local: LocalId, siblings: &[&Expr]) -> bool {
        let (Some(first), Some(last)) = (siblings.first(), siblings.last()) else {
            return false;
        };
        let (start, end) = (self.span(first).0, self.span(last).1);
        // A lowering temporary is past the `tir` locals, and no expression mentions it.
        let Some(at) = self.at.get(local.0) else {
            return false;
        };
        at.get(at.partition_point(|&position| position < start))
            .is_some_and(|&position| position < end)
    }

    /// How many mentions of `local` the adjacent expressions `siblings` hold: two binary
    /// searches, as `within` does one.
    fn count_within(&self, local: LocalId, siblings: &[&Expr]) -> usize {
        let (Some(first), Some(last)) = (siblings.first(), siblings.last()) else {
            return 0;
        };
        let (start, end) = (self.span(first).0, self.span(last).1);
        // `local` is a `tir` local: an expression reads it whole, so `at` holds it.
        let at = &self.at[local.0];
        let before = |bound: usize| {
            at.partition_point(|&position| {
                #[cfg(test)]
                MENTION_PROBES.set(MENTION_PROBES.get() + 1);
                position < bound
            })
        };
        before(end) - before(start)
    }

    /// Whether `e` holds the last mention of `local` in walk order.
    fn last_in(&self, local: LocalId, e: &Expr) -> bool {
        let end = self.span(e).1;
        // A lowering temporary is past the `tir` locals, and no expression mentions it.
        self.at
            .get(local.0)
            .is_none_or(|at| at.last().is_none_or(|&position| position < end))
    }

    fn span(&self, e: &Expr) -> (usize, usize) {
        *self
            .spans
            .get(&ptr::from_ref(e))
            .expect("the walk should have reached every expression of the body")
    }

    /// Whether the body mentions `local` at all.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn mentions(&self, local: usize) -> bool {
        !self.at[local].is_empty()
    }
}

/// Adds to `found` each local that `e` reads or assigns, and those its blocks define, and
/// records the stretch of `found` that `e` covers.
fn mentions(e: &Expr, found: &mut Mentions) {
    #[cfg(test)]
    WALKED.set(WALKED.get() + 1);
    let start = found.found.len();
    expr_mentions(e, found);
    found
        .spans
        .insert(ptr::from_ref(e), (start, found.found.len()));
}

#[cfg(test)]
thread_local! {
    /// How many expressions `mentions` has walked on this thread.
    pub(super) static WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many arms of an `if`, an `if let` or a `match` lowering has lowered on this thread.
    pub(super) static ARM_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many parameters `set_outs` has read on this thread, one for each `mut` parameter at
    /// each return.
    pub(super) static SET_OUT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many arguments `mut_call` has compared with a temporary on this thread, to find the
    /// argument that each `mut` argument stands in.
    pub(super) static OUT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many guard-membership records `is_guarded` has read on this thread: one flag per
    /// question about a source local.
    pub(super) static PROBED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many reads and writes of a construction counter (`Lowering::built`) lowering has made
    /// on this thread.
    pub(super) static SEEDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times lowering has asked whether the construction or arm at hand already looked
    /// at an enum: once per boxed enum field of a construction, and once per tested box of an arm
    /// on a parameter.
    pub(super) static DEDUPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many construction counters (`Lowering::built`) the last function lowered on this
    /// thread held.
    pub(super) static COUNTERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times lowering has looked at the local that an expression reads whole
    /// (`local_of`) on this thread. Every look at the local of an interpolation part goes
    /// through it, so a scan of the other parts for each part ticks.
    pub(super) static LOCAL_OF_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many entries of `Mentions::at` the count of the mentions of a local in a run of
    /// siblings has read on this thread: each probe of its binary search.
    pub(super) static MENTION_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many projections the copies of a write path have taken (`copy_place`, from
    /// `Lowering::walk`) on this thread.
    pub(super) static PATH_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A copy of `place`, which a statement of a write path holds. In a test it counts the projections
/// that it copies (`PATH_COPIES`). Each copy in `Lowering::walk` goes through here or
/// `copy_place_prefix`, and a copy that does not is the only way around that count.
fn copy_place(place: &MirPlace) -> MirPlace {
    #[cfg(test)]
    PATH_COPIES.set(PATH_COPIES.get() + place.projections.len());
    place.clone()
}

/// A copy of the first `len` projections of `place`, for a write path's `MakeUnique`. In a test
/// it counts the projections that it copies (`PATH_COPIES`).
fn copy_place_prefix(place: &MirPlace, len: usize) -> MirPlace {
    #[cfg(test)]
    PATH_COPIES.set(PATH_COPIES.get() + len);
    MirPlace {
        local: place.local,
        projections: place.projections[..len].to_vec(),
        borrow: place.borrow,
        guard: place.guard,
    }
}

/// `mentions` of `e`'s own node and its children.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per node kind, with no `_` arm, so a new node fails the build here"
)]
fn expr_mentions(e: &Expr, found: &mut Mentions) {
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::None
        | ExprKind::Unit
        | ExprKind::ReadLine
        | ExprKind::TypeName(_)
        | ExprKind::Break { value: None, .. }
        | ExprKind::Continue { .. }
        | ExprKind::Return(None)
        | ExprKind::FuncRef { .. } => {}
        ExprKind::Local(local) => found.found.push(local.0),
        ExprKind::CallValue { callee, args, .. } => {
            mentions(callee, found);
            for arg in args {
                mentions(arg, found);
            }
        }
        ExprKind::InterfaceCall { .. } => unreachable!("mono should replace every interface call"),
        ExprKind::Call { args, .. }
        | ExprKind::DynCall { args, .. }
        | ExprKind::Struct { args, .. }
        | ExprKind::Variant { args, .. }
        | ExprKind::ArrayLit(args)
        | ExprKind::Interpolate { parts: args, .. }
        | ExprKind::Math { operands: args, .. }
        | ExprKind::Compare { operands: args, .. } => {
            for arg in args {
                mentions(arg, found);
            }
        }
        ExprKind::StructField { base: operand, .. }
        | ExprKind::Len(operand)
        | ExprKind::Chars(operand)
        | ExprKind::Bytes(operand)
        | ExprKind::ToBytes { value: operand, .. }
        | ExprKind::FromBytes { bytes: operand, .. }
        | ExprKind::Words(operand)
        | ExprKind::FromChars(operand)
        | ExprKind::Wrap(operand)
        | ExprKind::ToAny(operand)
        | ExprKind::Convert { operand, .. }
        | ExprKind::Print { operand, .. }
        | ExprKind::Dbg { operand, .. }
        | ExprKind::Unary { operand, .. }
        | ExprKind::Move { operand }
        | ExprKind::Panic(operand)
        | ExprKind::Break {
            value: Some(operand),
            ..
        }
        | ExprKind::Return(Some(operand)) => mentions(operand, found),
        ExprKind::Assert { kind, message, .. } => {
            match kind {
                tir::AssertKind::Bool(cond) => mentions(cond, found),
                tir::AssertKind::Compare { lhs, rhs, .. } => {
                    mentions(lhs, found);
                    mentions(rhs, found);
                }
            }
            if let Some(message) = message {
                mentions(message, found);
            }
        }
        ExprKind::Pop { place, .. } => place_mentions(place, found),
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Concat { lhs, rhs }
        | ExprKind::Equal { lhs, rhs, .. }
        | ExprKind::ArrayFill {
            value: lhs,
            len: rhs,
        }
        | ExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            mentions(lhs, found);
            mentions(rhs, found);
        }
        ExprKind::If {
            cond: scrutinee,
            then_block,
            else_block,
            ..
        }
        | ExprKind::IfSome {
            scrutinee,
            then_block,
            else_block,
            ..
        } => {
            mentions(scrutinee, found);
            block_mentions(then_block, found);
            if let Some(else_block) = else_block {
                block_mentions(else_block, found);
            }
        }
        ExprKind::Match {
            scrutinee, arms, ..
        } => {
            mentions(scrutinee, found);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    mentions(guard, found);
                }
                block_mentions(&arm.body, found);
            }
        }
        ExprKind::Slice {
            base, start, end, ..
        } => {
            mentions(base, found);
            for bound in start.iter().chain(end) {
                mentions(bound, found);
            }
        }
        ExprKind::Loop { body: block, .. } | ExprKind::Block(block) => block_mentions(block, found),
        ExprKind::MutCall {
            call,
            muts,
            back,
            apart,
            safe,
        } => {
            if let Some(safe) = safe {
                place_mentions(&safe.place, found);
                block_mentions(&safe.lets, found);
                if let Some(plain) = safe.plain {
                    found.found.push(plain.0);
                }
            }
            for m in muts {
                for stmt in &m.setup {
                    match stmt {
                        Stmt::Let { local, init } => {
                            found.found.push(local.0);
                            mentions(init, found);
                        }
                        Stmt::Assign { place, value, .. }
                        | Stmt::Append { place, value, .. }
                        | Stmt::Push { place, value, .. }
                        | Stmt::Compound { place, value, .. } => {
                            place_mentions(place, found);
                            mentions(value, found);
                        }
                        Stmt::LetElse {
                            scrutinee,
                            else_block,
                            ..
                        } => {
                            mentions(scrutinee, found);
                            block_mentions(else_block, found);
                        }
                        Stmt::ForArray { iterable, body, .. } => {
                            mentions(iterable, found);
                            block_mentions(body, found);
                        }
                        Stmt::Expr(e) => mentions(e, found),
                    }
                }
                found.found.push(m.temp.0);
                mentions(&m.read, found);
            }
            for test in apart {
                for (lhs, rhs) in &test.pairs {
                    mentions(lhs, found);
                    mentions(rhs, found);
                }
            }
            mentions(call, found);
            block_mentions(back, found);
        }
    }
}

/// Prelude evaluation recorded for one argument of a `MutCall`.
struct CallPrelude {
    callee: Option<LocalId>,
    args: Vec<ArgPrelude>,
}

enum ArgPrelude {
    None,
    Temp(LocalId),
    IndexTemps(Vec<Option<LocalId>>),
}

/// One projection step of a local-rooted place read.
enum PlaceStep<'e> {
    Field(Type, usize),
    Index(&'e Expr),
}

fn collect_place_steps(mut e: &Expr) -> (LocalId, Vec<PlaceStep<'_>>) {
    let mut steps = Vec::new();
    loop {
        if let ExprKind::StructField { base, index } = &e.kind {
            steps.push(PlaceStep::Field(base.ty, *index));
            e = base;
        } else if let ExprKind::Index { base, index } = &e.kind {
            steps.push(PlaceStep::Index(index));
            e = base;
        } else if let ExprKind::Local(id) = e.kind {
            steps.reverse();
            return (id, steps);
        } else {
            unreachable!("a move-only place read should start at a local");
        }
    }
}

/// Adds to `found` each local that `block` reads or assigns.
fn block_mentions(block: &Block, found: &mut Mentions) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { local, init } => {
                found.found.push(local.0);
                mentions(init, found);
            }
            Stmt::Assign { place, value, .. }
            | Stmt::Append { place, value, .. }
            | Stmt::Push { place, value, .. }
            | Stmt::Compound { place, value, .. } => {
                place_mentions(place, found);
                mentions(value, found);
            }
            Stmt::LetElse {
                scrutinee,
                else_block,
                ..
            } => {
                mentions(scrutinee, found);
                block_mentions(else_block, found);
            }
            Stmt::ForArray { iterable, body, .. } => {
                mentions(iterable, found);
                block_mentions(body, found);
            }
            Stmt::Expr(e) => mentions(e, found),
        }
    }
    if let Some(value) = &block.value {
        mentions(value, found);
    }
}

/// Adds to `found` each local that `place` names or reads.
fn place_mentions(place: &Place, found: &mut Mentions) {
    match place {
        Place::Local(local) => found.found.push(local.0),
        Place::Index { base, index } => {
            place_mentions(base, found);
            mentions(index, found);
        }
        Place::Some(base) | Place::StructField { base, .. } => place_mentions(base, found),
    }
}
