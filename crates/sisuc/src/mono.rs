//! Monomorphization: the checked program, whose generic functions, structs and enums were each
//! checked once for all their type arguments, becomes one with no type parameter left. Each list
//! of type arguments the program reaches gets its own copy of the declaration, named with its
//! arguments as a program writes them (`first<i64>`, `Stack<[string]>`, `Stack<i64>.push`,
//! `Tree<i64>`), so `mir::build` and codegen see only concrete types, and each copy is an
//! ordinary function, class or enum to them. The enums are then laid out again on their
//! concrete payloads, since an instantiation can close a cycle that no declaration has.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::mem;
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::conformance::{
    Cause, Decide, Holds, Source, Stuck, StuckChoices, any_closure, ensure_stack, find, holds,
    makes_group, normalize_noting, parts, prints_by_helper,
};
use crate::diagnostic::{Diagnostic, DiagnosticKind, InstanceLimit, UnknownForm};
use crate::lang::{self, Cx, Dispatch};
use crate::payload_limit;
use crate::source::Span;
use crate::tir::{
    Align, AnyLayout, AnyTable, Arm, AssertCompareDispatch, AssertCompareOp, AssertKind, Block,
    ChoicePlace, CompareOp, CompileMode, Conformance, Conformances, DynArgMode, Enum, EnumId, Expr,
    ExprKind, ForIterSpec, FuncId, Function, IfSomeOrigin, InterfaceId, Local, LocalId, LoopCover,
    MutArg, MutArgMode, Node, PatternKind, Place, Program, Stmt, Struct, StructId, Type, TypeArgs,
    TypeKind, head_of, layout_types, propagate_move_only,
};
use crate::types::{Head, SharedMemo, write_args_with, write_method_with, write_type};

#[cfg(test)]
thread_local! {
    /// How many programs on this thread have taken the path that instantiates nothing.
    static FAST_PATHS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many `(type, interface)` pairs the record walk has entered on this thread.
    pub(crate) static WALK_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many field or payload parts `Mono::walk` has pushed on this thread.
    pub(crate) static WALK_PART_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `Mono::output` has been entered on this thread.
    pub(crate) static OUTPUT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many tables `Mono::table` has expanded on this thread, each of an object type for an
    /// `any` type, once.
    pub(crate) static TABLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many interface entries `Mono::entries` has resolved on this thread, once for each
    /// object type and interface.
    pub(crate) static ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many interfaces `Mono::layout` has added to a closure, on this thread.
    pub(crate) static LAYOUT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// An object type, an interface and its arguments: the key of a list of table entries.
type EntryKey = (Type, InterfaceId, TypeArgs);

/// `program` with each generic function, class, struct and enum replaced by the instantiations it
/// reaches, and its structs and enums laid out again.
/// Non-generic declarations come first in order, followed by instantiations in worklist order.
/// The worklist visits non-generic class fields, struct fields, enum payloads, user functions,
/// and each instantiation. A method is
/// reached only by a call, never with its class. A function of the prelude is reached the same
/// way, by a call from a body that is in the program, so a program holds only the prelude
/// functions it uses.
///
/// A program takes a fast path that instantiates nothing and drops the prelude's items when no
/// declaration is generic, the checker recorded no use of the prelude (`Program::instantiates`),
/// and no conformance has a method of the prelude for a type outside the prelude.
///
/// The checker has accepted the program, but its probe does not follow every associated type
/// that an instance meets (`probe_associated`): the diagnostics are the E0030 of each choice that
/// an instance needs itself, or needs more steps than the limit, and then there is no program.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
#[inline(never)]
pub(crate) fn instantiate(program: Program) -> Result<Program, Vec<Diagnostic>> {
    instantiate_with_mode(program, CompileMode::Program)
}

/// `instantiate`, rooting functions according to `mode`: in `Program` mode, `@test` functions are
/// omitted; in `Test` and `Verify` modes, only `@test` functions are rooted.
// `scripts/scaling.py` reads this function's instruction count.
#[inline(never)]
pub(crate) fn instantiate_with_mode(
    mut program: Program,
    mode: CompileMode,
) -> Result<Program, Vec<Diagnostic>> {
    let prelude = program.prelude;
    let has_test = program.functions[..prelude.funcs]
        .iter()
        .any(|f| f.test.is_some());
    let generic = program.functions[..prelude.funcs]
        .iter()
        .any(|f| !f.type_params.is_empty())
        || (program.structs[..prelude.structs].iter()).any(|s| !s.type_params.is_empty())
        || (program.enums[..prelude.enums].iter()).any(|e| !e.type_params.is_empty());
    if mode == CompileMode::Program
        && program.entry.is_none()
        && !has_test
        && !generic
        && !program.instantiates
        && !prelude_method_of_outside_type(&program)
    {
        #[cfg(test)]
        FAST_PATHS.set(FAST_PATHS.get() + 1);
        program.fast_path = true;
        // Reaching a generic item records a type argument, and so does a use of any other item
        // of the prelude (see `tir::Program::instantiates`). An implicit call, such as `print`,
        // does not: codegen finds the method through the conformance. No conformance holds a
        // prelude method for a type outside the prelude (`prelude_method_of_outside_type`), so
        // the prelude's items are all templates or unused.
        program.functions.truncate(prelude.funcs);
        program.structs.truncate(prelude.structs);
        program.enums.truncate(prelude.enums);
        program.conformances.prune_above(prelude.funcs);
        // A method of a conformance block has its interface in its symbol.
        for i in 0..program.functions.len() {
            if let Some((mut name, cut)) = program.method_name(&program.functions[i]) {
                if cut {
                    name.push('#');
                    name.push_str(&i.to_string());
                }
                let f = &mut program.functions[i];
                f.name = name;
                f.method = None;
            }
        }
        if cfg!(debug_assertions) {
            assert_concrete(&program);
        }
        return Ok(program);
    }
    let program = Mono::with_limits_and_mode(program, Limits::DEFAULT, mode).run()?;
    if cfg!(debug_assertions) {
        assert_concrete(&program);
    }
    Ok(program)
}

/// Whether a conformance has a method of the prelude for a target that is not an item of the
/// prelude. An implicit call of the interface (`print`, `==`) reaches such a method with no
/// written use, so the program must keep it. The cost is one step for each conformance method.
fn prelude_method_of_outside_type(program: &Program) -> bool {
    let prelude = program.prelude;
    program.conformances.iter().any(|(_, conformance)| {
        let in_prelude = match head_of(conformance.target) {
            Some(Head::Struct(id)) => id.0 >= prelude.structs,
            Some(Head::Enum(id)) => id.0 >= prelude.enums,
            Some(Head::Array | Head::String) => true,
            Some(Head::Interface(_) | Head::Assoc(..)) | None => false,
        };
        !in_prelude
            && conformance
                .methods
                .iter()
                .any(|m| m.func().0 >= prelude.funcs)
    })
}

/// The most instances of generic items that `mono` makes for one program. An instance is one copy
/// of a generic function, class, struct or enum for one list of type arguments. A chain of generic
/// items that each use the next one twice, with different arguments, doubles the instances at each
/// step. When the count passes the limit, `mono` stops and reports E0163
/// (`docs/diagnostics/E0163.md`).
const INSTANCE_LIMIT: usize = 16_000;

/// The most distinct concrete array types reached from generic code for one program.
const ARRAY_TYPE_LIMIT: usize = 16_000;

/// The most expansion units that generic instantiation may spend for one program.
const EXPANSION_LIMIT: usize = 500_000;

/// Expansion units charged for each field of an instantiated generic class, struct or enum.
const FIELD_WEIGHT: usize = 8;

/// Extra expansion units charged for each part of a string interpolation in a generic function.
const INTERPOLATE_PART_EXTRA: usize = 3;

/// String-literal bytes per expansion unit in a generic function.
const STR_BYTES_PER_UNIT: usize = 64;

/// The three bounds enforced during monomorphization.
#[derive(Clone, Copy)]
struct Limits {
    instances: usize,
    arrays: usize,
    expansion: usize,
}

impl Limits {
    const DEFAULT: Limits = Limits {
        instances: INSTANCE_LIMIT,
        arrays: ARRAY_TYPE_LIMIT,
        expansion: EXPANSION_LIMIT,
    };
}

/// Which generic declaration owns the array types and expansion units currently being charged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GenericDecl {
    Enum(EnumId),
    Struct(StructId),
    Func(FuncId),
}

/// Per-declaration counts used to name the busiest generic item in E0163.
struct DeclCounts {
    enums: Vec<usize>,
    structs: Vec<usize>,
    functions: Vec<usize>,
}

impl DeclCounts {
    fn new(enums: usize, structs: usize, functions: usize) -> DeclCounts {
        DeclCounts {
            enums: vec![0; enums],
            structs: vec![0; structs],
            functions: vec![0; functions],
        }
    }

    fn add(&mut self, decl: GenericDecl, amount: usize) {
        let slot = match decl {
            GenericDecl::Enum(id) => &mut self.enums[id.0],
            GenericDecl::Struct(id) => &mut self.structs[id.0],
            GenericDecl::Func(id) => &mut self.functions[id.0],
        };
        *slot = slot.saturating_add(amount);
    }
}

/// An instantiation reached and given its id, whose body waits on the worklist.
enum Work {
    Function {
        id: FuncId,
        decl: FuncId,
        args: TypeArgs,
        name: String,
    },
    Enum {
        id: EnumId,
        decl: EnumId,
        args: TypeArgs,
    },
    Struct {
        id: StructId,
        decl: StructId,
        args: TypeArgs,
    },
}

/// An output enum or struct that a type holds, whose first use `Mono` records.
#[derive(Clone, Copy)]
enum Held {
    Enum(EnumId),
    Struct(StructId),
}

struct Mono {
    /// The checked program's generic functions, and the prelude's functions, at their ids; a
    /// non-generic function of the user's has moved to `functions`.
    decls: Vec<Option<Function>>,
    /// The output's id of each declaration and argument list reached, the non-generic ones with
    /// `TypeArgs::NONE`.
    function_ids: FxHashMap<(FuncId, TypeArgs), FuncId>,
    enum_ids: FxHashMap<(EnumId, TypeArgs), EnumId>,
    struct_ids: FxHashMap<(StructId, TypeArgs), StructId>,
    /// The checked program's generic enums, at their ids.
    enum_decls: Vec<Option<Enum>>,
    /// The checked program's generic structs, at their ids.
    struct_decls: Vec<Option<Struct>>,
    /// The output's type for each concrete checked type met so far, and what the type holds: the
    /// output enum or struct in it, through arrays and optionals, if any. A hit notes its use.
    types: FxHashMap<Type, (Type, Option<Held>)>,
    /// The output's functions, each `None` until the worklist instantiates it.
    functions: Vec<Option<Function>>,
    /// Whether the first parameter of each of `functions` is `mut`, known when its id is.
    first_mut: Vec<bool>,
    /// The output, without its functions until the end: its classes name types as they arrive.
    out: Program,
    /// The checked program's conformances, which resolve each interface call.
    conformances: Conformances,
    /// Where the choices that write an associated type or a type parameter are written
    /// (`Program::choice_ats`).
    choice_ats: FxHashMap<ChoicePlace, Span>,
    /// The loops and the chains that are too long that `subst` has met, with the first type found
    /// for each place. `subst` then gives a stand-in type, and no instance after the first is
    /// walked: `run` reports them.
    stuck: RefCell<StuckChoices>,
    /// The payload types of the checked program's enums, in its ids: `holds` reads them, as the
    /// output's enums name the output's ids.
    input_payloads: Vec<Vec<Type>>,
    /// What decides whether a written conformance holds for a type, in the checked program's ids.
    decide: Decide,
    /// The field types of the checked program's structs, in its ids. The record walk reads them,
    /// as `fields` of the output's structs name the output's ids.
    input_structs: Vec<Vec<Type>>,
    input_move_only_enums: Vec<bool>,
    input_move_only_structs: Vec<bool>,
    /// The `(type, interface)` pairs the record walk has entered, in the checked program's
    /// ids, mapped to whether generic accounting has already run for that pair.
    walked: FxHashMap<(Type, InterfaceId), bool>,
    /// The locals of the function whose body the worklist is lowering; operators that make
    /// temporaries add to them.
    locals: Vec<Local>,
    /// The instances to lower, each with the `user_at` of the moment that it was reached.
    work: VecDeque<(Option<Span>, Work)>,
    /// The span of the expression that `expr` lowers, `None` outside one and inside the
    /// prelude's: the place that an instance is first reached from.
    at: Option<Span>,
    /// The interfaces of the table of each checked `any` type that `output` has met, with the
    /// checked arguments: see `tir::AnyLayout`.
    layouts: FxHashMap<Type, Rc<[(InterfaceId, TypeArgs)]>>,
    /// The checked types and `any` types whose table the output holds.
    tabled: FxHashSet<(Type, Type)>,
    /// The entries of each interface for each object type, resolved once and shared by every
    /// table that holds them.
    entries: FxHashMap<EntryKey, Rc<[Option<FuncId>]>>,
    /// The first use of each output enum, in its ids: where an instance first comes from an
    /// expression. The enums of `out.enums` and this table have the same length. An instance
    /// that only a local's type or a class field reaches has none until an expression meets
    /// its type. `payload_limit` reads it for the error of an instance that is too large.
    uses: Vec<Option<Span>>,
    /// `uses` for the output structs, in their ids.
    struct_uses: Vec<Option<Span>>,
    /// The span of the last item or expression of the user's source that `mono` lowered before
    /// `failed` held: the place that E0163 points at when an item of the prelude has the most
    /// instances.
    user_at: Option<Span>,
    /// How many instances `class`, `enum_id`, `struct_id` and `function_id` have made. The
    /// non-generic items that `new` copies do not count.
    instances: usize,
    /// The count of `instances` that `run` accepts.
    limit: usize,
    /// How many distinct concrete array types generic code has reached.
    array_types: usize,
    /// The count of `array_types` that `run` accepts.
    array_limit: usize,
    /// How many expansion units generic instantiation has spent.
    expansion: usize,
    /// The count of `expansion` that `run` accepts.
    expansion_limit: usize,
    /// The generic declaration currently being instantiated or reached, if any.
    current_decl: Option<GenericDecl>,
    /// Distinct generic array types attributed to each declaration.
    decl_arrays: DeclCounts,
    /// Expansion units attributed to each declaration.
    decl_expansion: DeclCounts,
    /// Checked types already scanned by `note_generic_arrays`.
    generic_seen: FxHashSet<Type>,
    /// Shared substitution cache bounding work across generic type substitutions.
    subst_memo: SharedMemo,
    /// Cached static expansion cost of each generic function declaration.
    func_costs: Vec<Option<usize>>,
}

impl Mono {
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn new(program: Program) -> Mono {
        Mono::with_limits(program, Limits::DEFAULT)
    }

    /// `new`, with `run` stopping when the instances pass `limit`.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn with_limit(program: Program, limit: usize) -> Mono {
        Mono::with_limits(
            program,
            Limits {
                instances: limit,
                ..Limits::DEFAULT
            },
        )
    }

    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn with_limits(program: Program, limits: Limits) -> Mono {
        Mono::with_limits_and_mode(program, limits, CompileMode::Program)
    }

    /// `new`, with `run` enforcing `limits` and rooting functions according to `mode`.
    #[expect(
        clippy::too_many_lines,
        reason = "initializes mono state and roots user and entry functions"
    )]
    fn with_limits_and_mode(program: Program, limits: Limits, mode: CompileMode) -> Mono {
        // `out` takes the structs, so their checked field types are kept first.
        let input_structs = (program.structs.iter())
            .map(|s| s.fields.iter().map(|f| f.ty).collect())
            .collect();
        let input_move_only_enums = program.enums.iter().map(|e| e.move_only).collect();
        let input_move_only_structs = program.structs.iter().map(|s| s.move_only).collect();
        let num_enums = program.enums.len();
        let num_structs = program.structs.len();
        let num_funcs = program.functions.len();
        let mut mono = Mono {
            decls: Vec::with_capacity(num_funcs),
            function_ids: FxHashMap::default(),
            enum_ids: FxHashMap::default(),
            enum_decls: Vec::with_capacity(num_enums),
            struct_ids: FxHashMap::default(),
            struct_decls: Vec::with_capacity(num_structs),
            types: FxHashMap::default(),
            functions: Vec::new(),
            first_mut: Vec::new(),
            out: Program {
                interfaces: program.interfaces,
                lang: program.lang,
                ..Program::default()
            },
            conformances: program.conformances,
            choice_ats: program.choice_ats,
            stuck: RefCell::default(),
            input_payloads: program
                .enums
                .iter()
                .map(|e| (e.variants.iter().flat_map(|v| &v.fields).map(|p| p.ty)).collect())
                .collect(),
            input_structs,
            input_move_only_enums,
            input_move_only_structs,
            decide: Decide::default(),
            walked: FxHashMap::default(),
            locals: Vec::new(),
            work: VecDeque::new(),
            at: None,
            layouts: FxHashMap::default(),
            tabled: FxHashSet::default(),
            entries: FxHashMap::default(),
            user_at: None,
            uses: Vec::new(),
            struct_uses: Vec::new(),
            instances: 0,
            limit: limits.instances,
            array_types: 0,
            array_limit: limits.arrays,
            expansion: 0,
            expansion_limit: limits.expansion,
            current_decl: None,
            decl_arrays: DeclCounts::new(num_enums, num_structs, num_funcs),
            decl_expansion: DeclCounts::new(num_enums, num_structs, num_funcs),
            generic_seen: FxHashSet::default(),
            subst_memo: FxHashMap::default(),
            func_costs: vec![None; num_funcs],
        };
        let user_funcs = program.prelude.funcs;
        let entry = program.entry;
        for (i, f) in program.functions.into_iter().enumerate() {
            let is_entry = entry == Some(FuncId(i));
            let root = (i < user_funcs || is_entry)
                && f.type_params.is_empty()
                && match mode {
                    CompileMode::Test | CompileMode::Verify => f.test.is_some(),
                    CompileMode::Program | CompileMode::Check => f.test.is_none(),
                };
            // A function of the prelude joins the program when a body that is in it calls it.
            if root {
                let id = FuncId(mono.functions.len());
                if is_entry {
                    mono.out.entry = Some(id);
                }
                mono.function_ids.insert((FuncId(i), TypeArgs::NONE), id);
                mono.first_mut.push(first_mut(&f));
                mono.functions.push(Some(f));
                mono.decls.push(None);
            } else {
                mono.decls.push(Some(f));
            }
        }
        for (i, e) in program.enums.into_iter().enumerate() {
            if e.type_params.is_empty() {
                let id = EnumId(mono.out.enums.len());
                mono.enum_ids.insert((EnumId(i), TypeArgs::NONE), id);
                mono.out.enums.push(e);
                mono.uses.push(None);
                mono.enum_decls.push(None);
            } else {
                mono.enum_decls.push(Some(e));
            }
        }
        for (i, s) in program.structs.into_iter().enumerate() {
            if s.type_params.is_empty() {
                let id = StructId(mono.out.structs.len());
                mono.struct_ids.insert((StructId(i), TypeArgs::NONE), id);
                mono.out.structs.push(s);
                mono.struct_uses.push(None);
                mono.struct_decls.push(None);
            } else {
                mono.struct_decls.push(Some(s));
            }
        }
        mono
    }

    fn propagate_phantom_move_only(&mut self) {
        let count = self.out.enums.len();
        let mut extra = Vec::new();
        let mut seen = FxHashSet::default();
        let mut stack = Vec::new();
        let mut add = |holder: usize, args: TypeArgs| {
            for &arg in args.get() {
                let out_arg = self.types.get(&arg).map_or(arg, |&(t, _)| t);
                out_arg.for_each_value_holder(&mut seen, &mut stack, &mut |head| match head {
                    Head::Enum(e) => extra.push((holder, e.0)),
                    Head::Struct(s) => extra.push((holder, count + s.0)),
                    Head::Interface(_) | Head::Assoc(..) | Head::Array | Head::String => {}
                });
            }
        };
        for (&(_, args), &out_id) in &self.enum_ids {
            add(out_id.0, args);
        }
        for (&(_, args), &out_id) in &self.struct_ids {
            add(count + out_id.0, args);
        }
        if !extra.is_empty() {
            propagate_move_only(&mut self.out.enums, &mut self.out.structs, &extra);
        }
    }

    /// Finalizes `DynCall` and `CallValue` argument modes and rewrites plain-`self` receivers on
    /// `MutCall` nodes now that `layout_types` and `propagate_phantom_move_only` have finished.
    fn finalize_dyn_modes(&mut self) {
        let first_mut = &self.first_mut;
        let structs = &self.out.structs;
        let enums = &self.out.enums;
        for func in self.functions.iter_mut().flatten() {
            func.body.each_expr_mut(&mut |expr| {
                Self::finalize_dyn_expr(expr, first_mut, structs, enums);
            });
        }
    }

    fn finalize_dyn_expr(expr: &mut Expr, first_mut: &[bool], structs: &[Struct], enums: &[Enum]) {
        expr.each_child_mut(&mut |child| {
            Self::finalize_dyn_expr(child, first_mut, structs, enums);
        });
        if let ExprKind::DynCall { args, modes, .. } = &mut expr.kind {
            for (arg, mode) in args.iter().zip(modes.iter_mut()).skip(1) {
                if *mode == DynArgMode::MoveOnlyRead
                    && !arg
                        .ty
                        .is_move_only(|id| structs[id.0].move_only, |id| enums[id.0].move_only)
                {
                    *mode = DynArgMode::Owned;
                }
            }
        } else if let ExprKind::CallValue { args, modes, .. } = &mut expr.kind {
            for (arg, mode) in args.iter().zip(modes.iter_mut()) {
                if *mode == DynArgMode::MoveOnlyRead
                    && !arg
                        .ty
                        .is_move_only(|id| structs[id.0].move_only, |id| enums[id.0].move_only)
                {
                    *mode = DynArgMode::Owned;
                }
            }
        } else {
            Self::plain_receiver(expr, first_mut);
        }
    }

    fn run(mut self) -> Result<Program, Vec<Diagnostic>> {
        self.expand();
        if self.failed() {
            let found = self.stuck_diagnostics();
            if !found.is_empty() {
                return Err(found);
            }
            return Err(vec![self.too_many_instances()]);
        }
        layout_types(&mut self.out.enums, &mut self.out.structs);
        self.propagate_phantom_move_only();
        self.finalize_dyn_modes();
        debug_assert!(
            payload_limit::measure(&self.out.enums, &self.out.structs)
                .iter()
                .all(Option::is_some),
            "every enum and struct should have a size bound after the layout: its types are final and the layout boxes each cycle"
        );
        // The nodes of `payload_limit` are the enums, then the structs.
        let uses: Vec<_> = self.uses.iter().chain(&self.struct_uses).copied().collect();
        let oversized = payload_limit::diagnostics(&self.out.enums, &self.out.structs, &uses);
        if !oversized.is_empty() {
            return Err(oversized);
        }
        self.out.functions = self
            .functions
            .into_iter()
            .map(|f| f.expect("the worklist should instantiate every function it reaches"))
            .collect();
        Ok(self.out)
    }

    /// Lowers the non-generic items, then each instance on the worklist, until the worklist is
    /// empty or `failed` holds.
    fn expand(&mut self) {
        for i in 0..self.out.enums.len() {
            if self.over_limit() {
                return;
            }
            self.note_item(self.out.enums[i].span);
            let mut variants = mem::take(&mut self.out.enums[i].variants);
            for payload in variants.iter_mut().flat_map(|v| &mut v.fields) {
                if self.over_limit() {
                    self.out.enums[i].variants = variants;
                    return;
                }
                payload.ty = self.output(payload.ty);
            }
            self.out.enums[i].variants = variants;
        }
        for i in 0..self.out.structs.len() {
            if self.over_limit() {
                return;
            }
            self.note_item(self.out.structs[i].span);
            let mut fields = mem::take(&mut self.out.structs[i].fields);
            for payload in &mut fields {
                if self.over_limit() {
                    self.out.structs[i].fields = fields;
                    return;
                }
                payload.ty = self.output(payload.ty);
            }
            self.out.structs[i].fields = fields;
        }
        for i in 0..self.functions.len() {
            if self.over_limit() {
                return;
            }
            let mut f = self.functions[i]
                .take()
                .expect("every non-generic function should be in place before the worklist runs");
            self.note_item(f.span);
            if f.method.is_some() {
                let (owner, conformance) =
                    self.reach_method_types(f.owner, f.conformance, TypeArgs::NONE);
                if self.over_limit() {
                    self.functions[i] = Some(f);
                    return;
                }
                f.name = self.instance_name(&f, owner, conformance, TypeArgs::NONE, i);
            }
            self.function(&mut f, TypeArgs::NONE);
            self.functions[i] = Some(f);
        }
        while let Some((from, work)) = self.work.pop_front() {
            if self.failed() {
                break;
            }
            // An instance of the prelude's item has no span of the user's: it keeps the place that
            // reached it.
            self.user_at = from;
            self.instance(work);
        }
    }

    /// Lowers the instance that `work` names.
    fn instance(&mut self, work: Work) {
        match work {
            Work::Function {
                id,
                decl,
                args,
                name,
            } => {
                let (span, generic) = {
                    let f = self.decls[decl.0]
                        .as_ref()
                        .expect("an instantiated function should be generic or the prelude's");
                    (f.span, !f.type_params.is_empty())
                };
                self.note_item(span);
                if generic {
                    self.current_decl = Some(GenericDecl::Func(decl));
                    let cost = self.func_cost(decl);
                    self.charge_expansion(cost);
                    if self.failed() {
                        self.current_decl = None;
                        return;
                    }
                }
                let mut f = self.decls[decl.0]
                    .clone()
                    .expect("an instantiated function should be generic or the prelude's");
                f.name = name;
                f.type_params = Vec::new();
                f.owner_params = 0;
                self.function(&mut f, args);
                self.current_decl = None;
                self.functions[id.0] = Some(f);
            }
            Work::Enum { id, decl, args } => {
                self.current_decl = Some(GenericDecl::Enum(decl));
                self.note_item(self.out.enums[id.0].span);
                let mut variants = self.enum_decls[decl.0]
                    .as_ref()
                    .expect("an instantiated enum should be generic")
                    .variants
                    .clone();
                for p in variants.iter_mut().flat_map(|v| &mut v.fields) {
                    if self.over_limit() {
                        break;
                    }
                    p.ty = self.ty(p.ty, args);
                    p.boxed = false;
                }
                self.out.enums[id.0].variants = variants;
                self.current_decl = None;
            }
            Work::Struct { id, decl, args } => {
                self.current_decl = Some(GenericDecl::Struct(decl));
                self.note_item(self.out.structs[id.0].span);
                let mut fields = self.struct_decls[decl.0]
                    .as_ref()
                    .expect("an instantiated struct should be generic")
                    .fields
                    .clone();
                for p in &mut fields {
                    if self.over_limit() {
                        break;
                    }
                    p.ty = self.ty(p.ty, args);
                    p.boxed = false;
                }
                self.out.structs[id.0].fields = fields;
                self.current_decl = None;
            }
        }
    }

    /// Notes `span`, the name of the item that `mono` starts to lower, as the place of the user's
    /// source that `mono` is at, unless the item is the prelude's. After `failed` holds, the place
    /// stays where the failure came from.
    fn note_item(&mut self, span: Span) {
        if !span.in_prelude() {
            self.user_at = Some(span);
        }
    }

    /// Which generic limit has been passed, in strict precedence order.
    fn limit_hit(&self) -> Option<InstanceLimit> {
        if self.instances > self.limit {
            Some(InstanceLimit::Instances)
        } else if self.array_types > self.array_limit {
            Some(InstanceLimit::ArrayTypes)
        } else if self.expansion > self.expansion_limit {
            Some(InstanceLimit::Expansion)
        } else {
            None
        }
    }

    /// Whether any generic monomorphization bound has been passed.
    fn over_limit(&self) -> bool {
        self.limit_hit().is_some()
    }

    /// Whether `subst` has met a type that it cannot normalize, or any generic bound has been
    /// passed.
    fn failed(&self) -> bool {
        !self.stuck.borrow().is_empty() || self.over_limit()
    }

    /// Charges `amount` expansion units to `decl`.
    fn charge_expansion_for(&mut self, decl: GenericDecl, amount: usize) {
        if amount == 0 {
            return;
        }
        self.expansion = self.expansion.saturating_add(amount);
        self.decl_expansion.add(decl, amount);
    }

    /// Charges `amount` expansion units to the current generic declaration, if any.
    fn charge_expansion(&mut self, amount: usize) {
        if let Some(decl) = self.current_decl {
            self.charge_expansion_for(decl, amount);
        }
    }

    /// The cached static expansion cost of the generic function declaration `decl`.
    fn func_cost(&mut self, decl: FuncId) -> usize {
        if let Some(cost) = self.func_costs[decl.0] {
            return cost;
        }
        let f = self.decls[decl.0]
            .as_ref()
            .expect("a generic function should stay in `decls`");
        let cost = static_function_cost(f);
        self.func_costs[decl.0] = Some(cost);
        cost
    }

    /// Records every concrete array type, optional layer and type argument slot inside `ty` that
    /// generic code reaches for the first time.
    fn note_generic_arrays(&mut self, decl: GenericDecl, ty: Type) {
        if self.generic_seen.contains(&ty) {
            return;
        }
        let mut stack = vec![ty];
        while let Some(t) = stack.pop() {
            if !self.generic_seen.insert(t) {
                continue;
            }
            match t.kind() {
                TypeKind::Array(elem) => {
                    self.array_types += 1;
                    self.decl_arrays.add(decl, 1);
                    if self.over_limit() {
                        return;
                    }
                    stack.push(elem);
                }
                TypeKind::Optional(inner) => {
                    self.charge_expansion(FIELD_WEIGHT);
                    if self.over_limit() {
                        return;
                    }
                    stack.push(inner);
                }
                TypeKind::Enum(_, args) | TypeKind::Struct(_, args) | TypeKind::Any(_, args) => {
                    let slice = args.get();
                    if !slice.is_empty() {
                        self.charge_expansion(slice.len());
                        if self.over_limit() {
                            return;
                        }
                        stack.extend(slice);
                    }
                }
                TypeKind::Function(params, ret, _) => {
                    let slice = params.get();
                    if !slice.is_empty() {
                        self.charge_expansion(slice.len());
                        if self.over_limit() {
                            return;
                        }
                        stack.extend(slice);
                    }
                    stack.push(ret);
                }
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..)
                | TypeKind::Assoc(..) => {}
            }
        }
    }

    /// The generic item with the highest nonzero count in `counts`.
    fn busiest_in(&self, counts: &DeclCounts) -> (String, Span, usize) {
        let enums = (self.enum_decls.iter().zip(&counts.enums))
            .filter_map(|(decl, &n)| decl.as_ref().map(|d| (d.name.as_str(), d.span, n)));
        let structs = (self.struct_decls.iter().zip(&counts.structs))
            .filter_map(|(decl, &n)| decl.as_ref().map(|d| (d.name.as_str(), d.span, n)));
        let functions = (self.decls.iter().zip(&counts.functions))
            .filter_map(|(decl, &n)| decl.as_ref().map(|d| (d.name.as_str(), d.span, n)));
        let (name, at, count) = enums
            .chain(structs)
            .chain(functions)
            .max_by_key(|&(_, _, n)| n)
            .expect("a program over a generic limit should have an item with a nonzero count");
        debug_assert!(
            count > 0,
            "a program over a generic limit should have an item with a nonzero count"
        );
        (name.to_string(), at, count)
    }

    /// The generic item with the most instances, as its name, the span of its name and its count
    /// of instances. The items of the prelude count too: an alias of the user can make all the
    /// instances of the prelude's `Result`. One walk over the maps of instances.
    fn busiest(&self) -> (String, Span, usize) {
        let mut counts = DeclCounts::new(
            self.enum_decls.len(),
            self.struct_decls.len(),
            self.decls.len(),
        );
        for &(decl, _) in self.enum_ids.keys() {
            counts.enums[decl.0] += 1;
        }
        for &(decl, _) in self.struct_ids.keys() {
            counts.structs[decl.0] += 1;
        }
        for &(decl, _) in self.function_ids.keys() {
            if self.decls[decl.0]
                .as_ref()
                .is_some_and(|f| !f.type_params.is_empty())
            {
                counts.functions[decl.0] += 1;
            }
        }
        self.busiest_in(&counts)
    }

    /// The generic item credited with the most distinct array types.
    fn busiest_arrays(&self) -> (String, Span, usize) {
        self.busiest_in(&self.decl_arrays)
    }

    /// The generic item credited with the most expansion units.
    fn busiest_expansion(&self) -> (String, Span, usize) {
        self.busiest_in(&self.decl_expansion)
    }

    /// The E0163 for the generic limit that `limit_hit` finds. It is at the name of that item
    /// when the user declares it, and else at the user's source that `mono` last lowered.
    fn too_many_instances(&self) -> Diagnostic {
        let kind = self
            .limit_hit()
            .expect("`too_many_instances` should run only when a generic limit is passed");
        let ((name, decl, count), limit) = match kind {
            InstanceLimit::Instances => (self.busiest(), self.limit),
            InstanceLimit::ArrayTypes => (self.busiest_arrays(), self.array_limit),
            InstanceLimit::Expansion => (self.busiest_expansion(), self.expansion_limit),
        };
        // `user_at` is set before the first instance: the prelude's own items make none (a test
        // checks it), and every other instance comes from an item or an expression of the user's.
        let at = if decl.in_prelude() {
            self.user_at
                .expect("an instance should come from the user's source")
        } else {
            decl
        };
        DiagnosticKind::TooManyInstances {
            name,
            at,
            count,
            limit,
            kind,
        }
        .into()
    }

    /// The E0030 of each choice that `subst` met, ordered by place in the source, each at the
    /// type that the choice writes: the span of the choice is the best place `mono` has, and the
    /// same one the checker uses. A call may need the choice in many instances, so a use is no
    /// better place.
    fn stuck_diagnostics(&self) -> Vec<Diagnostic> {
        let head = |head| match head {
            Head::Assoc(interface, k) => {
                self.out.interfaces[interface.0].assoc[k as usize].as_str()
            }
            other => self.head(other),
        };
        let mut found: Vec<_> = (self.stuck.borrow().iter())
            .map(|(place, &(assoc, cause))| {
                let mut name = String::new();
                write_type(&mut name, assoc, head);
                let form = match cause {
                    Cause::Loops => UnknownForm::ChoiceLoops,
                    Cause::TooDeep => UnknownForm::ChoiceTooDeep,
                };
                let at = self.choice_ats[place];
                DiagnosticKind::UnknownType { name, at, form }.into()
            })
            .collect();
        found.sort_by_key(|d: &Diagnostic| d.span().start());
        found
    }

    /// `ty` of a body instantiated with `args`, as the output names it.
    fn ty(&mut self, ty: Type, args: TypeArgs) -> Type {
        let ty = self.subst(ty, args);
        self.output(ty)
    }

    /// `ty` with `args` for its type parameters and each associated type replaced by the type its
    /// conformance chose. The checker has accepted the program, and checked the bound that gives
    /// each base its conformance.
    ///
    /// A loop, or a chain of more steps than the limit, that the checker's probe did not follow
    /// is noted in `stuck`, and the type is the stand-in `i64`.
    fn subst(&mut self, ty: Type, args: TypeArgs) -> Type {
        if self.over_limit() {
            return Type::I64;
        }
        let substituted = if ty.has_param() {
            debug_assert!(
                args != TypeArgs::NONE && self.current_decl.is_some(),
                "generic substitution should have type arguments and an active generic declaration"
            );
            let remaining = self.expansion_limit.saturating_sub(self.expansion);
            let Some((substituted, used)) =
                ty.subst_shared_budgeted(args, &mut self.subst_memo, remaining)
            else {
                self.charge_expansion(remaining.saturating_add(1));
                return Type::I64;
            };
            self.charge_expansion(used);
            substituted
        } else {
            ty
        };
        let mut stuck = Vec::new();
        let done = normalize_noting(&self.conformances, substituted, &mut stuck);
        done.unwrap_or_else(|| {
            assert!(
                !stuck.is_empty(),
                "a call that checks should find the conformance of every associated type"
            );
            let mut known = self.stuck.borrow_mut();
            for Stuck {
                assoc,
                interface,
                index,
                k,
                cause,
            } in stuck
            {
                known.entry((interface, index, k)).or_insert((assoc, cause));
            }
            Type::I64
        })
    }

    /// `subst` for a list of arguments.
    fn subst_args(&mut self, list: TypeArgs, args: TypeArgs) -> TypeArgs {
        if self.over_limit() {
            return TypeArgs::NONE;
        }
        let slice = list.get();
        self.charge_expansion(slice.len());
        let mut out = Vec::with_capacity(slice.len());
        for &ty in slice {
            if self.over_limit() {
                return TypeArgs::NONE;
            }
            out.push(self.subst(ty, args));
        }
        if self.over_limit() {
            return TypeArgs::NONE;
        }
        TypeArgs::intern(&out)
    }

    /// Maps each concrete checked type in `slice` to its output type, aborting on budget limit.
    fn output_slice(&mut self, slice: &[Type]) -> Option<TypeArgs> {
        let mut mapped = Vec::with_capacity(slice.len());
        for &arg in slice {
            mapped.push(self.output(arg));
            if self.over_limit() {
                return None;
            }
        }
        Some(TypeArgs::intern(&mapped))
    }

    /// The output's type for the concrete checked type `ty`: each class, enum and struct by its
    /// output id, with no arguments. Reaching a class's instantiation puts it on the worklist.
    fn output(&mut self, ty: Type) -> Type {
        #[cfg(test)]
        OUTPUT_STEPS.set(OUTPUT_STEPS.get() + 1);
        if self.over_limit() {
            return Type::I64;
        }
        if let Some(decl) = self.current_decl {
            self.note_generic_arrays(decl, ty);
            if self.over_limit() {
                return Type::I64;
            }
        }
        if let Some(&(done, held)) = self.types.get(&ty) {
            if let Some(id) = held {
                self.note_use(id);
            }
            return done;
        }
        if self.current_decl.is_some() && matches!(ty.kind(), TypeKind::Any(..)) {
            self.charge_expansion(1);
            if self.over_limit() {
                return Type::I64;
            }
        }
        // An optional or an array of an instance has the instance in its type. The entry of the
        // inner type, which `output` has just made, says which: no walk down the type.
        let (done, held) = ensure_stack(|| match ty.kind() {
            TypeKind::Enum(id, args) => {
                let id = self.enum_id(id, args);
                (
                    Type::intern(TypeKind::Enum(id, TypeArgs::NONE)),
                    Some(Held::Enum(id)),
                )
            }
            TypeKind::Struct(id, args) => {
                let id = self.struct_id(id, args);
                (
                    Type::intern(TypeKind::Struct(id, TypeArgs::NONE)),
                    Some(Held::Struct(id)),
                )
            }
            TypeKind::Any(interface, args) => {
                // Meeting an `any` type is how its layout reaches the output.
                self.layout(ty);
                let Some(mapped) = (!self.over_limit())
                    .then(|| self.output_slice(args.get()))
                    .flatten()
                else {
                    return (Type::I64, None);
                };
                (Type::intern(TypeKind::Any(interface, mapped)), None)
            }
            TypeKind::Function(params, ret, modes) => {
                let Some(mapped) = self.output_slice(params.get()) else {
                    return (Type::I64, None);
                };
                let ret = self.output(ret);
                (Type::intern(TypeKind::Function(mapped, ret, modes)), None)
            }
            TypeKind::Array(element) => {
                let inner = self.output(element);
                (Type::array(inner), self.held_by(element))
            }
            TypeKind::Optional(payload) => {
                let inner = self.output(payload);
                (Type::optional(inner), self.held_by(payload))
            }
            TypeKind::Param(..) => {
                panic!("`subst` should replace every type parameter before `mono` maps a type")
            }
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Assoc(..) => (ty, None),
        });
        if self.over_limit() {
            return Type::I64;
        }
        self.types.insert(ty, (done, held));
        done
    }

    /// The interfaces of the table of the checked `any` type `any`: see `tir::AnyLayout`. The
    /// first time, the output gets the layout, with the arguments as the output names them.
    fn layout(&mut self, any: Type) -> Rc<[(InterfaceId, TypeArgs)]> {
        if self.failed() {
            return Rc::from([]);
        }
        if let Some(layout) = self.layouts.get(&any) {
            return Rc::clone(layout);
        }
        let interfaces = &self.out.interfaces;
        let mut closure = any_closure(
            |inherited: InterfaceId| interfaces[inherited.0].inherits.iter().copied(),
            any,
            || {
                #[cfg(test)]
                LAYOUT_STEPS.set(LAYOUT_STEPS.get() + 1);
            },
        );
        let display = self.out.lang.display;
        if !closure.iter().any(|&(interface, _)| interface == display) {
            closure.push((display, TypeArgs::NONE));
        }
        if self.current_decl.is_some() {
            let cost = closure.iter().fold(0usize, |acc, &(_, a)| {
                acc.saturating_add(1).saturating_add(a.get().len())
            });
            self.charge_expansion(cost);
            if self.failed() {
                return Rc::from([]);
            }
        }
        let closure: Rc<[(InterfaceId, TypeArgs)]> = closure.into();
        self.layouts.insert(any, Rc::clone(&closure));
        let mut shown = Vec::with_capacity(closure.len());
        for &(interface, args) in closure.iter() {
            if args.get().is_empty() {
                shown.push((interface, args));
                continue;
            }
            let Some(mapped) = self.output_slice(args.get()) else {
                return Rc::from([]);
            };
            shown.push((interface, mapped));
        }
        let any = self.output(any);
        if self.failed() {
            return Rc::from([]);
        }
        self.out.any_layouts.push(AnyLayout {
            any,
            interfaces: shown,
        });
        closure
    }

    /// Reaches the table of the checked type `source`, a class or another value, for the checked
    /// `any` type `target`, and of each interface in its layout: the methods that meet their
    /// requirements are instantiated, and so are the written `to_string` that each show helper may
    /// call.
    fn table(&mut self, source: Type, target: Type) {
        if self.failed() || !self.tabled.insert((source, target)) {
            return;
        }
        #[cfg(test)]
        TABLES.set(TABLES.get() + 1);
        let layout = self.layout(target);
        if self.failed() {
            return;
        }
        if self.current_decl.is_some() {
            self.charge_expansion(1usize.saturating_add(layout.len()));
            if self.failed() {
                return;
            }
        }
        let mut tables = Vec::with_capacity(layout.len());
        for &(interface, args) in layout.iter() {
            let inner = Type::intern(TypeKind::Any(interface, args));
            if inner != target {
                self.table(source, inner);
            }
            let entries = self.entries(source, interface, args);
            if self.current_decl.is_some() {
                self.charge_expansion(entries.len());
            }
            if self.failed() {
                return;
            }
            tables.push(entries.to_vec());
        }
        let (ty, any) = (self.output(source), self.output(target));
        if self.failed() {
            return;
        }
        self.out.any_tables.push(AnyTable {
            ty,
            any,
            methods: tables,
        });
    }

    /// The entries of the interface `interface` with `args` in the table of the object type
    /// `source`: the instance of each method that meets a requirement, or for `Display` the
    /// written `to_string`, if there is one. A table of a descendant holds the entries of each
    /// interface it inherits, so each is resolved once and shared.
    fn entries(
        &mut self,
        source: Type,
        interface: InterfaceId,
        args: TypeArgs,
    ) -> Rc<[Option<FuncId>]> {
        if self.failed() {
            return Rc::from([]);
        }
        if let Some(entries) = self.entries.get(&(source, interface, args)) {
            return Rc::clone(entries);
        }
        #[cfg(test)]
        ENTRIES.set(ENTRIES.get() + 1);
        let display = self.out.lang.display;
        let entries: Rc<[Option<FuncId>]> = if interface == display {
            // The helpers show the value through the written `to_string`.
            self.walk(source, display);
            if self.failed() {
                return Rc::from([]);
            }
            match self.holds(source, display) {
                Holds::Written(k, stands) => {
                    let method = self.conformances.get(display, k).methods[0].func();
                    let func = self.function_id(method, stands);
                    Rc::from([Some(func)])
                }
                Holds::Generated | Holds::No => Rc::from([None]),
            }
        } else {
            let (k, stands) = find(&self.conformances, interface, source, args)
                .expect("the checker should have found the conformance of a converted type");
            let methods = self.conformances.get(interface, k).methods.clone();
            let mut lowered = Vec::with_capacity(methods.len());
            for method in methods {
                let func = match method {
                    crate::tir::Meets::Own(f) => self.function_id(f, stands),
                    crate::tir::Meets::Default(f) => {
                        let mut with = vec![source];
                        with.extend_from_slice(args.get());
                        self.function_id(f, TypeArgs::intern(&with))
                    }
                };
                lowered.push(Some(func));
                if self.failed() {
                    return Rc::from([]);
                }
            }
            lowered.into()
        };
        self.entries
            .insert((source, interface, args), Rc::clone(&entries));
        entries
    }

    /// The output enum or struct that the type `ty` holds, through arrays and optionals, for a
    /// type that `output` has made.
    fn held_by(&self, ty: Type) -> Option<Held> {
        self.types.get(&ty).and_then(|&(_, held)| held)
    }

    /// Reaches each of the concrete checked types `args`, before the instance that takes them
    /// gets its id, so that the instances inside them get lower ids.
    fn reach(&mut self, args: &[Type]) {
        self.charge_expansion(args.len());
        if self.over_limit() {
            return;
        }
        for &ty in args {
            if self.over_limit() {
                return;
            }
            self.output(ty);
        }
    }

    /// The finished name of an already-named generic class, enum or struct instance. Returns
    /// `(head, true)` when the name was cut (`#id`), and `(name, false)` when it is whole.
    fn named(&self, ty: Type) -> Option<(&str, bool)> {
        let (name, head) = match ty.kind() {
            TypeKind::Enum(id, args) if args != TypeArgs::NONE => {
                let out = self.enum_ids.get(&(id, args))?;
                (self.out.enums[out.0].name.as_str(), Head::Enum(id))
            }
            TypeKind::Struct(id, args) if args != TypeArgs::NONE => {
                let out = self.struct_ids.get(&(id, args))?;
                (self.out.structs[out.0].name.as_str(), Head::Struct(id))
            }
            TypeKind::Enum(..)
            | TypeKind::Struct(..)
            | TypeKind::Any(..)
            | TypeKind::Function(..)
            | TypeKind::Array(_)
            | TypeKind::Optional(_)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Assoc(..) => return None,
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
        };
        // A cut name always ends in `#<usize>` (at most 21 bytes on 64-bit), and `#` cannot occur
        // in an identifier.
        if name.bytes().rev().take(21).any(|b| b == b'#') {
            Some((self.head(head), true))
        } else if matches!(head, Head::Enum(id) if self.head(Head::Enum(id)) == "Result") {
            // An uncut `Result` uses `T | E` as an argument instead of its raw enum name.
            None
        } else {
            Some((name, false))
        }
    }

    /// Substitutes a method's `owner` and `conformance` arguments with `args`, and reaches each
    /// generic instance inside them before `instance_name` names the method.
    fn reach_method_types(
        &mut self,
        owner: Option<Type>,
        conformance: Option<(InterfaceId, TypeArgs)>,
        args: TypeArgs,
    ) -> (Option<Type>, Option<(InterfaceId, TypeArgs)>) {
        let owner = owner.map(|ty| {
            let ty = self.subst(ty, args);
            if !self.over_limit() {
                self.output(ty);
            }
            ty
        });
        if self.over_limit() {
            return (owner, None);
        }
        let conformance = conformance.map(|(interface, args_of)| {
            let args_of = self.subst_args(args_of, args);
            if !self.over_limit() {
                self.reach(args_of.get());
            }
            (interface, args_of)
        });
        (owner, conformance)
    }

    /// The name of the instance `id` of the function `decl`, with the concrete checked `args` and
    /// already-substituted `owner` and `conformance`. A method is written from its owner type,
    /// the interface of its conformance block and its bare name (`write_method_with`), then its
    /// own arguments: `Stack<i64>.top`, `Pair<Circle>.Same.same`, `Stack<[i64]>.flat`. It reuses
    /// already-named generic instances via `named`. A name cut at `NAME_LIMIT` or holding a cut
    /// child ends in `#id`, so it stays distinct.
    fn instance_name(
        &self,
        decl: &Function,
        owner: Option<Type>,
        conformance: Option<(InterfaceId, TypeArgs)>,
        args: TypeArgs,
        id: usize,
    ) -> String {
        let args = args.get();
        let head = |head| self.head(head);
        let named = |ty| self.named(ty);
        let mut out = String::new();
        let (own, mut cut) = if let (Some(method), Some(owner)) = (&decl.method, owner) {
            let interface = conformance.map(|(interface, args_of)| {
                (self.out.interfaces[interface.0].name.as_str(), args_of)
            });
            let cut = write_method_with(&mut out, owner, interface, method, head, named);
            (&args[decl.owner_params..], cut)
        } else {
            out.push_str(&decl.name);
            (args, false)
        };
        cut |= write_args_with(&mut out, own, head, named);
        if cut {
            // `#` cannot occur in an identifier, so a cut name never meets a whole one.
            out.push('#');
            out.push_str(&id.to_string());
        }
        out
    }

    /// The name of the instance `id` of the class or enum `name`, with the concrete checked
    /// `args`, written as a program writes it: `Stack<i64>`. A name cut at `NAME_LIMIT` or holding
    /// a cut child ends in `#id`.
    fn type_instance_name(&self, name: &str, args: &[Type], id: usize) -> String {
        let mut out = name.to_string();
        if write_args_with(&mut out, args, |head| self.head(head), |ty| self.named(ty)) {
            out.push('#');
            out.push_str(&id.to_string());
        }
        out
    }

    /// The declared name of the checked class, struct or enum `head`.
    fn head(&self, head: Head) -> &str {
        match head {
            Head::Assoc(..) => unreachable!("mono should replace every associated type"),
            Head::Array => "[]",
            Head::String => "string",
            Head::Interface(id) => &self.out.interfaces[id.0].name,
            Head::Struct(id) => match &self.struct_decls[id.0] {
                Some(decl) => &decl.name,
                None => &self.out.structs[self.struct_ids[&(id, TypeArgs::NONE)].0].name,
            },
            Head::Enum(id) => match &self.enum_decls[id.0] {
                Some(decl) => &decl.name,
                None => &self.out.enums[self.enum_ids[&(id, TypeArgs::NONE)].0].name,
            },
        }
    }

    /// Records the expression that `expr` lowers as the first use of the output enum or struct
    /// `held`.
    fn note_use(&mut self, held: Held) {
        let first = match held {
            Held::Enum(id) => &mut self.uses[id.0],
            Held::Struct(id) => &mut self.struct_uses[id.0],
        };
        if first.is_none() {
            *first = self.at;
        }
    }

    /// The output id of enum `id` with `args`, given and put on the worklist when first reached.
    fn enum_id(&mut self, id: EnumId, args: TypeArgs) -> EnumId {
        if let Some(&done) = self.enum_ids.get(&(id, args)) {
            self.note_use(Held::Enum(done));
            return done;
        }
        let prev = self.current_decl;
        if prev.is_none() {
            self.current_decl = Some(GenericDecl::Enum(id));
        }
        let (name_cost, variant_cost) = {
            let decl = self.enum_decls[id.0]
                .as_ref()
                .expect("an enum reached with arguments should be generic");
            let variant_cost = decl.variants.iter().fold(0usize, |acc, v| {
                let payloads = v.fields.iter().fold(0usize, |p_acc, p| {
                    p_acc.saturating_add(FIELD_WEIGHT).saturating_add(
                        p.label.as_ref().map_or(0, |l| l.len() / STR_BYTES_PER_UNIT),
                    )
                });
                acc.saturating_add(1)
                    .saturating_add(v.name.len() / STR_BYTES_PER_UNIT)
                    .saturating_add(payloads)
            });
            (decl.name.len() / STR_BYTES_PER_UNIT, variant_cost)
        };
        self.charge_expansion(name_cost);
        self.reach(args.get());
        if self.over_limit() {
            self.current_decl = prev;
            return EnumId(0);
        }
        let done = EnumId(self.out.enums.len());
        let (name, span) = {
            let decl = self.enum_decls[id.0]
                .as_ref()
                .expect("an enum reached with arguments should be generic");
            (
                self.type_instance_name(&decl.name, args.get(), done.0),
                decl.span,
            )
        };
        self.charge_expansion((name.len() / STR_BYTES_PER_UNIT).saturating_sub(name_cost));
        self.current_decl = prev;
        if self.over_limit() {
            return EnumId(0);
        }
        self.charge_expansion_for(GenericDecl::Enum(id), variant_cost);
        if self.over_limit() {
            return EnumId(0);
        }
        let e = Enum {
            name,
            span,
            instance: true,
            type_params: Vec::new(),
            variants: Vec::new(),
            counted: false,
            cycle: None,
            reaches: false,
            move_only: false,
        };
        self.out.enums.push(e);
        self.uses.push(self.at);
        self.instances += 1;
        self.enum_ids.insert((id, args), done);
        self.work.push_back((
            self.user_at,
            Work::Enum {
                id: done,
                decl: id,
                args,
            },
        ));
        done
    }

    /// The output id of struct `id` with `args`, given and put on the worklist when first reached.
    fn struct_id(&mut self, id: StructId, args: TypeArgs) -> StructId {
        if let Some(&done) = self.struct_ids.get(&(id, args)) {
            return done;
        }
        let prev = self.current_decl;
        if prev.is_none() {
            self.current_decl = Some(GenericDecl::Struct(id));
        }
        let (name_cost, field_cost) = {
            let decl = self.struct_decls[id.0]
                .as_ref()
                .expect("a struct reached with arguments should be generic");
            let field_cost = decl.fields.iter().fold(0usize, |acc, p| {
                acc.saturating_add(FIELD_WEIGHT)
                    .saturating_add(p.label.as_ref().map_or(0, |l| l.len() / STR_BYTES_PER_UNIT))
            });
            (decl.name.len() / STR_BYTES_PER_UNIT, field_cost)
        };
        self.charge_expansion(name_cost);
        self.reach(args.get());
        if self.over_limit() {
            self.current_decl = prev;
            return StructId(0);
        }
        let done = StructId(self.out.structs.len());
        let (name, span) = {
            let decl = self.struct_decls[id.0]
                .as_ref()
                .expect("a struct reached with arguments should be generic");
            (
                self.type_instance_name(&decl.name, args.get(), done.0),
                decl.span,
            )
        };
        self.charge_expansion((name.len() / STR_BYTES_PER_UNIT).saturating_sub(name_cost));
        self.current_decl = prev;
        if self.over_limit() {
            return StructId(0);
        }
        self.charge_expansion_for(GenericDecl::Struct(id), field_cost);
        if self.over_limit() {
            return StructId(0);
        }
        let s = Struct {
            name,
            span,
            instance: true,
            type_params: Vec::new(),
            fields: Vec::new(),
            counted: false,
            cycle: None,
            reaches: false,
            move_only: self.struct_decls[id.0]
                .as_ref()
                .is_some_and(|d| d.move_only),
        };
        self.out.structs.push(s);
        self.struct_uses.push(self.at);
        self.instances += 1;
        self.struct_ids.insert((id, args), done);
        self.work.push_back((
            self.user_at,
            Work::Struct {
                id: done,
                decl: id,
                args,
            },
        ));
        done
    }

    /// The output id of function `id` called with the concrete `args`, given and put on the
    /// worklist when first reached.
    fn function_id(&mut self, id: FuncId, args: TypeArgs) -> FuncId {
        if let Some(&done) = self.function_ids.get(&(id, args)) {
            return done;
        }
        if self.over_limit() {
            return FuncId(0);
        }
        let (owner, conformance, generic, name_cost) = {
            let decl = self.decls[id.0]
                .as_ref()
                .expect("a function reached with arguments should be generic or the prelude's");
            let name_cost = (decl.name.len() / STR_BYTES_PER_UNIT)
                .saturating_add(
                    decl.method
                        .as_ref()
                        .map_or(0, |m| m.len() / STR_BYTES_PER_UNIT),
                )
                .saturating_add(decl.conformance.map_or(0, |(interface, _)| {
                    self.out.interfaces[interface.0].name.len() / STR_BYTES_PER_UNIT
                }));
            (
                decl.owner,
                decl.conformance,
                !decl.type_params.is_empty(),
                name_cost,
            )
        };
        let prev = self.current_decl;
        if prev.is_none() && generic {
            self.current_decl = Some(GenericDecl::Func(id));
        }
        if generic {
            self.charge_expansion(name_cost);
        }
        if !self.over_limit() {
            self.reach(args.get());
        }
        let (owner, conformance) = if self.over_limit() {
            (None, None)
        } else {
            self.reach_method_types(owner, conformance, args)
        };
        if self.over_limit() {
            self.current_decl = prev;
            return FuncId(0);
        }
        let done = FuncId(self.functions.len());
        let (name, mut_first) = {
            let decl = self.decls[id.0]
                .as_ref()
                .expect("a function reached with arguments should be generic or the prelude's");
            (
                self.instance_name(decl, owner, conformance, args, done.0),
                first_mut(decl),
            )
        };
        if generic {
            self.charge_expansion((name.len() / STR_BYTES_PER_UNIT).saturating_sub(name_cost));
        }
        self.current_decl = prev;
        if self.over_limit() {
            return FuncId(0);
        }
        self.first_mut.push(mut_first);
        self.functions.push(None);
        if generic {
            self.instances += 1;
        }
        self.function_ids.insert((id, args), done);
        self.work.push_back((
            self.user_at,
            Work::Function {
                id: done,
                decl: id,
                args,
                name,
            },
        ));
        done
    }

    /// Instantiates `f`'s types and calls with `args`, its own type parameters' arguments.
    fn function(&mut self, f: &mut Function, args: TypeArgs) {
        for local in &mut f.locals {
            local.ty = self.ty(local.ty, args);
            if self.over_limit() {
                return;
            }
        }
        for slot in &mut f.env {
            slot.ty = self.ty(slot.ty, args);
            if self.over_limit() {
                return;
            }
        }
        f.ret = self.ty(f.ret, args);
        // The output's ids replace the checker's in the types a method names as its own.
        f.owner = f.owner.map(|ty| self.ty(ty, args));
        f.conformance = f.conformance.map(|(interface, types)| {
            let slice = types.get();
            let mut mapped = Vec::with_capacity(slice.len());
            for &ty in slice {
                mapped.push(self.ty(ty, args));
            }
            (interface, TypeArgs::intern(&mapped))
        });
        if self.failed() {
            return;
        }
        // The name is written whole.
        f.method = None;
        self.locals = mem::take(&mut f.locals);
        self.block(&mut f.body, args);
        f.locals = mem::take(&mut self.locals);
    }

    fn block(&mut self, block: &mut Block, args: TypeArgs) {
        if self.failed() {
            return;
        }
        block.ty = self.ty(block.ty, args);
        for stmt in &mut block.stmts {
            if self.failed() {
                return;
            }
            match stmt {
                Stmt::Let { init: e, .. } | Stmt::Expr(e) => self.expr(e, args),
                Stmt::Assign { place, value, .. }
                | Stmt::Append { place, value, .. }
                | Stmt::Push { place, value, .. }
                | Stmt::Compound { place, value, .. } => {
                    self.place(place, args);
                    self.expr(value, args);
                }
                Stmt::LetElse {
                    scrutinee,
                    else_block,
                    ..
                } => {
                    self.expr(scrutinee, args);
                    self.block(else_block, args);
                }
                Stmt::ForArray { iterable, body, .. } => {
                    self.expr(iterable, args);
                    self.block(body, args);
                }
                Stmt::ForIter { .. } => {
                    let Stmt::ForIter {
                        item,
                        mut iterable,
                        mut body,
                        spec,
                        span,
                        cover,
                    } = mem::replace(
                        stmt,
                        Stmt::Expr(Expr::new(ExprKind::Unit, Type::UNIT, Span::new(0, 0))),
                    )
                    else {
                        unreachable!("matched `Stmt::ForIter`");
                    };
                    let raw_source_ty = iterable.ty;
                    let mono_source_ty = self.ty(raw_source_ty, args);
                    if matches!(mono_source_ty.kind(), TypeKind::Array(_)) {
                        self.expr(&mut iterable, args);
                        self.block(&mut body, args);
                        *stmt = Stmt::ForArray {
                            item,
                            iterable,
                            body,
                            span,
                            cover,
                        };
                    } else {
                        let mut lowered = self.lower_for_iter(
                            item,
                            iterable,
                            body,
                            *spec,
                            raw_source_ty,
                            span,
                            cover,
                            args,
                        );
                        self.expr(&mut lowered, args);
                        *stmt = Stmt::Expr(lowered);
                    }
                }
            }
        }
        if self.failed() {
            return;
        }
        if let Some(value) = &mut block.value {
            self.expr(value, args);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "forwards all `Stmt::ForIter` fields into the lowered iterator loop IR in one place"
    )]
    fn lower_for_iter(
        &mut self,
        item: LocalId,
        iterable: Expr,
        body: Block,
        spec: ForIterSpec,
        raw_source_ty: Type,
        span: Span,
        cover: Option<Box<LoopCover>>,
        args: TypeArgs,
    ) -> Expr {
        let mono_iter_ty = self.ty(spec.iter_ty, args);
        let iter_local = LocalId(self.locals.len());
        self.locals.push(Local {
            name: None,
            ty: mono_iter_ty,
            mutable: true,
        });
        let iter_temp = LocalId(self.locals.len());
        self.locals.push(Local {
            name: None,
            ty: mono_iter_ty,
            mutable: true,
        });
        let source_span = iterable.span;
        let local_expr = |id| Expr::new(ExprKind::Local(id), spec.iter_ty, source_span);
        let init = Expr::new(
            ExprKind::InterfaceCall {
                interface: spec.iterable_interface,
                iargs: TypeArgs::intern(&[raw_source_ty]),
                method: spec.iter_method,
                types: TypeArgs::NONE,
                args: vec![iterable],
            },
            spec.iter_ty,
            source_span,
        );
        let opt_ty = Type::optional(spec.item_ty);
        let next_call = Expr::new(
            ExprKind::InterfaceCall {
                interface: spec.iterator_interface,
                iargs: TypeArgs::intern(&[spec.iter_ty]),
                method: spec.next_method,
                types: TypeArgs::NONE,
                args: vec![local_expr(iter_temp)],
            },
            opt_ty,
            source_span,
        );
        let back = Block {
            stmts: vec![Stmt::Assign {
                place: Place::Local(iter_local),
                value: local_expr(iter_temp),
                span: source_span,
                cover: Vec::new(),
            }],
            value: None,
            ty: Type::UNIT,
        };
        let next_expr = Expr::new(
            ExprKind::MutCall {
                call: Box::new(next_call),
                muts: vec![MutArg {
                    setup: Vec::new(),
                    temp: iter_temp,
                    read: local_expr(iter_local),
                    mode: MutArgMode::CopyIn,
                    span: source_span,
                }],
                back: Box::new(back),
                apart: Vec::new(),
                safe: None,
            },
            opt_ty,
            source_span,
        );
        let exit = Block {
            stmts: vec![Stmt::Expr(Expr::new(
                ExprKind::Break {
                    depth: 0,
                    value: None,
                },
                Type::NEVER,
                span,
            ))],
            value: None,
            ty: Type::NEVER,
        };
        let ty = body.ty;
        let branch = Expr::new(
            ExprKind::IfSome {
                origin: Box::new(IfSomeOrigin::IfLet),
                bind: item,
                scrutinee: Box::new(next_expr),
                then_block: body,
                else_block: Some(Box::new(exit)),
                cover: None,
            },
            ty,
            span,
        );
        let looped = Expr::new(
            ExprKind::Loop {
                body: Block {
                    stmts: Vec::new(),
                    value: Some(Box::new(branch)),
                    ty,
                },
                crossed: false,
                stashed: false,
                cover,
            },
            Type::UNIT,
            span,
        );
        Expr::new(
            ExprKind::Block(Block {
                stmts: vec![Stmt::Let {
                    local: iter_local,
                    init,
                }],
                value: Some(Box::new(looped)),
                ty: Type::UNIT,
            }),
            Type::UNIT,
            span,
        )
    }

    fn place(&mut self, place: &mut Place, args: TypeArgs) {
        match place {
            Place::Local(_) => {}
            Place::Index { base, index } => {
                self.place(base, args);
                self.expr(index, args);
            }
            Place::Some(base) | Place::StructField { base, .. } => self.place(base, args),
        }
    }

    /// `expr_kind`, with `at` at `e`: an instance that the types of `e` reach first has `e` for
    /// its first use. Each early return of `expr_kind` leaves `at` as `expr` found it.
    fn expr(&mut self, e: &mut Expr, args: TypeArgs) {
        if self.failed() {
            return;
        }
        let outer = self.at;
        if !e.span.in_prelude() {
            self.at = Some(e.span);
            self.user_at = self.at;
        }
        self.expr_kind(e, args);
        // `expr_kind` rewrites `kind` and the children in place, so the flag is set again.
        e.refresh_exits();
        self.at = outer;
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the walk reads in one place"
    )]
    fn expr_kind(&mut self, e: &mut Expr, args: TypeArgs) {
        use ExprKind as K;
        // An operator is lowered again before its types change to the output's ids: its operand
        // type decides, in the checked program's ids, whether a written conformance runs.
        match &mut e.kind {
            K::Equal { negated, lhs, rhs } => {
                let (negated, ty, eq) = (*negated, self.subst(lhs.ty, args), self.out.lang.eq);
                if self.failed() {
                    return;
                }
                if let Some(dispatch) = self.dispatch(ty, eq) {
                    let (lhs, rhs) = (Box::new(hole(lhs)), Box::new(hole(rhs)));
                    e.kind = lang::equal(dispatch, negated, lhs, rhs, e.span);
                } else if !matches!(lhs.kind, K::None) && !matches!(rhs.kind, K::None) {
                    // `x == None` tests presence, and runs no `eq`.
                    self.walk(ty, eq);
                }
            }
            K::Compare {
                operands,
                ops,
                cover,
            } => {
                let (operands, ops, cover) =
                    (mem::take(operands), mem::take(ops), mem::take(cover));
                e.kind = self.compare(operands, &ops, &cover, e.span, args);
            }
            K::ToAny(operand) => {
                // The table of an object or a boxed value reaches the methods that meet the
                // interface.
                let (source, target) = (self.subst(operand.ty, args), self.subst(e.ty, args));
                if self.failed() {
                    return;
                }
                if source == target {
                    // A type parameter that stands for the `any` type is already one.
                    let inner = hole(operand);
                    *e = inner;
                    return self.expr_kind(e, args);
                }
                if !matches!(source.kind(), TypeKind::Any(..)) {
                    self.table(source, target);
                }
            }
            K::Print { operand, .. } | K::Dbg { operand, .. } => {
                // The helper for a compound operand calls a written `to_string` at each part
                // that has one.
                let ty = self.subst(operand.ty, args);
                if self.failed() {
                    return;
                }
                if prints_by_helper(ty) {
                    self.walk(ty, self.out.lang.display);
                }
            }
            K::Assert {
                kind:
                    AssertKind::Compare {
                        op,
                        dispatch,
                        lhs,
                        rhs,
                    },
                ..
            } => {
                let ty = self.subst(lhs.ty, args);
                if self.failed() {
                    return;
                }
                let none_presence = matches!(lhs.kind, K::None) || matches!(rhs.kind, K::None);
                if none_presence {
                    let none_on_left = matches!(lhs.kind, K::None);
                    let negated = *op == AssertCompareOp::Ne;
                    *dispatch = AssertCompareDispatch::NonePresence {
                        negated,
                        none_on_left,
                    };
                } else {
                    let is_eq = matches!(op, AssertCompareOp::Eq | AssertCompareOp::Ne);
                    let iface = if is_eq {
                        self.out.lang.eq
                    } else {
                        self.out.lang.ord
                    };
                    match self.dispatch(ty, iface) {
                        Some(Dispatch::Method { func, types }) => {
                            *dispatch = AssertCompareDispatch::Method { func, types };
                        }
                        Some(Dispatch::Generated) | None => {
                            *dispatch = AssertCompareDispatch::Generated;
                            if is_eq {
                                self.walk(ty, self.out.lang.eq);
                            }
                        }
                    }
                }
                if prints_by_helper(ty) {
                    self.walk(ty, self.out.lang.display);
                }
            }
            K::Interpolate { parts, formats } => {
                for format in &mut *formats {
                    // A part of a type parameter's type pads as its type argument's does.
                    if let Some(pad) = format.pad.as_mut().filter(|pad| pad.by_type) {
                        let ty = self.subst(parts[format.part].ty, args);
                        if self.failed() {
                            return;
                        }
                        pad.align = if ty.is_number() {
                            Align::Right
                        } else {
                            Align::Left
                        };
                        pad.by_type = false;
                    }
                    // A part of a type parameter's type is laid out only if its type argument
                    // makes a group.
                    if format.pretty {
                        let ty = self.subst(parts[format.part].ty, args);
                        if self.failed() {
                            return;
                        }
                        format.pretty = makes_group(ty);
                    }
                }
                formats.retain(|format| !format.is_plain());
                // The helper for a compound part calls a written `to_string` at each part that
                // has one.
                for part in parts.iter() {
                    let ty = self.subst(part.ty, args);
                    if self.failed() {
                        return;
                    }
                    if prints_by_helper(ty) {
                        self.walk(ty, self.out.lang.display);
                    }
                }
            }
            _ => {}
        }
        e.ty = self.ty(e.ty, args);
        if self.failed() {
            return;
        }
        let ty = e.ty;
        match &mut e.kind {
            K::TypeName(ty) => {
                // Format before `self.output` turns `$ArrayIter<T>` into an argless instance name.
                let concrete = self.subst(*ty, args);
                let _ = self.output(concrete);
                if self.failed() {
                    return;
                }
                let shown =
                    crate::types::format_shown_type(concrete, &|head| self.head(head), &|id| {
                        self.head(Head::Struct(id)).starts_with('$')
                    });
                e.kind = K::Str(std::sync::Arc::from(shown));
            }
            K::Int(_)
            | K::Float(_)
            | K::Bool(_)
            | K::Char(_)
            | K::ByteStr(_)
            | K::Str(_)
            | K::None
            | K::Unit
            | K::Local(_)
            | K::ReadLine
            | K::Break { value: None, .. }
            | K::Continue { .. }
            | K::Return(None) => {}
            K::MainFailed { lines, left_out } => {
                self.expr(lines, args);
                self.expr(left_out, args);
            }
            K::Call {
                func,
                types,
                args: operands,
            } => {
                let call_args = self.subst_args(*types, args);
                if self.failed() {
                    return;
                }
                *func = self.function_id(*func, call_args);
                *types = TypeArgs::NONE;
                if self.failed() {
                    return;
                }
                self.exprs(operands, args);
            }
            K::FuncRef { func, types } | K::Closure { func, types, .. } => {
                let call_args = self.subst_args(*types, args);
                if self.failed() {
                    return;
                }
                *func = self.function_id(*func, call_args);
                *types = TypeArgs::NONE;
            }
            K::CallValue {
                callee,
                args: operands,
                ..
            } => {
                self.expr(callee, args);
                self.exprs(operands, args);
            }
            K::InterfaceCall {
                interface,
                iargs,
                method,
                types,
                args: operands,
            } => {
                // The conformance of the receiver's type, which the checker found a bound for.
                let checked = self.subst_args(*iargs, args);
                if self.failed() {
                    return;
                }
                let (receiver, rest) = (checked.get().split_first())
                    .map(|(&receiver, rest)| (receiver, TypeArgs::intern(rest)))
                    .expect("an interface call should name its receiver's type");
                // An `any` receiver calls through its table.
                if matches!(receiver.kind(), TypeKind::Any(..)) {
                    let Some(called) = self.output_slice(checked.get()) else {
                        return;
                    };
                    let mut operands = mem::take(operands);
                    self.exprs(&mut operands, args);
                    let info = &self.out.interfaces[interface.0];
                    let modes = (0..operands.len())
                        .map(|i| {
                            if i == 0 || info.is_move_param(*method, i - 1) {
                                DynArgMode::Owned
                            } else {
                                DynArgMode::MoveOnlyRead
                            }
                        })
                        .collect();
                    e.kind = K::DynCall {
                        interface: *interface,
                        iargs: called,
                        method: *method,
                        modes,
                        args: operands,
                    };
                    return;
                }
                // A `Display` that the compiler writes: also for a type whose written record fails
                // its bounds, which `find` would match.
                if *interface == self.out.lang.display
                    && self.dispatch(receiver, *interface).is_none()
                {
                    let [operand]: [Expr; 1] = mem::take(operands)
                        .try_into()
                        .expect("a call of `to_string` should have one operand");
                    e.kind = lang::to_string(operand);
                    return self.expr(e, args);
                }
                let Some((index, bindings)) = find(&self.conformances, *interface, receiver, rest)
                else {
                    // Copyable `Iterator` implies `Iterable` with `iter(self) -> Self`.
                    if *interface == self.out.lang.iterable {
                        let [mut operand]: [Expr; 1] = mem::take(operands)
                            .try_into()
                            .expect("a call of `iter` should have one operand");
                        self.expr(&mut operand, args);
                        *e = operand;
                        return;
                    }
                    // No written conformance covers the receiver: the checker proved that the
                    // compiler writes it, and the operator itself is the call.
                    let lang = self.out.lang;
                    let [lhs, rhs]: [Expr; 2] = mem::take(operands)
                        .try_into()
                        .expect("a call of `eq` or `less` should have two operands");
                    e.kind = if *interface == lang.eq {
                        lang::equal(
                            Dispatch::Generated,
                            false,
                            Box::new(lhs),
                            Box::new(rhs),
                            e.span,
                        )
                    } else {
                        debug_assert_eq!(
                            *interface, lang.ord,
                            "only `eq` and `less` should lower from a generated conformance"
                        );
                        K::Compare {
                            operands: vec![lhs, rhs],
                            ops: vec![CompareOp::Lt],
                            cover: Vec::new(),
                        }
                    };
                    return self.expr(e, args);
                };
                let found = self.conformances.get(*interface, index).methods[*method as usize];
                let own_args = self.subst_args(*types, args);
                if self.failed() {
                    return;
                }
                let (found, with) = match found {
                    crate::tir::Meets::Own(f) => {
                        // The conformance's parameters, then the requirement's own.
                        let mut with = bindings.get().to_vec();
                        with.extend_from_slice(own_args.get());
                        (f, with)
                    }
                    crate::tir::Meets::Default(f) => {
                        // The default body's parameters are `Self`, the interface's arguments,
                        // then the requirement's own. `checked` already holds `receiver` and
                        // `rest` after substitution and normalization.
                        let mut with = checked.get().to_vec();
                        with.extend_from_slice(own_args.get());
                        (f, with)
                    }
                };
                let func = self.function_id(found, TypeArgs::intern(&with));
                if self.failed() {
                    return;
                }
                let mut operands = mem::take(operands);
                self.exprs(&mut operands, args);
                e.kind = K::Call {
                    func,
                    types: TypeArgs::NONE,
                    args: operands,
                };
            }
            K::Variant {
                id, args: operands, ..
            } => {
                *id = crate::types::expect_enum(ty);
                self.exprs(operands, args);
            }
            K::Struct {
                id, args: operands, ..
            } => {
                *id = crate::types::expect_struct(ty);
                self.exprs(operands, args);
            }
            K::ArrayLit(operands)
            | K::Math { operands, .. }
            | K::Interpolate {
                parts: operands, ..
            }
            | K::Compare { operands, .. } => self.exprs(operands, args),
            K::DynCall { .. } => unreachable!("the checker should make no call through a table"),
            K::StructField { base: operand, .. }
            | K::ToAny(operand)
            | K::Wrap(operand)
            | K::Convert { operand, .. }
            | K::Print { operand, .. }
            | K::Dbg { operand, .. }
            | K::Panic(operand)
            | K::Len(operand)
            | K::Chars(operand)
            | K::Bytes(operand)
            | K::ToBytes { value: operand, .. }
            | K::FromBytes { bytes: operand, .. }
            | K::Words(operand)
            | K::Lines(operand)
            | K::FromChars(operand)
            | K::Unary { operand, .. }
            | K::Move { operand }
            | K::Break {
                value: Some(operand),
                ..
            }
            | K::Return(Some(operand)) => self.expr(operand, args),
            K::File {
                args: file_args, ..
            } => {
                for arg in file_args.iter_mut() {
                    self.expr(arg, args);
                }
            }
            K::Assert { kind, message, .. } => {
                match kind {
                    AssertKind::Bool(cond) => self.expr(cond, args),
                    AssertKind::Compare {
                        dispatch, lhs, rhs, ..
                    } => {
                        if let AssertCompareDispatch::Method { func, types } = dispatch {
                            let resolved = self.subst_args(*types, args);
                            if self.failed() {
                                return;
                            }
                            *func = self.function_id(*func, resolved);
                            *types = TypeArgs::NONE;
                            if self.failed() {
                                return;
                            }
                        }
                        self.expr(lhs, args);
                        self.expr(rhs, args);
                    }
                }
                if let Some(message) = message {
                    self.expr(message, args);
                }
            }
            K::Pop { place, .. } => self.place(place, args),
            K::ArrayFill { value: a, len: b }
            | K::Index { base: a, index: b }
            | K::Binary { lhs: a, rhs: b, .. }
            | K::Concat { lhs: a, rhs: b }
            | K::Equal { lhs: a, rhs: b, .. } => {
                self.expr(a, args);
                self.expr(b, args);
            }
            K::Slice {
                base, start, end, ..
            } => {
                self.expr(base, args);
                for bound in start.iter_mut().chain(end) {
                    self.expr(bound, args);
                }
            }
            K::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                for clause in clauses {
                    self.expr(clause.expr_mut(), args);
                }
                self.block(then_block, args);
                if let Some(block) = else_block {
                    self.block(block, args);
                }
            }
            K::IfSome {
                scrutinee: first,
                then_block,
                else_block,
                ..
            } => {
                self.expr(first, args);
                self.block(then_block, args);
                if let Some(block) = else_block {
                    self.block(block, args);
                }
            }
            K::Is { scrutinee, .. } => self.expr(scrutinee, args),
            K::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, args);
                for arm in arms {
                    self.arm(arm, args);
                }
            }
            K::Loop { body: block, .. } | K::Block(block) => self.block(block, args),
            K::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                if let Some(safe) = safe {
                    self.place(&mut safe.place, args);
                    self.block(&mut safe.lets, args);
                }
                for m in muts.iter_mut() {
                    for stmt in &mut m.setup {
                        let mut wrap = Block {
                            stmts: vec![mem::replace(
                                stmt,
                                Stmt::Expr(Expr::new(ExprKind::Unit, Type::UNIT, Span::new(0, 0))),
                            )],
                            value: None,
                            ty: Type::UNIT,
                        };
                        self.block(&mut wrap, args);
                        *stmt = wrap
                            .stmts
                            .pop()
                            .expect("setup statement wrapper should hold one statement");
                    }
                    self.expr(&mut m.read, args);
                }
                for test in apart.iter_mut() {
                    for (lhs, rhs) in &mut test.pairs {
                        self.expr(lhs, args);
                        self.expr(rhs, args);
                    }
                }
                self.expr(call, args);
                if self.failed() {
                    return;
                }
                // A call through a table does not know its callee: it flags the temporaries.
                if let K::DynCall {
                    args: operands,
                    modes,
                    ..
                } = &mut call.kind
                {
                    let mut rest = muts.iter().peekable();
                    for (mode, operand) in modes.iter_mut().zip(operands.iter()) {
                        if rest
                            .next_if(|m| matches!(operand.kind, K::Local(l) if l == m.temp))
                            .is_some()
                        {
                            *mode = DynArgMode::Mut;
                        }
                    }
                }
                self.block(back, args);
            }
        }
    }

    /// Marks `e`, a `MutCall`, when its receiver is a `mut` part and the callee that mono picked
    /// takes plain `self`. Safe `?.` calls record `safe.plain` and drop part 0; non-safe calls
    /// keep part 0 in `MutCall` as `MutArgMode::Plain` so `mir` lowering preserves argument order.
    fn plain_receiver(e: &mut Expr, first_mut: &[bool]) {
        use ExprKind as K;
        let K::MutCall {
            call,
            muts,
            back,
            apart,
            safe,
        } = &mut e.kind
        else {
            return;
        };
        let K::Call { func, args, .. } = &mut call.kind else {
            return;
        };
        let receiver = match (args.first(), muts.first()) {
            (Some(arg), Some(m)) => matches!(arg.kind, K::Local(l) if l == m.temp),
            _ => false,
        };
        if !receiver || first_mut[func.0] {
            return;
        }
        debug_assert_eq!(
            back.stmts.len(),
            muts.len(),
            "the store-back should hold one statement per part"
        );
        if let Some(safe) = safe {
            let part = muts.remove(0);
            back.stmts.remove(0);
            for test in apart.iter_mut() {
                debug_assert_ne!(
                    test.first, 0,
                    "the checker should emit no `apart` entry for a safe receiver"
                );
                test.first -= 1;
                test.second -= 1;
            }
            debug_assert!(
                part.setup.is_empty(),
                "a safe receiver should bind its indexes in the outer block, not `setup`"
            );
            safe.plain = Some(part.temp);
            return;
        }
        muts[0].mode = MutArgMode::Plain;
        back.stmts[0] = Stmt::Expr(Expr::new(K::Unit, Type::UNIT, muts[0].span));
        apart.retain(|test| test.first != 0);
    }

    /// `holds` over the checked program's ids.
    fn holds(&mut self, ty: Type, interface: InterfaceId) -> Holds {
        let src = Source {
            conformances: &self.conformances,
            enums: &self.input_payloads,
            structs: &self.input_structs,
            move_only_enums: self.input_move_only_enums.as_slice(),
            move_only_structs: self.input_move_only_structs.as_slice(),
            lang: self.out.lang,
            interfaces: self.out.interfaces.as_slice(),
        };
        holds(&mut self.decide, &src, ty, interface, TypeArgs::NONE)
    }

    /// The method that a written conformance of `interface` runs for `ty`, as the call that the
    /// operator makes of it.
    fn dispatch(&mut self, ty: Type, interface: InterfaceId) -> Option<Dispatch> {
        if !matches!(ty.kind(), TypeKind::Enum(..) | TypeKind::Struct(..)) {
            return None;
        }
        match self.holds(ty, interface) {
            Holds::Written(k, stands) => Some(Dispatch::Method {
                func: self.conformances.get(interface, k).methods[0].func(),
                types: stands,
            }),
            Holds::Generated | Holds::No => None,
        }
    }

    /// A comparison on a type that `mono` knows: a class or an enum with a written `Ord` is a call
    /// of its `less` for each link, and a chain of `string`s binds each operand once. A number
    /// keeps its node.
    fn compare(
        &mut self,
        operands: Vec<Expr>,
        ops: &[CompareOp],
        cover: &[crate::tir::BranchCover],
        span: Span,
        args: TypeArgs,
    ) -> ExprKind {
        let ty = self.subst(operands[0].ty, args);
        if self.failed() {
            return ExprKind::Unit;
        }
        let dispatch = (self.dispatch(ty, self.out.lang.ord)).unwrap_or(Dispatch::Generated);
        let before = self.locals.len();
        let mut cx = Cx {
            locals: &mut self.locals,
        };
        let kind = lang::ordered(&mut cx, dispatch, ty, operands, ops, span, cover);
        self.charge_expansion(self.locals.len() - before);
        if self.failed() {
            return kind;
        }
        // The locals that the lowering made have the checked program's types.
        for i in before..self.locals.len() {
            let local_ty = self.locals[i].ty;
            self.locals[i].ty = self.ty(local_ty, args);
        }
        kind
    }

    /// Reaches the written conformances of `interface` that the helper for an operand of the
    /// checked type `ty` may call: the output gets one record for each type in `ty`, through its
    /// parts, that a written conformance holds for, and the methods are instantiated.
    fn walk(&mut self, ty: Type, interface: InterfaceId) {
        let mut stack = vec![(ty, self.current_decl)];
        while let Some((ty, owner)) = stack.pop() {
            if self.failed() {
                return;
            }
            let item_decl = match ty.kind() {
                TypeKind::Enum(id, args) if args != TypeArgs::NONE => Some(GenericDecl::Enum(id)),
                TypeKind::Struct(id, args) if args != TypeArgs::NONE => {
                    Some(GenericDecl::Struct(id))
                }
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
                TypeKind::Enum(..)
                | TypeKind::Struct(..)
                | TypeKind::Any(..)
                | TypeKind::Function(..)
                | TypeKind::Array(_)
                | TypeKind::Optional(_)
                | TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..)
                | TypeKind::Assoc(..) => None,
            };
            let child_owner = item_decl.or(owner);
            let has_generic = self.current_decl.is_some() || child_owner.is_some();
            let key = (ty, interface);
            match self.walked.get(&key) {
                Some(&true) => continue,
                Some(&false) if !has_generic => continue,
                _ => {}
            }
            let prev_accounted = self.walked.insert(key, has_generic);
            #[cfg(test)]
            WALK_VISITS.set(WALK_VISITS.get() + 1);
            let outer_at = self.at;
            let prev_decl = self.current_decl;
            self.at = None;
            if prev_decl.is_none() {
                self.current_decl = owner.or(item_decl);
            }
            self.output(ty);
            self.at = outer_at;
            self.current_decl = prev_decl;
            if self.failed() {
                return;
            }
            if matches!(ty.kind(), TypeKind::Enum(..) | TypeKind::Struct(..))
                && let Holds::Written(k, stands) = self.holds(ty, interface)
            {
                if prev_accounted.is_none() {
                    self.record(ty, interface, k, stands);
                }
                continue;
            }
            parts(
                &self.conformances,
                (&self.input_payloads, &self.input_structs),
                ty,
                &mut |part| {
                    #[cfg(test)]
                    WALK_PART_VISITS.set(WALK_PART_VISITS.get() + 1);
                    stack.push((part, child_owner));
                },
            );
        }
    }

    /// Adds to the output the record of the written conformance `k` of `interface` for the
    /// checked type `ty`, in the output's ids, with its methods instantiated.
    fn record(&mut self, ty: Type, interface: InterfaceId, k: usize, stands: TypeArgs) {
        let c = self.conformances.get(interface, k);
        let (target_ty, iargs, methods) = (c.target, c.args, c.methods.clone());
        let mut lowered = Vec::with_capacity(methods.len());
        for method in methods {
            let func = match method {
                crate::tir::Meets::Own(f) => self.function_id(f, stands),
                crate::tir::Meets::Default(f) => {
                    let target_sub = self.subst(target_ty, stands);
                    if self.failed() {
                        return;
                    }
                    let iargs_sub = self.subst_args(iargs, stands);
                    if self.failed() {
                        return;
                    }
                    let mut with = vec![target_sub];
                    with.extend_from_slice(iargs_sub.get());
                    self.function_id(f, TypeArgs::intern(&with))
                }
            };
            lowered.push(crate::tir::Meets::Own(func));
        }
        let target = self.output(ty);
        if self.failed() {
            return;
        }
        self.out.conformances.add(
            interface,
            Conformance {
                type_params: 0,
                target,
                args: TypeArgs::NONE,
                methods: lowered,
                assoc: Vec::new(),
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
    }

    fn arm(&mut self, arm: &mut Arm, args: TypeArgs) {
        if let Some(guard) = &mut arm.guard {
            self.expr(guard, args);
        }
        self.block(&mut arm.body, args);
    }

    fn exprs(&mut self, exprs: &mut [Expr], args: TypeArgs) {
        for e in exprs {
            if self.failed() {
                return;
            }
            self.expr(e, args);
        }
    }
}

/// Static expansion cost of one generic function declaration.
fn static_function_cost(f: &Function) -> usize {
    let mut cost = f.locals.iter().fold(0usize, |acc, local| {
        acc.saturating_add(1).saturating_add(
            local
                .name
                .as_ref()
                .map_or(0, |n| n.len() / STR_BYTES_PER_UNIT),
        )
    });
    f.body.visit_nodes(&mut |node| {
        cost = cost.saturating_add(1);
        match node {
            Node::Stmt => {}
            Node::Expr(e) => {
                if let ExprKind::Str(text)
                | ExprKind::Dbg { text, .. }
                | ExprKind::Assert { text, .. } = &e.kind
                {
                    cost = cost.saturating_add(text.len() / STR_BYTES_PER_UNIT);
                } else if let ExprKind::ByteStr(bytes) = &e.kind {
                    cost = cost.saturating_add(bytes.len() / STR_BYTES_PER_UNIT);
                } else if let ExprKind::Interpolate { parts, .. } = &e.kind {
                    cost = cost.saturating_add(INTERPOLATE_PART_EXTRA.saturating_mul(parts.len()));
                }
            }
            Node::Pattern(p) => {
                if let PatternKind::Str(text) = &p.kind {
                    cost = cost.saturating_add(text.len() / STR_BYTES_PER_UNIT);
                }
            }
        }
    });
    cost
}

/// Whether the first parameter of `f` is `mut`: for a method, whether it takes `mut self`.
fn first_mut(f: &Function) -> bool {
    f.params.first().is_some_and(|p| f.locals[p.0].mutable)
}

/// The expression `expr` holds, which moves out; a placeholder stays, which `mono` overwrites.
fn hole(expr: &mut Expr) -> Expr {
    let span = expr.span;
    mem::replace(expr, Expr::new(ExprKind::None, Type::UNIT, span))
}

/// Asserts that no type in `program` names a type parameter or holds type arguments: `mir` and
/// codegen read neither, so one left behind would be miscounted or mislaid silently.
fn assert_concrete(program: &Program) {
    let struct_fields = program.structs.iter().flat_map(|s| &s.fields).map(|p| p.ty);
    let payloads = (program.enums.iter())
        .flat_map(|e| &e.variants)
        .flat_map(|v| &v.fields)
        .map(|p| p.ty);
    for ty in struct_fields.chain(payloads) {
        assert!(
            concrete(ty),
            "mono should leave no generic field type: {ty:?}"
        );
    }
    for f in &program.functions {
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        let mut blocks = vec![&f.body];
        for e in &exprs {
            match &e.kind {
                ExprKind::If {
                    then_block,
                    else_block,
                    ..
                }
                | ExprKind::IfSome {
                    then_block,
                    else_block,
                    ..
                } => blocks.extend(
                    [Some(then_block), else_block.as_deref()]
                        .into_iter()
                        .flatten(),
                ),
                ExprKind::Match { arms, .. } => blocks.extend(arms.iter().map(|arm| &arm.body)),
                ExprKind::Loop { body: block, .. } | ExprKind::Block(block) => blocks.push(block),
                ExprKind::MutCall { back, safe, .. } => {
                    if let Some(safe) = safe {
                        blocks.push(&safe.lets);
                    }
                    blocks.push(back);
                }
                _ => {}
            }
        }
        let types = exprs
            .iter()
            .map(|e| e.ty)
            .chain(f.locals.iter().map(|l| l.ty));
        let types = types.chain(blocks.iter().map(|b| b.ty));
        for ty in types.chain([f.ret]) {
            assert!(
                concrete(ty),
                "mono should leave no generic type in {}: {ty:?}",
                f.name
            );
        }
        for e in exprs {
            if let ExprKind::Call { types, .. } = e.kind {
                assert_eq!(
                    types,
                    TypeArgs::NONE,
                    "mono should leave no call's arguments in {}",
                    f.name
                );
            }
            assert!(
                !matches!(e.kind, ExprKind::InterfaceCall { .. }),
                "mono should leave no interface call in {}",
                f.name
            );
        }
    }
    for s in &program.structs {
        assert!(
            s.type_params.is_empty(),
            "mono should leave no generic struct: {}",
            s.name
        );
    }
    for e in &program.enums {
        assert!(
            e.type_params.is_empty(),
            "mono should leave no generic enum: {}",
            e.name
        );
    }
    for f in &program.functions {
        assert!(
            f.type_params.is_empty(),
            "mono should leave no generic function: {}",
            f.name
        );
    }
}

/// Whether `ty` names no type parameter and holds no type arguments, at any depth.
fn concrete(ty: Type) -> bool {
    match ty.kind() {
        TypeKind::Infer(_) => {
            unreachable!("the checker's write_back should leave no inference variable")
        }
        TypeKind::Param(..) | TypeKind::Assoc(..) => false,
        TypeKind::Enum(_, args) | TypeKind::Struct(_, args) => args == TypeArgs::NONE,
        TypeKind::Any(_, args) => args.get().iter().all(|&arg| concrete(arg)),
        TypeKind::Function(params, ret, _) => {
            params.get().iter().all(|&arg| concrete(arg)) && concrete(ret)
        }
        TypeKind::Array(inner) | TypeKind::Optional(inner) => concrete(inner),
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never => true,
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::fmt::Write as _;

    use rustc_hash::FxHashSet;

    use super::*;
    use crate::check::check_alone;
    use crate::parser::parse_ok;
    use crate::tir::InterfaceId;
    use crate::types::NAME_LIMIT;

    /// The program of the wrapper chain: `a{k}` is `a{k-1}` wrapped in one more array, so its type
    /// is `k` arrays deep and the `n` types of the chain are all distinct.
    fn wrapper_chain(n: usize) -> String {
        let mut src =
            String::from("fn wrap<T>(t: T) -> [T] {\n    [t]\n}\nfn main() {\n    let a0 = 1\n");
        for k in 1..=n {
            writeln!(src, "    let a{k} = wrap(a{})", k - 1)
                .expect("writing to a `String` should succeed");
        }
        src + "}\n"
    }

    /// `mono` reads each type of the wrapper chain a bounded number of times, whatever its depth:
    /// a type `k` arrays deep is met again, and a walk down it on each meeting costs `k`. The
    /// count is `types::READS`, each read of a kind, so a walk anywhere in `mono` shows in it. It
    /// starts at `Mono::run`, which the debug check of the output (`assert_concrete`) does not
    /// enter. The name of an instance is cut at `NAME_LIMIT`, so the reads for each wrapper grow
    /// with its depth only up to that limit. The sizes are 400, 800 and 1200 wrappers, past it.
    /// Names stop growing at about 126 wrappers (`NAME_LIMIT` is 256, and each level takes two
    /// bytes), and 400 is about three times that.
    #[test]
    fn mono_should_read_each_type_of_a_wrapper_chain_a_bounded_number_of_times() {
        use crate::types::READS;

        let reads = |n| {
            let src = wrapper_chain(n);
            let (program, diagnostics) = check_alone(&parse_ok(&src), &src, &[]);
            let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
            READS.set(0);
            Mono::new(program)
                .run()
                .unwrap_or_else(|found| panic!("{found:?}"));
            READS.get()
        };
        let (a, b, c) = (reads(400), reads(800), reads(1200));
        crate::mir::tests::assert_near_linear(a, b, c);
    }

    /// A chain of interfaces `I1` to `In`, each of which inherits the two before it, a class `C`
    /// that conforms to the last, and a `main` that converts a `C` to an `any In` and calls its
    /// last requirement: `2^n` paths lead from `In` to `I1`, and `n` interfaces are in the
    /// chain.
    fn diamond(n: usize) -> String {
        let mut src = String::from("interface I1 {\n    fn f1(self)\n}\n");
        src.push_str("interface I2: I1 {\n    fn f2(self)\n}\n");
        for k in 3..=n {
            let _ = writeln!(
                src,
                "interface I{k}: I{}, I{} {{\n    fn f{k}(self)\n}}",
                k - 1,
                k - 2
            );
        }
        let _ = writeln!(src, "struct C: I{n} {{");
        for k in 1..=n {
            let _ = writeln!(src, "    fn f{k}(self) {{}}");
        }
        let _ = write!(
            src,
            "}}\nfn main() {{\n    let x: any I{n} = C()\n    x.f{n}()\n}}"
        );
        src
    }

    /// A conversion to `any I` makes a table for `I`, one for each interface that it inherits, and
    /// one for `Display`, each once: a chain of thirty interfaces, each inheriting the two before
    /// it, makes thirty-one tables, not a table for each of its `2^30` paths.
    #[test]
    fn a_conversion_should_make_one_table_for_each_inherited_interface() {
        TABLES.set(0);
        let program = instantiated(&diamond(30));
        assert_eq!(TABLES.get(), 31);
        assert_eq!(program.any_tables.len(), 31);
        // The layout of `any I30` holds each interface once, and `Display` after them.
        let widest = program.any_layouts.iter().map(|l| l.interfaces.len()).max();
        assert_eq!(widest, Some(31));
    }

    /// A chain of `n` interfaces: `I0` has a method, each `Ik` inherits `I(k-1)` and has none, and
    /// a class conforms to the last one, which a conversion and a call use.
    fn chain(n: usize) -> String {
        let mut src = String::from("interface I0 {\n    fn f(self)\n}\n");
        for k in 1..n {
            let _ = writeln!(src, "interface I{k}: I{} {{}}", k - 1);
        }
        let _ = write!(
            src,
            "struct C: I{} {{\n    fn f(self) {{}}\n}}\nfn main() {{\n    let x: any I{} = C()\n    x.f()\n}}",
            n - 1,
            n - 1
        );
        src
    }

    /// The work of the tables for a chain of `n` interfaces: the entries resolved, the interfaces
    /// added to a layout, and the slots that the output holds, which are the entries and upcast
    /// pointers of every table.
    fn table_work(n: usize) -> (usize, usize, usize) {
        ENTRIES.set(0);
        LAYOUT_STEPS.set(0);
        let program = instantiated(&chain(n));
        let slots = program
            .any_layouts
            .iter()
            .map(|l| l.interfaces.len())
            .sum::<usize>()
            + (program.any_tables.iter())
                .map(|table| table.methods.iter().map(Vec::len).sum::<usize>())
                .sum::<usize>();
        (ENTRIES.get(), LAYOUT_STEPS.get(), slots)
    }

    /// A table holds the slots of every interface that it inherits, so a chain of `n` interfaces
    /// has `n` squared slots in all. The work stays linear in them: each interface's entries are
    /// resolved once for the class, and each layout is a walk of its own closure, no more.
    #[test]
    fn the_tables_of_a_chain_should_cost_in_proportion_to_their_slots() {
        let [(e1, l1, s1), (e2, l2, s2), (e3, l3, s3)] = [16, 32, 48].map(table_work);
        // One entry list for each interface and `Display`, however many tables hold it.
        assert_eq!([e1, e2, e3], [17, 33, 49]);
        // The layouts add `k` interfaces each, for each `k` up to `n`, and one for `Display`.
        assert_eq!([l1, l2, l3], [137, 529, 1177]);
        // The output is the slots, and the layouts are part of them.
        for (layout, slots) in [(l1, s1), (l2, s2), (l3, s3)] {
            assert!(layout <= slots, "{layout} layout steps for {slots} slots");
        }
        // The slots grow with the square of the chain; the work, with the slots.
        assert!(s2 < 5 * s1 && s3 < 9 * s1, "{s1}, {s2}, {s3} slots");
    }

    /// The methods of the table of a converted class are instantiated, though nothing calls them.
    #[test]
    fn a_conversion_should_reach_the_methods_of_the_table() {
        let program = instantiated(
            "interface Run {\n    fn run(self)\n    fn stop(self)\n}\nstruct C: Run {\n    fn run(self) {}\n    fn stop(self) {}\n}\nfn main() {\n    let r: any Run = C()\n    r.run()\n}",
        );
        let names = function_names(&program);
        assert!(
            names.contains(&"C.run") && names.contains(&"C.stop"),
            "{names:?}"
        );
        // The table for `any Run` holds both methods, then the `to_string` that the compiler
        // writes; the table for `any Display` holds that one alone.
        let lengths: Vec<Vec<usize>> = (program.any_tables.iter())
            .map(|table| table.methods.iter().map(Vec::len).collect())
            .collect();
        assert!(
            lengths.contains(&vec![2, 1]) && lengths.contains(&vec![1]),
            "{lengths:?}"
        );
    }

    /// The program `front_end` gives for `src`, which checks without an error.
    fn instantiated(src: &str) -> Program {
        let (program, diagnostics) = crate::front_end::front_end(src);
        program.unwrap_or_else(|| panic!("{diagnostics:?}"))
    }

    fn function_names(program: &Program) -> Vec<&str> {
        program.functions.iter().map(|f| f.name.as_str()).collect()
    }

    fn struct_names(program: &Program) -> Vec<&str> {
        program.structs.iter().map(|s| s.name.as_str()).collect()
    }

    const FIRST: &str =
        "fn first<T>(xs: [T]) -> T? {\n    if xs.len() > 0 { xs[0] } else { None }\n}";

    /// The names of `program`'s functions, structs and enums.
    fn all_names(program: &Program) -> Vec<&str> {
        let enums = program.enums.iter().map(|e| e.name.as_str());
        let mut names = function_names(program);
        names.extend(struct_names(program).into_iter().chain(enums));
        names
    }

    /// `f{i}` calls `f{i+1}` with `P(a: x, b: Q.V(x))`, so the argument of `f25` is a type
    /// whose text, written whole, has 2^24 leaves. The enum `Q` grows with it.
    #[test]
    fn instance_names_should_stay_bounded() {
        let mut src =
            String::from("struct P<A, B> {\n    a: A\n    b: B\n}\nenum Q<A> {\n    V(A)\n}\n");
        for i in 1..=24 {
            writeln!(
                src,
                "fn f{i}<T>(x: T) -> i64 {{ f{}(P(a: x, b: Q.V(x))) }}",
                i + 1
            )
            .expect("writing to a `String` should succeed");
        }
        src += "fn f25<T>(x: T) -> i64 { 1 }\nfn main() {\n    f1(1)\n}";
        let program = instantiated(&src);
        let names = all_names(&program);
        for name in &names {
            assert!(name.len() <= NAME_LIMIT + 64, "{name}");
        }
        let distinct: FxHashSet<&str> = names.iter().copied().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        assert!(names.contains(&"f1<i64>"), "{names:?}");
        assert!(names.contains(&"P<i64, Q<i64>>"), "{names:?}");
        assert!(names.contains(&"Q<i64>"), "{names:?}");
        assert!(
            names
                .iter()
                .any(|name| name.starts_with("Q<") && name.contains("..."))
        );
    }

    /// A `#` part of a type parameter keeps its row at a type argument that may make a group and
    /// loses it at one that writes one piece, so the instance has the `tir` of a part without `#`.
    #[test]
    fn a_hash_part_of_a_type_parameter_should_keep_its_row_only_in_an_instance_with_a_group() {
        let program = instantiated(
            "fn g<T>(x: T) -> string {\n    \"{x:#}\"\n}\nfn main() {\n    \
             print(g(1) + g(\"s\") + g([1]))\n}",
        );
        let text = program.to_string();
        for (instance, row) in [("g<i64>", false), ("g<string>", false), ("g<[i64]>", true)] {
            let rest = text
                .split_once(&format!("(fn {instance} "))
                .unwrap_or_else(|| panic!("{instance} in {text}"))
                .1;
            let function = rest.split("(fn ").next().unwrap_or(rest);
            assert_eq!(function.contains("(fmt x#0 \"#\")"), row, "{function}");
            assert_eq!(function.contains("(fmt"), row, "{function}");
        }
    }

    /// The struct name is longer than `NAME_LIMIT`. The two instances of `g`, `P`, and `P.m`
    /// agree in their first `NAME_LIMIT` bytes. They differ only in their last argument.
    #[test]
    fn cut_names_should_stay_distinct() {
        let long = format!("A{}", "a".repeat(300));
        let program = instantiated(&format!(
            "struct {long} {{\n    x: i64\n}}\nstruct P<A, B> {{\n    a: A\n    b: B\n    fn m(self) -> i64 {{ 1 }}\n}}\n\
             fn g<T>(x: T) -> i64 {{ 1 }}\nfn main() {{\n    let p = P(a: {long}(x: 1), b: 1)\n    \
             let q = P(a: {long}(x: 1), b: \"s\")\n    print(g(p) + g(q) + p.m() + q.m() + g(1))\n}}"
        ));
        let functions = function_names(&program);
        let structs = struct_names(&program);
        for (names, count) in [(&functions, 4), (&structs, 2)] {
            let cut: Vec<(usize, &str)> = (names.iter().copied().enumerate())
                .filter(|(_, name)| name.contains("..."))
                .collect();
            assert_eq!(cut.len(), count, "{names:?}");
            let distinct: FxHashSet<&str> = cut.iter().map(|&(_, name)| name).collect();
            assert_eq!(distinct.len(), count, "{names:?}");
            for (id, name) in cut {
                assert!(name.ends_with(&format!("#{id}")), "{name} at {id}");
            }
        }
        // A name under the limit gets no `#`.
        assert!(functions.contains(&"g<i64>"), "{functions:?}");
        for name in functions.iter().chain(&structs) {
            assert_eq!(name.contains('#'), name.contains("..."), "{name}");
        }
    }

    /// The printed function `name` of the program `instantiated` gives for `src`.
    fn printed_function(src: &str, name: &str) -> String {
        let printed = instantiated(src).to_string();
        let head = format!("(fn {name} ");
        printed
            .lines()
            .find(|line| line.starts_with(&head))
            .unwrap_or_else(|| panic!("no `{name}` in\n{printed}"))
            .to_string()
    }

    /// An operator in a generic body is lowered again for each type argument: a number keeps its
    /// `Compare` (so a generic `>` on `f64` is IEEE), a class with a written `Ord` gets a call of
    /// its `less`, and the same for `==`.
    #[test]
    fn generic_operators_should_be_lowered_again_for_their_type_argument() {
        let src = "struct Circle: Eq, Ord {\n    r: i64\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n    fn less(self, other: Self) -> bool { self.r < other.r }\n}\n\
                   fn bigger<T: Ord>(a: T, b: T) -> bool {\n    a > b\n}\n\
                   fn same<T: Eq>(a: T, b: T) -> bool {\n    a == b\n}\n\
                   fn main() {\n    let c = Circle(r: 1)\n    print(bigger(1.5, 2.5))\n    print(bigger(c, c))\n    print(same(1, 2))\n    print(same(c, c))\n}";
        let number = printed_function(src, "bigger<f64>");
        assert!(number.contains("(> a#0 b#1)"), "{number}");
        let class = printed_function(src, "bigger<Circle>");
        assert!(class.contains("(call Circle.less b#1 a#0)"), "{class}");
        let scalar = printed_function(src, "same<i64>");
        assert!(scalar.contains("(== a#0 b#1)"), "{scalar}");
        let object = printed_function(src, "same<Circle>");
        assert!(object.contains("(call Circle.eq a#0 b#1)"), "{object}");
    }

    /// A chain of three keeps one node for numbers, and binds each `string` once, as the checker
    /// does for a `string` chain; two operands keep one node for either.
    #[test]
    fn generic_chains_should_keep_their_shape_for_each_type_argument() {
        let src = "fn between<T: Ord>(a: T, b: T, c: T) -> bool {\n    a < b < c\n}\n\
                   fn below<T: Ord>(a: T, b: T) -> bool {\n    a < b\n}\n\
                   fn main() {\n    print(between(1, 2, 3))\n    print(between(\"a\", \"b\", \"c\"))\n    print(below(\"a\", \"b\"))\n    print(below(1, 2))\n}";
        let number = printed_function(src, "between<i64>");
        assert!(number.contains("(< a#0 b#1 < c#2)"), "{number}");
        let text = printed_function(src, "between<string>");
        assert!(text.contains("(&& (< #"), "{text}");
        for name in ["below<string>", "below<i64>"] {
            let two = printed_function(src, name);
            assert!(two.contains("(< a#0 b#1)"), "{two}");
        }
    }

    /// `x == None` tests presence and calls no `eq`, so it reaches no written conformance: the
    /// output holds no record for the struct that `x` holds, and `x == x` makes one.
    #[test]
    fn equality_with_none_should_make_no_record() {
        let decl = "struct Circle: Eq {\n    r: i64\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n}\n\
                     fn same<T: Eq>(x: T?, y: T?) -> bool {\n    x == y\n}\n\
                     fn missing<T: Eq>(x: T?) -> bool {\n    x == None\n}\n";
        let records = |main: &str| {
            let program = instantiated(&format!("{decl}fn main() {{\n    {main}\n}}"));
            program.conformances.iter().count()
        };
        assert_eq!(records("print(missing(Circle(r: 1)))"), 0);
        assert_eq!(records("print(same(Circle(r: 1), Circle(r: 2)))"), 1);
    }

    #[test]
    fn each_argument_list_should_be_instantiated_once() {
        let program = instantiated(&format!(
            "{FIRST}\nfn main() {{\n    let a = first([1])\n    let b = first([2, 3])\n    let c = first([\"s\"])\n}}"
        ));
        assert_eq!(
            function_names(&program),
            ["main", "first<i64>", "first<string>"]
        );
    }

    /// A queue takes `a`'s body before `b`'s, so `c` is reached before `d`; a stack would take
    /// `b`'s first. Class fields come before any function body.
    #[test]
    fn instantiations_should_follow_the_worklist_order() {
        let program = instantiated(
            "fn a<T>(x: T) { c(x) }\nfn b<T>(x: T) { d(x) }\nfn c<T>(x: T) {}\nfn d<T>(x: T) {}\n\
             fn main() {\n    a(1)\n    b(2)\n}",
        );
        assert_eq!(
            function_names(&program),
            ["main", "a<i64>", "b<i64>", "c<i64>", "d<i64>"]
        );
        let program = instantiated(
            "struct Box<T> {\n    v: T\n}\nstruct Holder {\n    b: Box<i64>\n}\n\
             fn main() {\n    let b = Box(v: \"a\")\n}",
        );
        assert_eq!(
            struct_names(&program),
            ["Holder", "Box<i64>", "Box<string>"]
        );
        // Enum payloads come before any function body.
        let program = instantiated(
            "enum S {\n    A(Box<i64>)\n}\nstruct Box<T> {\n    v: T\n}\n\
             fn main() {\n    let b = Box(v: \"a\")\n}",
        );
        assert_eq!(struct_names(&program), ["Box<i64>", "Box<string>"]);
        // An instance inside a type argument comes before the instance that takes it.
        let program = instantiated(
            "struct Box<T> {\n    v: T\n}\nfn main() {\n    let b = Box(v: Box(v: 1))\n}",
        );
        assert_eq!(struct_names(&program), ["Box<i64>", "Box<Box<i64>>"]);
    }

    #[test]
    fn no_type_parameter_should_survive_instantiation() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).expect("tests/run should be readable") {
            let path = entry.expect("a directory entry should be readable").path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !(name.starts_with("generic_") && path.extension().is_some_and(|e| e == "sisu")) {
                continue;
            }
            seen += 1;
            let src = std::fs::read_to_string(&path).expect("a case should be readable");
            assert_concrete(&instantiated(&src));
        }
        assert!(seen >= 3, "only {seen} generic_ cases in {dir}");
    }

    #[test]
    fn methods_should_be_instantiated_on_demand() {
        let program = instantiated(
            "struct C<T> {\n    v: T\n    fn up(self) -> C<[T]> { C(v: [self.v]) }\n}\n\
             fn main() {\n    let c = C(v: 1).up()\n}",
        );
        assert_eq!(function_names(&program), ["main", "C<i64>.up"]);
        // `main`'s local `c` is a `C<[i64]>`, and a function's locals come before its body.
        assert_eq!(struct_names(&program), ["C<[i64]>", "C<i64>"]);
    }

    /// A generic body that holds every kind of statement, place and expression, a non-generic
    /// enum whose payload is an instantiation, and a generic enum declared before it, which no
    /// type reaches and which takes no id. `instantiate`'s own check finds no type left generic.
    #[test]
    fn every_node_should_be_instantiated() {
        let program = instantiated(
            "enum Unused<T> {\n    U(T)\n}\nenum Shape {\n    Boxed(Box<i64>)\n    Empty\n}\n\
             struct Box<T> {\n    v: T\n}\n\
             fn fill<T>(xs: [Box<T>], x: T) -> i64 {\n    let mut ys = xs\n    ys[0] = Box(v: x)\n\
                 let mut s = [\"s\"]\n    s[0] += \"a\"\n    let words = \"a b\".words()\n\
                 let n = [1, 2].sum() + \"ab\".bytes().len() + string(\"ab\".chars()).len() + words.len()\n\
                 let m = 2.min(3) + [0; 2].len() + (i64(2.5) ?? 0)\n\
                 if [1].contains(1) && [ys[0]].len() == 1 {\n        panic(\"{n} {m}\")\n    }\n\
                 match Shape.Boxed(Box(v: 1)) {\n        Boxed(b) if [x].len() > b.v => [x].len()\n\
                     _ => [x, x].len()\n    }\n}\n\
             fn main() {\n    print(fill([Box(v: 2)], 3))\n}",
        );
        // `[1, 2].sum()`, `2.min(3)` and `[1].contains(1)` reach the prelude's `sum`, `min` and
        // `contains`, and no other function of the prelude.
        assert_eq!(
            function_names(&program),
            [
                "main",
                "fill<i64>",
                "[i64].Iterable.sum",
                "i64.min",
                "[i64].contains",
            ]
        );
        assert_eq!(struct_names(&program), ["Box<i64>"]);
        let enums: Vec<&str> = program.enums.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(enums, ["Shape", "IoError"]);
        let mut exprs = Vec::new();
        program.functions[1].body.exprs(&mut exprs);
        let variant = exprs
            .iter()
            .find(|e| matches!(e.kind, ExprKind::Variant { .. }))
            .expect("`fill` builds a `Shape`");
        assert_eq!(program.type_name(variant.ty), "Shape");
    }

    /// A generic struct or enum that is the program's only generic declaration is still
    /// instantiated, or dropped when nothing reaches it.
    #[test]
    fn a_lone_generic_class_or_enum_should_be_instantiated() {
        let used =
            instantiated("struct Box<T> {\n    v: T\n}\nfn main() {\n    print(Box(v: 42).v)\n}");
        assert_eq!(struct_names(&used), ["Box<i64>"]);
        let unused = instantiated("struct C<T> {\n    v: T\n}\nfn main() {\n    print(1)\n}");
        assert!(unused.structs.is_empty(), "{:?}", struct_names(&unused));
        let unused = instantiated("enum Wrap<T> {\n    W(T)\n}\nfn main() {\n    print(1)\n}");
        let enums: Vec<&str> = unused.enums.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(enums, ["IoError"]);
    }

    /// The box closes a cycle on the declaring enum's own field, never on a field inside the
    /// generic type: a field whose declared type is a parameter, or an optional of one, is never
    /// boxed, and a field whose declared type names a parameter only when a cycle remains
    /// without it, as `B<i64>.Y`'s does through `A<B<i64>>.X`, a parameter field, and `C<i64>.Y`'s
    /// through `D<C<i64>>.X`, an optional of one. `G<i64>.P` closes its cycle through
    /// `Wrap2<G<i64>>.W`, whose `Two<T>` names a parameter too, yet only `G<i64>.P` names its
    /// own declaration. `H<i64>.P` does too, though `Wrap3<H<i64>>.W` names `Wrap3<i64>`, which
    /// closes its own cycle and is boxed after; so does `K<i64>.P`, through an optional. An
    /// optional field's payload is named too (`Wrap4<i64>.W`), and `R<i64, Q<i64>>.Y`'s
    /// `Two<B>`, of a declaration off `R`'s cycle, is never boxed. `M<i64>.F` and `N2<i64>.K`
    /// name each other, not themselves, yet `Wrap3<N2<i64>>.W` stays inline as `Wrap3<H<i64>>.W`
    /// does. `U<i64>.Q` names `S<T>` too, yet `S<i64>.P`, which names its own declaration,
    /// breaks every cycle through it alone, directly or, in `S2<i64>.P`, through an optional.
    /// Every member of a component with a box is on that cycle and counted.
    #[test]
    fn the_box_should_go_on_the_declaring_enum() {
        let program = instantiated(
            "enum Two<T> {\n    Both(T, T)\n}\nenum Expr {\n    Lit(i64)\n    Pair(Two<Expr>)\n}\n\
             enum Opt2<T> {\n    S(T?)\n    N\n}\nenum E {\n    L\n    P(Opt2<E>)\n}\n\
             enum Wrap2<T> {\n    W(Two<T>)\n}\nenum F {\n    L\n    P(Wrap2<F>)\n}\n\
             enum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}\n\
             enum A<T> {\n    X(T)\n}\nenum B<T> {\n    Y(A<B<T>>)\n    Z\n}\n\
             enum D<T> {\n    X(T?)\n}\nenum C<T> {\n    Y(D<C<T>>)\n    Z\n}\n\
             enum G<T> {\n    L(T)\n    P(Wrap2<G<T>>)\n}\n\
             enum P2<A, B> {\n    P(A, B)\n}\nenum Wrap3<T> {\n    W(P2<T, Wrap3<i64>>)\n    N\n}\n\
             enum H<T> {\n    L(T)\n    P(Wrap3<H<T>>)\n}\n\
             enum K<T> {\n    L(T)\n    P(Wrap3<K<T>>?)\n}\n\
             enum Wrap4<T> {\n    W(P2<T, Wrap4<i64>>?)\n    N\n}\n\
             enum R<A, B> {\n    Y(Two<B>)\n}\nenum Q<T> {\n    X(R<T, Q<i64>>)\n    N\n}\n\
             enum M<T> {\n    F(Wrap3<N2<T>>)\n    Z\n}\nenum N2<T> {\n    K(M<T>)\n    Y(T)\n}\n\
             enum S<T> {\n    P(P2<S<T>, U<T>>)\n    Z\n}\nenum U<T> {\n    Q(S<T>)\n    Z\n}\n\
             enum S2<T> {\n    P(P2<S2<T>, U2<T>>?)\n    Z\n}\nenum U2<T> {\n    Q(S2<T>)\n    Z\n}\n\
             fn main() {\n    let t: Tree<i64> = Tree.Leaf\n    let b: B<i64> = B.Z\n    let c: C<i64> = C.Z\n    let g: G<i64> = G.L(1)\n    let h: H<i64> = H.L(1)\n    let k: K<i64> = K.L(1)\n    \
             let w: Wrap4<i64> = Wrap4.N\n    let q: Q<i64> = Q.N\n    \
             let m: M<i64> = M.Z\n    let s: S<i64> = S.Z\n    let s2: S2<i64> = S2.Z\n}",
        );
        let printed = program.to_string();
        for part in [
            "(enum Expr (Lit i64) (Pair (box Two<Expr>)))",
            "(enum Two<Expr> (Both Expr Expr))",
            "(enum E L (P (box Opt2<E>)))",
            "(enum Opt2<E> (S E?) N)",
            "(enum F L (P (box Wrap2<F>)))",
            "(enum Wrap2<F> (W Two<F>))",
            "(enum Two<F> (Both F F))",
            "(enum Tree<i64> Leaf (Node (box Tree<i64>) i64 (box Tree<i64>)))",
            "(enum B<i64> (Y (box A<B<i64>>)) Z)",
            "(enum A<B<i64>> (X B<i64>))",
            "(enum C<i64> (Y (box D<C<i64>>)) Z)",
            "(enum D<C<i64>> (X C<i64>?))",
            "(enum G<i64> (L i64) (P (box Wrap2<G<i64>>)))",
            "(enum Wrap2<G<i64>> (W Two<G<i64>>))",
            "(enum Two<G<i64>> (Both G<i64> G<i64>))",
            "(enum H<i64> (L i64) (P (box Wrap3<H<i64>>)))",
            "(enum Wrap3<H<i64>> (W P2<H<i64>, Wrap3<i64>>) N)",
            "(enum Wrap3<i64> (W (box P2<i64, Wrap3<i64>>)) N)",
            "(enum K<i64> (L i64) (P (box Wrap3<K<i64>>?)))",
            "(enum Wrap3<K<i64>> (W P2<K<i64>, Wrap3<i64>>) N)",
            "(enum Wrap4<i64> (W (box P2<i64, Wrap4<i64>>?)) N)",
            "(enum Q<i64> (X (box R<i64, Q<i64>>)) N)",
            "(enum R<i64, Q<i64>> (Y Two<Q<i64>>))",
            "(enum M<i64> (F (box Wrap3<N2<i64>>)) Z)",
            "(enum N2<i64> (K (box M<i64>)) (Y i64))",
            "(enum Wrap3<N2<i64>> (W P2<N2<i64>, Wrap3<i64>>) N)",
            "(enum S<i64> (P (box P2<S<i64>, U<i64>>)) Z)",
            "(enum U<i64> (Q S<i64>) Z)",
            "(enum S2<i64> (P (box P2<S2<i64>, U2<i64>>?)) Z)",
            "(enum U2<i64> (Q S2<i64>) Z)",
        ] {
            assert!(printed.contains(part), "`{part}` in\n{printed}");
        }
        let named = |name: &str| {
            (program.enums.iter())
                .find(|e| e.name == name)
                .unwrap_or_else(|| panic!("no enum {name} in\n{printed}"))
        };
        assert!(named("Expr").cycle.is_some());
        assert_eq!(named("Two<Expr>").cycle, named("Expr").cycle);
        for name in ["Two<Expr>", "Opt2<E>", "Wrap2<F>", "Two<F>"] {
            assert!(named(name).counted, "{name}");
        }
    }

    /// A struct field has a rank as a payload field has, so a box goes where it goes in an enum.
    /// `Node<i64>.next` names its own struct through an optional. `S<i64>.e` and `E<i64>.A` name
    /// each other, not themselves, so each gets a box, as `M<i64>.F` and `N2<i64>.K` do. `W<F>.v`
    /// is `T` and `X.P` names `Box2` with no parameter, so the box goes on the enum that names the
    /// struct. `G<i64>.p` names `G` inside an enum.
    #[test]
    fn the_box_should_go_on_the_declaring_struct() {
        let printed = instantiated(
            "struct Node<T> { v: T; next: Node<T>? }\n\
             struct S<T> { e: E<T> }\nenum E<T> {\n    A(s: S<T>)\n    B\n}\n\
             struct W<T> { v: T; tag: i64 }\nenum F {\n    A(w: W<F>)\n    B\n}\n\
             struct Box2<T> { t: T }\nenum X {\n    L\n    P(Box2<X>)\n}\n\
             enum Two<T> {\n    Both(T, T)\n}\nenum Wrap2<T> {\n    W(Two<T>)\n}\n\
             struct G<T> { l: T; p: Wrap2<G<T>>? }\n\
             fn main() {\n    let n = Node(v: 1, next: None)\n    let s: S<i64> = S(e: E.B)\n    \
             let f = F.B\n    let x = X.L\n    let g = G(l: 1, p: None)\n}",
        )
        .to_string();
        for part in [
            "(struct Node<i64> (v i64) (next (box Node<i64>?)))",
            "(struct S<i64> (e (box E<i64>)))",
            "(enum E<i64> (A (box S<i64>)) B)",
            "(struct W<F> (v F) (tag i64))",
            "(enum F (A (box W<F>)) B)",
            "(struct Box2<X> (t X))",
            "(enum X L (P (box Box2<X>)))",
            "(struct G<i64> (l i64) (p (box Wrap2<G<i64>>?)))",
            "(enum Wrap2<G<i64>> (W Two<G<i64>>))",
        ] {
            assert!(printed.contains(part), "`{part}` in\n{printed}");
        }
    }

    #[test]
    fn concrete_should_look_through_arrays_and_optionals() {
        let param = Type::intern(TypeKind::Param(crate::symbol::Symbol::intern("T"), 0));
        let i64s = TypeArgs::intern(&[Type::I64]);
        let s = |args| Type::intern(TypeKind::Struct(StructId(0), args));
        let enumeration = Type::intern(TypeKind::Enum(EnumId(0), i64s));
        for (ty, want) in [
            (Type::I64, true),
            (Type::array(Type::optional(s(TypeArgs::NONE))), true),
            (param, false),
            (s(i64s), false),
            (enumeration, false),
            (Type::array(param), false),
            (Type::optional(s(i64s)), false),
        ] {
            assert_eq!(concrete(ty), want, "{ty:?}");
        }
    }

    #[test]
    #[should_panic(expected = "mono should leave no generic type in id")]
    fn a_type_parameter_left_behind_should_be_caught() {
        let src = "fn id<T>(x: T) -> T { x }\nfn main() {\n    print(id(1))\n}";
        let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
        let mut program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        program.structs.truncate(program.prelude.structs);
        program.enums.truncate(program.prelude.enums);
        program.functions.truncate(program.prelude.funcs);
        assert_concrete(&program);
    }

    /// A type parameter left only in a nested block's type is caught: in either branch of an
    /// `if`, an `if let`'s, a `match` arm's, a loop's or a block's.
    #[test]
    fn a_block_type_left_generic_should_be_caught() {
        use crate::source::Span;
        use crate::tir::{LocalId, Pattern, PatternKind};
        let span = Span::new(0, 0);
        let param = Type::intern(TypeKind::Param(crate::symbol::Symbol::intern("T"), 0));
        let int = || Expr::new(ExprKind::Int(1), Type::I64, span);
        let block = |ty| Block {
            stmts: Vec::new(),
            value: Some(Box::new(int())),
            ty,
        };
        let cond = || Box::new(Expr::new(ExprKind::Bool(true), Type::BOOL, span));
        let if_some = |then_block| ExprKind::IfSome {
            origin: Box::new(IfSomeOrigin::IfLet),
            bind: LocalId(0),
            scrutinee: Box::new(Expr::new(ExprKind::None, Type::optional(Type::I64), span)),
            then_block,
            else_block: Some(Box::new(block(Type::I64))),
            cover: None,
        };
        let arm = Arm {
            pattern: Pattern {
                kind: PatternKind::Wild,
                span,
            },
            bindings: Vec::new(),
            guard: None,
            body: block(param),
            reachable: true,
            made: false,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        for (case, kind) in [
            (
                "then",
                ExprKind::If {
                    clauses: vec![crate::tir::CondClause::Cond {
                        expr: *cond(),
                        cover: None,
                    }],
                    then_block: block(param),
                    else_block: Some(Box::new(block(Type::I64))),
                    cover: None,
                },
            ),
            (
                "else",
                ExprKind::If {
                    clauses: vec![crate::tir::CondClause::Cond {
                        expr: *cond(),
                        cover: None,
                    }],
                    then_block: block(Type::I64),
                    else_block: Some(Box::new(block(param))),
                    cover: None,
                },
            ),
            ("if let", if_some(block(param))),
            (
                "match",
                ExprKind::Match {
                    scrutinee: Box::new(int()),
                    temp: LocalId(0),
                    arms: vec![arm],
                    cover: None,
                    cover_header: None,
                },
            ),
            (
                "loop",
                ExprKind::Loop {
                    body: block(param),
                    crossed: false,
                    stashed: false,
                    cover: None,
                },
            ),
            ("block", ExprKind::Block(block(param))),
        ] {
            let mut program = instantiated("fn main() {}");
            let expr = Expr::new(kind, Type::I64, span);
            program.functions[0].body.stmts.push(Stmt::Expr(expr));
            let caught = std::panic::catch_unwind(|| assert_concrete(&program));
            let message = caught.expect_err(case);
            let message = message.downcast_ref::<String>().map_or("", String::as_str);
            assert!(
                message.contains("no generic type in main"),
                "{case}: {message}"
            );
        }
    }

    #[test]
    fn a_program_without_generics_should_stay_unchanged() {
        let src = "struct P {\n    x: i64\n    fn get(self) -> i64 { self.x }\n}\n\
                   enum E {\n    A(P)\n    B\n}\n\
                   fn f(e: E) -> i64 {\n    match e {\n        E.A(p) => p.get()\n        E.B => 0\n    }\n}\n\
                   fn main() {\n    print(f(E.A(P(x: 1))))\n}";
        let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let (mut user_only, _) = check_alone(&parse_ok(src), src, &[]);
        let user_only = user_only.as_mut().expect("user_only should check");
        user_only.structs.truncate(user_only.prelude.structs);
        user_only.enums.truncate(user_only.prelude.enums);
        user_only.functions.truncate(user_only.prelude.funcs);
        let (text, count) = (user_only.to_string(), user_only.functions.len());
        let program = instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
        assert_eq!(program.to_string(), text);
        assert_eq!(program.functions.len(), count);
    }

    /// The arguments of a conformance's interface name output structs: `G<i64>` in the symbol is
    /// the output's struct.
    #[test]
    fn a_conformance_method_should_name_its_interface_arguments_by_output_ids() {
        let program = instantiated(
            "interface Label<T> {\n    fn name(self) -> T\n}\nstruct G<T> {\n    value: T\n}\nstruct C {}\nextend C: Label<G<i64>> {\n    fn name(self) -> G<i64> { G(value: 1) }\n}\nfn main() {\n    print(C().name().value)\n}",
        );
        let method = (program.functions.iter())
            .find(|f| f.name == "C.Label<G<i64>>.name")
            .expect("the method should be kept");
        let (_, args) = method.conformance.expect("the conformance should be kept");
        let [TypeKind::Struct(id, _)] = args.get().iter().map(|t| t.kind()).collect::<Vec<_>>()[..]
        else {
            panic!("the argument should be a struct: {args:?}");
        };
        assert_eq!(program.structs[id.0].name, "G<i64>");
    }

    /// The checker sets `instantiates` at a call from the user's file into the prelude, and not at
    /// the prelude's own calls (`clamp` calls `max`): a program that calls no prelude function
    /// takes the path that instantiates nothing, and one that calls `min` does not.
    #[test]
    fn a_call_into_the_prelude_should_leave_the_path_that_instantiates_nothing() {
        let before = FAST_PATHS.get();
        instantiated("fn main() {\n    print(1)\n}");
        assert_eq!(FAST_PATHS.get(), before + 1);
        let before = FAST_PATHS.get();
        let program = instantiated("fn main() {\n    print(5.min(3))\n}");
        assert_eq!(FAST_PATHS.get(), before);
        assert_eq!(function_names(&program), ["main", "i64.min"]);
    }

    /// An implicit call, such as `print` or `==`, reaches a method of the prelude through a
    /// conformance, with no written use, so the checker does not set `instantiates`. The program
    /// then keeps the method when its target is outside the prelude.
    #[test]
    fn a_prelude_method_of_a_user_type_should_leave_the_fast_path() {
        let show = "extend C {\n    fn to_string(self) -> string { \"custom\" }\n}\n";
        let show_enum = "extend E {\n    fn to_string(self) -> string { \"custom\" }\n}\n";
        let eq = "extend C: Eq {\n    fn eq(self, _other: C) -> bool { true }\n}\n";
        let main = |body: &str| format!("struct C {{}}\nfn main() {{\n    {body}\n}}");
        for (row, prelude, src, method) in [
            (
                "display on a struct",
                show,
                main("print(C())"),
                "C.to_string",
            ),
            (
                "display on an enum",
                show_enum,
                "enum E {\n    A\n}\nfn main() {\n    print(E.A)\n}".to_string(),
                "E.to_string",
            ),
            ("eq on a struct", eq, main("print(C() == C())"), "C.Eq.eq"),
        ] {
            let before = FAST_PATHS.get();
            let (program, diagnostics) = crate::front_end::front_end_with(prelude, &src);
            let program = program.unwrap_or_else(|| panic!("{row}: {diagnostics:?}"));
            assert_eq!(FAST_PATHS.get(), before, "{row}");
            let names = function_names(&program);
            assert!(names.contains(&method), "{row}: {method} in {names:?}");
        }
    }

    /// A target in the prelude is an item of the prelude: nothing reaches it, so it goes with the
    /// rest of the prelude.
    #[test]
    fn a_prelude_method_of_a_prelude_type_should_keep_the_fast_path() {
        let (row, prelude) = (
            "an enum in the prelude",
            "enum Q {\n    A\n}\nextend Q {\n    fn to_string(self) -> string { \"q\" }\n}\n",
        );
        let before = FAST_PATHS.get();
        let (program, diagnostics) =
            crate::front_end::front_end_with(prelude, "fn main() {\n    print(1)\n}");
        let program = program.unwrap_or_else(|| panic!("{row}: {diagnostics:?}"));
        assert_eq!(FAST_PATHS.get(), before + 1, "{row}");
        assert_eq!(function_names(&program), ["main"], "{row}");
    }

    #[test]
    fn prelude_structs_should_keep_mono_fast_path() {
        let before = FAST_PATHS.get();
        let (program, diagnostics) = crate::front_end::front_end(
            "fn main() {\n    for i in [1, 2, 3] {\n        print(i)\n    }\n}",
        );
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        assert_eq!(FAST_PATHS.get(), before + 1, "mono fast path should run");
        assert!(program.fast_path);
        assert_eq!(function_names(&program), ["main"]);
    }

    /// The prelude of the tests below: a struct, an enum and a function that are not generic, so
    /// `mono` roots them only when the user's file reaches them.
    const ITEMS_PRELUDE: &str =
        "struct Probe {}\nenum Light {\n    Red\n    Green\n}\nfn probe() -> i64 { 1 }\n";

    /// The program `front_end_with` gives for `src` over `ITEMS_PRELUDE`, with the fast paths
    /// that `mono` took while it ran.
    fn instantiated_over_items(src: &str) -> (Program, usize) {
        let before = FAST_PATHS.get();
        let (program, diagnostics) = crate::front_end::front_end_with(ITEMS_PRELUDE, src);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        (program, FAST_PATHS.get() - before)
    }

    /// The user's file reaches a non-generic prelude item, so it leaves the fast path.
    /// A program that reaches none takes it, and drops all prelude items.
    #[test]
    fn a_use_of_a_prelude_item_that_is_not_generic_should_leave_the_path_that_instantiates_nothing()
    {
        for (src, kept) in [
            ("fn main() {\n    let p = Probe()\n}", "Probe"),
            (
                "fn main() {\n    let p: [Probe] = []\n    print(p.len())\n}",
                "Probe",
            ),
            (
                "fn main() {\n    let p: Probe? = None\n    print(p == None)\n}",
                "Probe",
            ),
            ("fn f(_p: Probe) {}\nfn main() {}", "Probe"),
            (
                "fn main() {\n    match Light.Red {\n        Light.Red => print(1)\n        Light.Green => print(2)\n    }\n}",
                "Light",
            ),
            ("fn main() {\n    print(probe())\n}", "probe"),
            (
                "fn main() {\n    let l: [Light] = []\n    print(l.len())\n}",
                "Light",
            ),
        ] {
            let (program, fast) = instantiated_over_items(src);
            assert_eq!(fast, 0, "{src}");
            let names: Vec<&str> = (program.structs.iter().map(|s| s.name.as_str()))
                .chain(program.enums.iter().map(|e| e.name.as_str()))
                .chain(function_names(&program))
                .collect();
            assert!(names.contains(&kept), "{kept} in {names:?} for {src}");
        }
        let (program, fast) = instantiated_over_items("fn main() {\n    print(1)\n}");
        assert_eq!(fast, 1);
        assert!(program.structs.is_empty() && program.enums.is_empty());
        assert_eq!(function_names(&program), ["main"]);
    }

    /// Two conformances of one generic interface give two symbols, with the interface's arguments
    /// in them, on the path that instantiates nothing and on the one that does.
    #[test]
    fn two_conformances_of_a_generic_interface_should_get_two_symbols() {
        let blocks = "struct Fahrenheit {\n    d: f64\n}\nstruct Kelvin {\n    d: f64\n}\nstruct Celsius {\n    d: f64\n}\nextend Celsius: Convert<Fahrenheit> {\n    fn convert(self) -> Fahrenheit { Fahrenheit(d: self.d) }\n}\nextend Celsius: Convert<Kelvin> {\n    fn convert(self) -> Kelvin { Kelvin(d: self.d) }\n}\n";
        let main = "fn main() {\n    let c = Celsius(d: 1.0)\n    let f: Fahrenheit = c.convert()\n    let k: Kelvin = c.convert()\n    print(f.d + k.d)\n}";
        // Nothing generic: the fast path, which writes the symbols from the checker's fields.
        let before = FAST_PATHS.get();
        let program = instantiated(&format!("{blocks}{main}"));
        assert_eq!(FAST_PATHS.get(), before + 1);
        // A generic function that nothing calls changes nothing but the path.
        let generic = format!("{blocks}fn id<T>(x: T) -> T {{ x }}\n{main}");
        for program in [program, instantiated(&generic)] {
            let names = function_names(&program);
            for want in [
                "Celsius.Convert<Fahrenheit>.convert",
                "Celsius.Convert<Kelvin>.convert",
            ] {
                assert!(names.contains(&want), "{want} in {names:?}");
            }
        }
    }

    /// Two conformances whose symbols are alike up to the cut take `#id`, each its own, on the
    /// path that instantiates nothing: the program has no generic class, enum or function, and
    /// an interface is none of those.
    #[test]
    fn conformances_with_long_interface_arguments_should_get_distinct_symbols() {
        let long = "L".repeat(100);
        let src = format!(
            "interface Conv4<A, B, C, D> {{\n    fn convert(self) -> D\n}}\nstruct {long} {{}}\nstruct C {{}}\nextend C: Conv4<{long}, {long}, {long}, i64> {{\n    fn convert(self) -> i64 {{ 1 }}\n}}\nextend C: Conv4<{long}, {long}, {long}, bool> {{\n    fn convert(self) -> bool {{ true }}\n}}\nfn main() {{\n    let c = C()\n    let a: i64 = c.convert()\n    let b: bool = c.convert()\n    print(a)\n    print(b)\n}}"
        );
        let before = FAST_PATHS.get();
        let program = instantiated(&src);
        assert_eq!(FAST_PATHS.get(), before + 1, "the fast path should run");
        let cut: Vec<&str> = (function_names(&program).into_iter())
            .filter(|name| name.starts_with("C.Conv4<"))
            .collect();
        assert_eq!(cut.len(), 2, "{cut:?}");
        assert_ne!(cut[0], cut[1]);
        for name in cut {
            assert!(name.contains("...") && name.contains('#'), "{name}");
        }
    }

    /// Two conformances of one generic interface to one instantiation of a generic class, whose
    /// arguments the occurs check keeps apart, name the interface's arguments in the symbols.
    #[test]
    fn conformances_of_one_instantiation_should_name_the_interface_arguments() {
        let program = instantiated(
            "struct Box<T> {\n    value: T\n}\nextend<T> Box<T>: Convert<T> {\n    fn convert(self) -> T { self.value }\n}\nextend<T> Box<[T]>: Convert<T> {\n    fn convert(self) -> T { self.value[0] }\n}\nfn main() {\n    let b = Box(value: [1])\n    let a: [i64] = b.convert()\n    let n: i64 = b.convert()\n    print(a.len() + n)\n}",
        );
        let names = function_names(&program);
        for want in [
            "Box<[i64]>.Convert<[i64]>.convert",
            "Box<[i64]>.Convert<i64>.convert",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
    }

    /// A method is named from the type it is declared on, as the block writes it, whichever
    /// parameters the block has: `Stack<i64>.top` for `extend<T> Stack<T>`, `Stack<[i64]>.flat`
    /// for `extend<T> Stack<[T]>`, and the interface of a conformance block between the type and
    /// the method.
    #[test]
    fn a_method_of_an_extend_block_should_be_named_from_its_owner() {
        let program = instantiated(
            "interface Same {\n    fn same(self, other: Self) -> bool\n}\n\
             struct Circle: Same {\n    r: f64\n    fn same(self, other: Circle) -> bool { self.r == other.r }\n}\n\
             struct Stack<T> {\n    items: [T]\n}\n\
             struct Pair<T> {\n    first: T\n    second: T\n}\n\
             extend<T> Stack<T> {\n    fn top(self) -> T? { self.items[0] }\n}\n\
             extend<T> Stack<[T]> {\n    fn flat(self) -> [T] { self.items[0] }\n}\n\
             extend Stack<f64> {\n    fn sum2<U>(self, u: U) -> U { u }\n}\n\
             extend<T: Same> Pair<T>: Same {\n    fn same(self, other: Self) -> bool { self.first.same(other.first) }\n}\n\
             fn agree<T: Same>(a: T, b: T) -> bool { a.same(b) }\n\
             fn main() {\n    let c = Circle(r: 1.0)\n    print(Stack(items: [1]).top() ?? 0)\n    print(Stack(items: [[1]]).flat().len())\n    print(Stack(items: [1.5]).sum2(\"s\"))\n    print(agree(Pair(first: c, second: c), Pair(first: c, second: c)))\n}",
        );
        let names = function_names(&program);
        for want in [
            "Stack<i64>.top",
            "Stack<[i64]>.flat",
            "Stack<f64>.sum2<string>",
            "Pair<Circle>.Same.same",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
    }

    /// A method name that is cut in any component ends in the id of the function, so that two cut
    /// names stay two, on the path that names no instance too.
    #[test]
    fn a_cut_method_name_should_end_in_the_id_of_the_function_when_nothing_is_instantiated() {
        let src = "interface Label {\n    fn name(self) -> string\n}\nstruct C {}\nextend C: Label {\n    fn name(self) -> string { \"c\" }\n}\nfn main() {\n    print(C().name())\n}";
        let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
        let mut program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        // The interface's arguments name a type longer than a name may be.
        let mut deep = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        for _ in 0..NAME_LIMIT {
            deep = Type::array(deep);
        }
        let method = (program.functions.iter_mut())
            .find(|f| f.name == "C.name")
            .expect("the method should be declared");
        let (interface, _) = method.conformance.expect("a conformance's method");
        method.conformance = Some((interface, TypeArgs::intern(&[deep])));
        let program = instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
        let method = (program.functions.iter())
            .find(|f| f.name.starts_with("C.Label<"))
            .expect("the method should be named");
        let name = method.name.as_str();
        assert!(name.contains("...") && name.ends_with("#0"), "{name}");
        // The name is whole: the output prints it, `#0` included, not the parts it was cut from.
        assert!(method.method.is_none());
        assert!(
            program.to_string().contains(&format!("(fn {name} (")),
            "{program}"
        );
    }

    /// The unused generic class comes before `C`, so `C` has another id in the output than in the
    /// checked program, and the printed owner of its conformance method reads the output's.
    #[test]
    fn a_conformance_method_should_name_its_owner_by_the_output_id() {
        let src = "interface Label {\n    fn name(self) -> string\n}\nstruct G<T> {\n    value: T\n}\nstruct C {}\nextend C: Label {\n    fn name(self) -> string { \"c\" }\n}\nfn main() {\n    print(C().name())\n}";
        let program = instantiated(src);
        assert!(
            program.to_string().contains("(fn C.Label.name ("),
            "{program}"
        );
    }

    /// An interface call becomes a call of the method of the conformance that the receiver's type
    /// has, in each instantiation: no interface call is left in the output.
    #[test]
    fn an_interface_call_should_become_a_call_of_the_conformance_method() {
        let program = instantiated(
            "interface Shape {\n    fn area(self) -> f64\n}\n\
             struct Circle {\n    r: f64\n}\n\
             extend Circle: Shape {\n    fn area(self) -> f64 { self.r }\n}\n\
             struct Square: Shape {\n    side: f64\n    fn area(self) -> f64 { self.side }\n}\n\
             fn total<T: Shape>(x: T) -> f64 {\n    x.area()\n}\n\
             fn main() {\n    print(total(Circle(r: 1.0)))\n    print(total(Square(side: 2.0)))\n}",
        );
        let printed = program.to_string();
        for part in [
            "(fn total<Circle> ((x#0 Circle)) f64 (block (call Circle.Shape.area x#0)))",
            "(fn total<Square> ((x#0 Square)) f64 (block (call Square.area x#0)))",
        ] {
            assert!(printed.contains(part), "{part} in {printed}");
        }
        assert!(!printed.contains("(call Shape.area"), "{printed}");
    }

    /// A call through a bound of a generic interface finds the conformance whose interface
    /// arguments are the bound's: the same type conforms twice, and each bound reaches its own.
    #[test]
    fn an_interface_call_should_find_the_conformance_by_the_arguments_of_its_bound() {
        let program = instantiated(
            "\
             struct Fahrenheit {\n    d: f64\n}\n\
             struct Kelvin {\n    d: f64\n}\n\
             struct Celsius {\n    d: f64\n}\n\
             extend Celsius: Convert<Fahrenheit> {\n    fn convert(self) -> Fahrenheit { Fahrenheit(d: self.d) }\n}\n\
             extend Celsius: Convert<Kelvin> {\n    fn convert(self) -> Kelvin { Kelvin(d: self.d) }\n}\n\
             fn to_f<T: Convert<Fahrenheit>>(x: T) -> Fahrenheit {\n    x.convert()\n}\n\
             fn to_k<T: Convert<Kelvin>>(x: T) -> Kelvin {\n    x.convert()\n}\n\
             fn main() {\n    let c = Celsius(d: 1.0)\n    print(to_f(c).d + to_k(c).d)\n}",
        );
        let printed = program.to_string();
        for part in [
            "(fn to_f<Celsius> ((x#0 Celsius)) Fahrenheit (block (call Celsius.Convert<Fahrenheit>.convert x#0)))",
            "(fn to_k<Celsius> ((x#0 Celsius)) Kelvin (block (call Celsius.Convert<Kelvin>.convert x#0)))",
        ] {
            assert!(printed.contains(part), "{part} in {printed}");
        }
    }

    /// The conformance's parameters come before the method's own type arguments in the
    /// instantiation: the interface call of a requirement with a type parameter of its own names
    /// the method with the argument the call infers.
    #[test]
    fn an_interface_call_should_instantiate_the_method_with_its_own_type_arguments() {
        let program = instantiated(
            "interface Keep {\n    fn keep<U>(self, x: U) -> U\n}\n\
             struct C {}\n\
             extend C: Keep {\n    fn keep<V>(self, x: V) -> V { x }\n}\n\
             fn go<T: Keep>(t: T) -> string {\n    let n: i64 = t.keep(1)\n    t.keep(\"a\")\n}\n\
             fn main() {\n    print(go(C()))\n}",
        );
        let names = function_names(&program);
        assert!(names.contains(&"C.Keep.keep<i64>"), "{names:?}");
        assert!(names.contains(&"C.Keep.keep<string>"), "{names:?}");
    }
    /// The program that checks, and then `src` with each choice of `Leaf` to `Source` (the first
    /// conformance of interface 1, whose associated types `A` and `B` are numbers 0 and 1) changed
    /// to name its own associated type, as no checker lets a program do. The choices of `A` and `B`
    /// are written at the bytes 40 and 10.
    fn looping(src: &str) -> (Program, Program) {
        let program = || {
            let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
            program.unwrap_or_else(|| panic!("{diagnostics:?}"))
        };
        let source = InterfaceId(1);
        let mut broken = program();
        let leaf = broken.conformances.get(source, 0).target;
        for k in 0..2 {
            let own = Type::intern(TypeKind::Assoc(leaf, source, TypeArgs::NONE, k));
            broken.conformances.get_mut(source, 0).assoc[k as usize] = Some(own);
        }
        broken.choice_ats.insert((source, 0, 0), Span::new(40, 41));
        broken.choice_ats.insert((source, 0, 1), Span::new(10, 11));
        (program(), broken)
    }

    const LOOPING: &str = "interface Sized: Ord {\n    fn size(self) -> i64\n}\n\
        interface Source {\n    type A: Sized\n    type B: Sized\n    fn first(self) -> A\n    fn second(self) -> B\n}\n\
        struct Thing: Sized {\n    fn size(self) -> i64 { 1 }\n}\n\
        extend Thing: Eq {\n    fn eq(self, other: Self) -> bool { true }\n}\n\
        extend Thing: Ord {\n    fn less(self, other: Self) -> bool { false }\n}\n\
        struct Leaf: Source {\n    type A = Thing\n    type B = Thing\n    fn first(self) -> A { Thing() }\n    fn second(self) -> B { Thing() }\n}\n\
        struct Holder<T> {\n    value: T\n}\n\
        enum Maybe<T> {\n    Just(T)\n    Nothing\n}\n";

    /// The starts of the diagnostics that `instantiate` gives for `program`, each an E0030.
    fn stuck_places(program: Program) -> Vec<usize> {
        let found =
            instantiate(program).expect_err("a choice that needs itself should be reported");
        for d in &found {
            assert_eq!(d.code(), crate::diagnostic::Code::UnknownType);
        }
        found.iter().map(|d| d.span().start()).collect()
    }

    /// Two choices that need themselves are both reported, in the order of the source: a function
    /// whose two parameters each name one, so `mono` meets both before it stops.
    #[test]
    fn mono_should_report_each_choice_that_needs_itself_in_the_order_of_the_source() {
        let src = format!(
            "{LOOPING}fn run<S: Source>(_s: S, _a: S.A, _b: S.B) {{}}\nfn main() {{\n    run(Leaf(), Thing(), Thing())\n}}"
        );
        let (whole, broken) = looping(&src);
        assert!(instantiate(whole).is_ok(), "the program without the loops");
        assert_eq!(stuck_places(broken), [10, 40]);
    }

    /// An expression whose own type names a choice that needs itself, and an interface call whose
    /// receiver does, stop the walk of the body: no panic on a stand-in type, and one report. Each
    /// row is a statement that drops its value (a warning), before a `print` so that the value of
    /// the block is no part of it. A construction and a variant read their class or enum from the
    /// type, which a stand-in is not.
    #[test]
    fn mono_should_stop_a_body_whose_expression_names_a_choice_that_needs_itself() {
        for (row, body) in [
            ("a call statement", "s.first()"),
            ("a call", "s.first().size()"),
            ("a construction", "Holder(value: s.first())"),
            ("a variant", "Maybe.Just(s.first())"),
            ("an equality", "let _ = s.first() == s.first()"),
            ("a comparison", "let _ = s.first() < s.first()"),
            ("a print", "print(s.first())"),
            ("a padded interpolation", "let _ = \"{s.first():>5}\""),
            ("a pretty interpolation", "let _ = \"{s.first():#}\""),
            ("a plain interpolation", "let _ = \"{s.first()}\""),
            ("a to-any", "let _: any Display = s.first()"),
        ] {
            let src = format!(
                "{LOOPING}fn run<S: Source>(s: S) {{\n    {body}\n    print(1)\n}}\nfn main() {{\n    run(Leaf())\n}}"
            );
            let (whole, broken) = looping(&src);
            assert!(
                instantiate(whole).is_ok(),
                "{row}: the program without the loops"
            );
            assert_eq!(stuck_places(broken), [40], "{row}");
        }
    }

    /// #242: a type that nests deeper than a 256 KiB stack allows recursing into is decided for
    /// `Eq` by the checker and by `mono` on a stack that grows. The chain `E0<T>` ... `E159<T>`
    /// holds `E(i + 1)<W<W<W<T>>>>`, so `E159` holds `W` nested 159 * 3 = 477 times, with a written
    /// `Eq` on `W<T: Eq>` that asks the bound of each level.
    #[test]
    fn deep_wrapped_types_should_be_decided_without_overflowing_a_small_stack() {
        // The checker needs more than 64 KiB for a body. 256 KiB holds about 200 levels of the
        // walk.
        const STACK: usize = 256 * 1024;
        let (n, k) = (160, 3);
        let mut src = String::from(
            "struct W<T> {\n    value: T\n}\nextend<T: Eq> W<T>: Eq {\n    fn eq(self, other: Self) -> bool {\n        self.value == other.value\n    }\n}\n",
        );
        for i in 0..n - 1 {
            let (open, close) = ("W<".repeat(k), ">".repeat(k));
            writeln!(
                src,
                "enum E{i}<T> {{\n    End\n    A(E{}<{open}T{close}>)\n}}",
                i + 1
            )
            .expect("writing to a `String` should succeed");
        }
        writeln!(src, "enum E{}<T> {{\n    End\n    A(T)\n}}", n - 1)
            .expect("writing to a `String` should succeed");
        src.push_str("fn main() {\n    let e: E0<i64> = E0.End\n    print(e == e)\n}\n");
        // The parser needs more than 64 KiB for a statement, so it runs here, not on the thread.
        let parsed = parse_ok(&src);
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let (program, diagnostics) = check_alone(&parsed, &src, &[]);
                let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
                instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
            })
            .expect("the thread should start")
            .join()
            .expect("the walks should not overflow the stack");
    }

    /// The codes and starts of the diagnostics of the whole front end for `src`.
    fn front_end_reports(src: &str) -> Vec<(crate::diagnostic::Code, usize)> {
        let found = crate::front_end::front_end(src).1;
        found.iter().map(|d| (d.code(), d.span().start())).collect()
    }

    /// `enum P<T> { End; A(T, T) }` nested `levels` deep in the type of a `let`.
    fn nested_pairs(levels: usize) -> String {
        let nested = format!("{}i64{}", "P<".repeat(levels), ">".repeat(levels));
        format!(
            "enum P<T> {{\n    End\n    A(T, T)\n}}\nfn main() {{\n    let x: {nested} = P.End\n    print(x)\n}}\n"
        )
    }

    /// A payload that no declaration shows: each level of `P<P<..P<i64>..>>` doubles it. The
    /// small program has a warning, and no error.
    #[test]
    fn instantiate_should_report_a_generic_enum_that_an_instance_makes_too_large() {
        // `P` is at byte 5 of line 1.
        assert_eq!(
            front_end_reports(&nested_pairs(32)),
            [(crate::diagnostic::Code::PayloadTooLarge, 5)]
        );
        let small = front_end_reports(&nested_pairs(10));
        assert!(
            small
                .iter()
                .all(|&(code, _)| code != crate::diagnostic::Code::PayloadTooLarge),
            "{small:?}"
        );
    }

    /// The start of each secondary span of the E0160 that `front_end` reports for `src`.
    fn payload_uses(src: &str) -> Vec<usize> {
        let found = crate::front_end::front_end(src).1;
        (found.iter())
            .filter(|d| d.code() == crate::diagnostic::Code::PayloadTooLarge)
            .flat_map(|d| d.secondary().iter().map(|(span, _)| span.start()))
            .collect()
    }

    /// The `let` types the instance first, as a local, so no expression reaches it first. The
    /// expression `P.End` then has the type of the outer instance, and the instance that is over
    /// the limit is nested inside it.
    #[test]
    fn instantiate_should_point_e0160_at_the_expression_that_has_the_type_of_the_outer_instance() {
        let src = nested_pairs(32);
        assert_eq!(
            payload_uses(&src),
            [src.find("P.End").expect("the source should hold the use")]
        );
    }

    /// An instance nested in another enum: `W.Box(P.End)` has the type of `W`, and `P.End`, an
    /// operand, has the type of the outer instance of `P`. The use is the nearest holder.
    #[test]
    fn instantiate_should_point_e0160_at_the_nearest_expression_that_holds_the_instance() {
        let nested = format!("{}i64{}", "P<".repeat(32), ">".repeat(32));
        let src = format!(
            "enum P<T> {{\n    End\n    A(T, T)\n}}\nenum W<T> {{\n    Box(T)\n}}\nfn main() {{\n    let x: W<{nested}> = W.Box(P.End)\n    print(x)\n}}\n"
        );
        assert_eq!(
            payload_uses(&src),
            [src.find("P.End").expect("the source should hold the use")]
        );
    }

    /// No local, parameter or field has the type: the first use is the expression that makes
    /// the instance, and the instances inside it come from the same expression.
    #[test]
    fn instantiate_should_point_e0160_at_the_expression_that_first_makes_the_instance() {
        let nested = format!("{}i64{}", "P<".repeat(32), ">".repeat(32));
        let src = format!(
            "enum P<T> {{\n    End\n    A(T, T)\n}}\nfn main() {{\n    print({nested}.End)\n}}\n"
        );
        assert_eq!(
            payload_uses(&src),
            [src.find(&nested).expect("the source should hold the use")]
        );
    }

    /// The `Result` is the instance that the use makes, not `F`, which the user wrote: a use
    /// of `F` alone is no use of the instance.
    #[test]
    fn instantiate_should_point_e0160_at_the_use_of_the_result_that_holds_the_enum() {
        let mut src = String::new();
        for n in 5..31 {
            writeln!(
                src,
                "enum E{n} {{\n    End\n    A(E{}, E{})\n}}",
                n + 1,
                n + 1
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("enum E31 {\n    End\n    A(i64, i64)\n}\n");
        src.push_str("enum F {\n    End\n    A(E5, E5, i64)\n}\n");
        src.push_str("extend F: Error {}\nfn main() {\n    let r: Result<F, F> = Result.Ok(F.End)\n    print(r)\n}\n");
        assert_eq!(
            payload_uses(&src),
            [src.find("Result.Ok")
                .expect("the source should hold the use")]
        );
    }

    /// The source of a program with `P`, then `decls`, then `main` with the body `body`. `P^32` and
    /// `P^28` in `decls` and `body` stand for `P` nested 32 and 28 levels deep.
    fn with_pairs(decls: &str, body: &str) -> String {
        let nested = |levels: usize| format!("{}i64{}", "P<".repeat(levels), ">".repeat(levels));
        let program = format!(
            "enum P<T> {{\n    End\n    A(T, T)\n}}\n{decls}fn main() {{\n{body}    print(1)\n}}\n"
        );
        program
            .replace("P^32", &nested(32))
            .replace("P^28", &nested(28))
    }

    /// How many E0160 the front end reports for `src`.
    fn payload_errors(src: &str) -> usize {
        let found = crate::front_end::front_end(src).1;
        let too_large = |d: &&Diagnostic| d.code() == crate::diagnostic::Code::PayloadTooLarge;
        found.iter().filter(too_large).count()
    }

    /// An earlier function ends in an expression, so `at` has that expression's span when `main`
    /// starts. `expr` puts `at` back, so the locals of `main` do not take that span.
    #[test]
    fn instantiate_should_not_leak_the_span_of_an_earlier_function_into_the_label() {
        let src = with_pairs(
            "fn a() -> i64 {\n    return 1\n}\n",
            "    let x: P^32 = P.End\n",
        );
        assert_eq!(
            payload_uses(&src),
            [src.find("P.End").expect("the source should hold the use")]
        );
    }

    /// `W` is no instance: two fields of `P^28` make it too large, and `W.End` only uses `W`. Each
    /// `P^28` alone is under the limit, so the error is on `W`.
    #[test]
    fn instantiate_should_give_no_e0160_label_for_an_enum_that_is_no_instance() {
        let src = with_pairs(
            "enum W {\n    End\n    A(P^28, P^28)\n}\n",
            "    let w = W.End\n",
        );
        assert_eq!(payload_errors(&src), 1);
        assert_eq!(payload_uses(&src), Vec::<usize>::new());
    }

    /// `G` is no instance: its declaration makes the instance of `P`, and `G.B` only uses `G`.
    #[test]
    fn instantiate_should_give_no_e0160_label_when_a_non_generic_enum_holds_the_instance() {
        let src = with_pairs("enum G {\n    A(P^32)\n    B\n}\n", "    let g = G.B\n");
        assert_eq!(payload_errors(&src), 1);
        assert_eq!(payload_uses(&src), Vec::<usize>::new());
    }

    /// `G` is no instance, so the instance `H<i64>` that holds it does not pass its use to `P`.
    #[test]
    fn instantiate_should_give_no_e0160_label_when_an_instance_holds_a_non_generic_enum() {
        let decls = "enum G {\n    A(P^32)\n    B\n}\nenum H<T> {\n    A(G)\n    B(T)\n}\n";
        let src = with_pairs(decls, "    let h: H<i64> = H.B(1)\n");
        assert_eq!(payload_errors(&src), 1);
        assert_eq!(payload_uses(&src), Vec::<usize>::new());
    }

    /// An instance holds an instance: `W.B` uses `W<P^32>`, which holds the instance of `P` that is
    /// over the limit. The local made both before any expression, so the label comes from the
    /// spread of the use of `W<P^32>`.
    #[test]
    fn instantiate_should_point_e0160_at_the_use_of_an_instance_that_holds_the_instance() {
        let src = with_pairs(
            "enum W<T> {\n    A(T)\n    B\n}\n",
            "    let w: W<P^32> = W.B\n",
        );
        assert_eq!(
            payload_uses(&src),
            [src.find("W.B").expect("the source should hold the use")]
        );
    }

    /// A struct instance has the label as an enum instance does. `P^30` is the type of the
    /// `None`. In the second row, `W<P^29>` holds the instance of `P` that is over the limit. The
    /// label then comes from the spread of the use of `W<P^29>`.
    #[test]
    fn instantiate_should_point_e0160_at_the_use_of_a_struct_instance() {
        let nested = |levels: usize| format!("{}i64{}", "P<".repeat(levels), ">".repeat(levels));
        let pair = "struct P<T> { a: T; b: T }\nstruct W<T> { p: T; n: i64 }\n";
        for ty in [nested(30), format!("W<{}>", nested(29))] {
            let src =
                format!("{pair}fn main() {{\n    let x: {ty}? = None\n    print(x == None)\n}}\n");
            let at = src.find("= None").expect("the source should hold the use") + 2;
            assert_eq!(payload_uses(&src), [at], "{ty}");
        }
        // The type arguments of the call make the instance, before its argument has the type.
        let src = format!(
            "{pair}fn h<T>(x: T?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(h<{}>(None))\n}}\n",
            nested(30)
        );
        let at = src.find("h<P").expect("the source should hold the use");
        assert_eq!(payload_uses(&src), [at]);
    }

    /// The type of `None` is an optional of the instance, and the type of `[]` an array of it.
    #[test]
    fn instantiate_should_point_e0160_at_an_expression_whose_type_is_an_optional_or_array() {
        for (ty, value) in [("P^32?", "None"), ("[P^32]", "[]")] {
            let src = with_pairs("", &format!("    let x: {ty} = {value}\n"));
            let at = src.rfind(value).expect("the source should hold the use");
            assert_eq!(payload_uses(&src), [at], "{ty}");
        }
    }

    /// A `Result` that holds an instance of `P`, through another `Result`: the error is at the
    /// declaration of `P`, as for a `Result` that holds the instance directly. The wording is
    /// in `build_should_name_the_result_that_holds_an_instance_of_a_generic_enum`.
    #[test]
    fn instantiate_should_report_e0160_at_the_declaration_of_an_instance_that_a_result_holds() {
        let pairs = format!("{}i64{}", "P<".repeat(28), ">".repeat(28));
        let src = format!(
            "enum P<T> {{\n    End\n    A(T, T)\n}}\nfn main() {{\n    let r: Result<Result<{pairs}, string>, string> = Result.Err(\"e\")\n    print(r)\n}}\n"
        );
        // `P` is at byte 5 of line 1; `print(r)` warns W0015 on the result `r`.
        let r_at = src.rfind('r').expect("the source should print `r`");
        assert_eq!(
            front_end_reports(&src),
            [
                (crate::diagnostic::Code::PayloadTooLarge, 5),
                (crate::diagnostic::Code::PrintsOptional, r_at),
            ]
        );
    }

    /// Reached by `check` only through `front_end`: the checker sees no instance.
    #[test]
    fn checked_should_not_find_the_payload_of_an_instance() {
        let (program, diagnostics) = crate::front_end::checked(&nested_pairs(32));
        assert!(program.is_some(), "{diagnostics:?}");
    }

    /// `Result<F, F>` holds an `F` of 2^32 bytes, though the payload of `F` is 8 bytes less:
    /// the error names `F`, which the user wrote, and not the prelude's `Result`. `F` holds two
    /// `E5` and an `i64`, where `E5` starts a chain of 27 enums that each hold two of the next.
    #[test]
    fn instantiate_should_name_the_user_enum_that_a_result_holds() {
        let mut src = String::new();
        for n in 5..31 {
            writeln!(
                src,
                "enum E{n} {{\n    End\n    A(E{}, E{})\n}}",
                n + 1,
                n + 1
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("enum E31 {\n    End\n    A(i64, i64)\n}\n");
        let at = src.len() + "enum ".len();
        src.push_str("enum F {\n    End\n    A(E5, E5, i64)\n}\n");
        src.push_str("extend F: Error {}\nfn main() {\n    let r: Result<F, F> = Result.Ok(F.End)\n    print(r)\n}\n");
        let r_at = src.rfind('r').expect("the source should print `r`");
        assert_eq!(
            front_end_reports(&src),
            [
                (crate::diagnostic::Code::PayloadTooLarge, at),
                (crate::diagnostic::Code::PrintsOptional, r_at),
            ]
        );
    }

    /// GIVEN a chain of 29 structs: `S0` holds two `i64`, and each `S{k}` holds two of the one
    /// before it, so `S28` holds 2^32 bytes inline, and `main` binds an `S28?`
    /// WHEN the front end runs on it
    /// THEN the one error is E0160 at the name of `S28`, the first struct at the limit
    #[test]
    fn struct_above_the_limit_should_be_e0160() {
        let mut src = String::from("struct S0 { a: i64; b: i64 }\n");
        for k in 1..28 {
            writeln!(src, "struct S{k} {{ a: S{}; b: S{} }}", k - 1, k - 1)
                .expect("writing to a `String` should succeed");
        }
        let at = src.len() + "struct ".len();
        src.push_str("struct S28 { a: S27; b: S27 }\n");
        src.push_str("fn main() {\n    let x: S28? = None\n    let _ = x\n}\n");
        assert_eq!(
            front_end_reports(&src),
            [(crate::diagnostic::Code::PayloadTooLarge, at)]
        );
    }

    /// `n` structs in a chain: `C{k}` holds `C{k-1}` twice, with `[T]` and `T?`, so `C{n}<i64>`
    /// makes 2^n - 1 instances in all.
    fn struct_chain(n: usize) -> String {
        let mut src = String::from("struct C1<T> {\n    a: [T]\n    b: T?\n}\n");
        for k in 2..=n {
            let prev = k - 1;
            writeln!(
                src,
                "struct C{k}<T> {{\n    a: C{prev}<[T]>\n    b: C{prev}<T?>\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        write!(src, "fn main() {{\n    let x: C{n}<i64>? = None\n}}\n")
            .expect("writing to a `String` should succeed");
        src
    }

    /// The same chain of generic enums.
    fn enum_chain(n: usize) -> String {
        let mut src = String::from("enum E1<T> {\n    A([T])\n    B(T?)\n}\n");
        for k in 2..=n {
            let prev = k - 1;
            writeln!(
                src,
                "enum E{k}<T> {{\n    A(E{prev}<[T]>)\n    B(E{prev}<T?>)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        write!(src, "fn main() {{\n    let x: E{n}<i64>? = None\n}}\n")
            .expect("writing to a `String` should succeed");
        src
    }

    /// The same chain of generic functions: `g{k}` calls `g{k-1}` twice.
    fn function_chain(n: usize) -> String {
        let mut src = String::from("fn g1<T>(x: i64) -> i64 {\n    x + 1\n}\n");
        for k in 2..=n {
            let prev = k - 1;
            writeln!(
                src,
                "fn g{k}<T>(x: i64) -> i64 {{\n    g{prev}<[T]>(x) + g{prev}<T?>(x)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        write!(src, "fn main() {{\n    let y = g{n}<i64>(0)\n}}\n")
            .expect("writing to a `String` should succeed");
        src
    }

    /// `src` checked with the prelude, then monomorphized with `limit`, not `INSTANCE_LIMIT`.
    fn mono_with_limit(src: &str, limit: usize) -> Mono {
        let (program, diagnostics) = crate::front_end::checked(src);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        Mono::with_limit(program, limit)
    }

    /// The name, the span start and the instance count that `busiest` gives for `src` when the
    /// worklist has stopped at `limit`.
    fn busiest_at(src: &str, limit: usize) -> (String, usize, usize) {
        let mut mono = mono_with_limit(src, limit);
        mono.expand();
        let (name, at, count) = mono.busiest();
        (name, at.start(), count)
    }

    /// A chain of 6 items makes 2^6 - 1 = 63 instances, so the limit 63 holds and the limit 62
    /// does not. At 62, the worklist stops while it makes the 32nd of the 32 instances of the
    /// item `first`, which is the first in the chain. The instances come level by level.
    fn assert_chain_stops_at_its_first_item(row: &str, src: &str, first: &str) {
        let at = src.find(first).expect("the source should declare the item");
        let found = mono_with_limit(src, 62).run().err();
        let found = found.unwrap_or_else(|| panic!("{row}: 63 instances should pass the limit 62"));
        let reports: Vec<_> = found.iter().map(|d| (d.code(), d.span().start())).collect();
        assert_eq!(
            reports,
            [(crate::diagnostic::Code::TooManyInstances, at)],
            "{row}"
        );
        assert_eq!(busiest_at(src, 62), (first.to_string(), at, 32), "{row}");
        let at_limit = mono_with_limit(src, 63).run().err();
        assert!(
            at_limit.is_none(),
            "{row}: 63 instances should hold the limit 63"
        );
    }

    #[test]
    fn mono_should_report_e0163_at_the_first_struct_of_a_chain_over_the_limit() {
        assert_chain_stops_at_its_first_item("struct", &struct_chain(6), "C1");
    }

    #[test]
    fn mono_should_report_e0163_at_the_first_enum_of_a_chain_over_the_limit() {
        assert_chain_stops_at_its_first_item("enum", &enum_chain(6), "E1");
    }

    #[test]
    fn mono_should_report_e0163_at_the_first_function_of_a_chain_over_the_limit() {
        assert_chain_stops_at_its_first_item("function", &function_chain(6), "g1");
    }

    /// The user's `W` has 2 instances and the prelude's `Result` has more, so `Result` is the
    /// busiest item of the program. The error is not at `Result`, which is in the prelude, but at
    /// the user's source.
    #[test]
    fn mono_should_name_the_prelude_item_that_has_the_most_instances_and_point_into_user_source() {
        let src = "struct W<T> {\n    v: T\n}\nstruct E1: Error { fn to_string(self) -> string { \"1\" } }\nstruct E2: Error { fn to_string(self) -> string { \"2\" } }\nfn main() {\n    let a: W<i64> = W(v: 1)\n    let b: W<bool> = W(v: true)\n    let c: Result<i64, string> = Result.Ok(1)\n    let d: Result<i64, E1> = Result.Ok(1)\n    let e: Result<bool, string> = Result.Ok(true)\n    let f: Result<bool, E1> = Result.Ok(true)\n    let g: Result<string, E2> = Result.Ok(\"a\")\n}\n";
        let program = (mono_with_limit(src, INSTANCE_LIMIT).run())
            .unwrap_or_else(|found| panic!("{found:?}"));
        let results = program
            .enums
            .iter()
            .filter(|e| e.name.starts_with("Result<"))
            .count();
        assert_eq!(
            results, 5,
            "the prelude's enum should have the most instances"
        );
        let found = mono_with_limit(src, 4)
            .run()
            .expect_err("7 instances pass 4");
        assert_eq!(found.len(), 1);
        assert!(!found[0].span().in_prelude(), "{found:?}");
        assert_eq!(
            found[0].span().start(),
            // The 5th instance comes from the types of the locals of `main`, before any expression
            // of it: the place is the name of `main`.
            src.find("main").expect("the source should have `main`"),
            "{found:?}"
        );
        let mut mono = mono_with_limit(src, 4);
        mono.expand();
        let (name, decl, _) = mono.busiest();
        assert_eq!(name, "Result");
        assert!(decl.in_prelude());
    }

    /// The aliases make all the instances in the prelude's `Result`, each written type is small,
    /// and the user has no generic item. The error is one E0163 at the user's source.
    #[test]
    fn mono_should_report_e0163_for_a_chain_of_aliases_over_a_prelude_enum() {
        let mut src = "struct E1<T>: Error { v: T }\nstruct E2<T>: Error { v: T }\ntype B1<T> = Result<[T], E1<T?>>\n".to_string();
        for k in 2..=6 {
            let prev = k - 1;
            let wrap = if k % 2 == 0 { "E2" } else { "E1" };
            writeln!(
                src,
                "type B{k}<T> = Result<B{prev}<[T]>, {wrap}<B{prev}<T?>>>"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("fn main() {\n    let x: B6<i64>? = None\n    print(x == None)\n}\n");
        let found = mono_with_limit(&src, 20).run().err();
        let found = found.expect("the instances of `Result` should pass the limit 20");
        let reports: Vec<_> = found
            .iter()
            .map(|d| (d.code(), d.span().in_prelude()))
            .collect();
        assert_eq!(
            reports,
            [(crate::diagnostic::Code::TooManyInstances, false)]
        );
        let mut mono = mono_with_limit(&src, 20);
        mono.expand();
        assert_eq!(mono.busiest().0, "Result");
    }

    /// The instances of the prelude's `Result` come from the field types of a class that no
    /// expression uses. The count passes the limit while `mono` lowers `K`, and `main`, which
    /// comes later, is not the place.
    #[test]
    fn mono_should_point_e0163_at_the_item_whose_types_make_the_instances_of_the_prelude() {
        let mut src = "struct E1<T>: Error { v: T }\nstruct E2<T>: Error { v: T }\ntype B1<T> = Result<[T], E1<T?>>\n".to_string();
        for k in 2..=6 {
            let prev = k - 1;
            let wrap = if k % 2 == 0 { "E2" } else { "E1" };
            writeln!(
                src,
                "type B{k}<T> = Result<B{prev}<[T]>, {wrap}<B{prev}<T?>>>"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str(
            "struct K {\n    a: B6<i64>?\n    b: B6<bool>?\n}\nfn main() {\n    print(1)\n}\n",
        );
        let found = mono_with_limit(&src, 40).run().err();
        let found = found.expect("the instances of `Result` should pass the limit 40");
        let at: Vec<_> = found.iter().map(|d| d.span().start()).collect();
        assert_eq!(at, [src.find('K').expect("the source should declare K")]);
    }

    /// `main` makes 5 instances: 3 of `Result`, `W<i64>` and the `contains` of `[W<i64>]`. The
    /// worklist then lowers the body of that `contains`, a function of the prelude, and its `==`
    /// makes the 6th instance, `W<i64>.eq`, which passes the limit 5. The `Result` of the prelude
    /// has the most instances, so the error is at the user's source that reached the prelude's
    /// `contains`: the call, which is not the last expression of `main`, and not the place of an
    /// item that the worklist lowered before.
    #[test]
    fn mono_should_point_e0163_at_the_call_that_reached_an_item_of_the_prelude() {
        let src = "struct W<T>: Eq {\n    v: T\n    fn eq(self, other: Self) -> bool {\n        true\n    }\n}\nstruct E1: Error { fn to_string(self) -> string { \"1\" } }\nfn main() {\n    let c: Result<i64, string> = Result.Ok(1)\n    let d: Result<i64, E1> = Result.Ok(1)\n    let e: Result<bool, string> = Result.Ok(true)\n    let ws = [W(v: 1)]\n    print(ws.contains(W(v: 1)))\n    print(2)\n}\n";
        let found = mono_with_limit(src, 5)
            .run()
            .expect_err("6 instances pass 5");
        let at: Vec<_> = found.iter().map(|d| d.span().start()).collect();
        assert_eq!(
            at,
            [src.find("ws.contains")
                .expect("the source should have the call")]
        );
        let mut mono = mono_with_limit(src, 5);
        mono.expand();
        assert_eq!(mono.busiest().0, "Result");
    }

    /// The error of an instance that comes from the user's source relies on this: no item of the
    /// prelude makes an instance until the user's source reaches it.
    #[test]
    fn mono_should_make_no_instance_for_the_items_of_the_prelude_alone() {
        let mut mono = mono_with_limit("fn main() {}\n", 0);
        mono.expand();
        assert_eq!(mono.instances, 0);
    }

    fn alias_chain_source(n: usize) -> String {
        let mut src = String::from("enum P<A, B> {\n    X(A)\n    Y(B)\n}\n\n");
        src.push_str("type A0000 = P<i64, i64>\n");
        for i in 1..=n {
            writeln!(src, "type A{i:04} = P<A{:04}, A{:04}>", i - 1, i - 1)
                .expect("writing to a `String` should succeed");
        }
        src.push_str("type B0000<T> = P<T, T>\n");
        for i in 1..=n {
            writeln!(
                src,
                "type B{i:04}<T> = P<B{:04}<T>, B{:04}<T>>",
                i - 1,
                i - 1
            )
            .expect("writing to a `String` should succeed");
        }
        writeln!(
            src,
            "\nstruct C {{\n    v: A{n:04}\n    o: A{n:04}?\n}}\n\nenum E {{\n    V(A{n:04})\n    W([A{n:04}])\n}}\n\nenum G<T> {{\n    V(B{n:04}<T>)\n    W\n}}\n\nfn main() {{"
        )
        .expect("writing to a `String` should succeed");
        src.push_str("    let a0000: A0000 = P.Y(2)\n");
        for i in 1..=n {
            writeln!(src, "    let a{i:04}: A{i:04} = P.X(a{:04})", i - 1)
                .expect("writing to a `String` should succeed");
        }
        src.push_str("    let b0000: B0000<i64> = P.X(1)\n");
        for i in 1..=n {
            writeln!(src, "    let b{i:04}: B{i:04}<i64> = P.X(b{:04})", i - 1)
                .expect("writing to a `String` should succeed");
        }
        writeln!(
            src,
            "    let c = C(v: a{n:04}, o: a{n:04})\n    let es = [E.V(a{n:04}), E.W([a{n:04}])]\n    let gs = [G.V(b{n:04}), G.W]\n    print(c.o == None)\n    print(shape(c.v))\n    for e in es {{\n        match e {{\n            E.V(x) => print(shape(x))\n            E.W(xs) => print(xs.len())\n        }}\n    }}\n    for g in gs {{\n        match g {{\n            G.V(q) => print(shape(q))\n            G.W => print(0)\n        }}\n    }}\n}}\n\nfn shape<A, B>(p: P<A, B>) -> i64 {{\n    match p {{\n        P.X(_) => 1\n        P.Y(_) => 2\n    }}\n}}"
        )
        .expect("writing to a `String` should succeed");
        src
    }

    fn delimiters_balanced(name: &str) -> bool {
        let mut stack = Vec::new();
        for ch in name.chars() {
            match ch {
                '<' | '[' | '(' => stack.push(ch),
                '>' if stack.pop() != Some('<') => return false,
                ']' if stack.pop() != Some('[') => return false,
                ')' if stack.pop() != Some('(') => return false,
                _ => {}
            }
        }
        stack.is_empty()
    }

    #[test]
    fn mono_should_name_an_alias_chain_in_linear_steps() {
        let steps = |n| {
            let src = alias_chain_source(n);
            let (program, diagnostics) = crate::front_end::checked(&src);
            let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
            crate::types::WRITE_STEPS.set(0);
            Mono::new(program)
                .run()
                .unwrap_or_else(|found| panic!("{found:?}"));
            crate::types::WRITE_STEPS.get()
        };
        let (a, b, c) = (steps(20), steps(40), steps(60));
        crate::mir::tests::assert_near_linear(a, b, c);
    }

    #[test]
    fn cut_instance_names_should_reuse_cut_children_with_balanced_delimiters() {
        let src = "enum P<A, B> {\n    X(A)\n    Y(B)\n}\nstruct S<A, B> {\n    a: A\n    b: B\n}\ninterface I<T> {\n    fn tag(self) -> i64\n}\nstruct Box<T>: I<T> {\n    v: T\n    fn tag(self) -> i64 { 1 }\n}\ntype A0 = P<i64, i64>\ntype A1 = P<A0, A0>\ntype A2 = P<A1, A1>\ntype A3 = P<A2, A2>\ntype A4 = P<A3, A3>\ntype A5 = P<A4, A4>\ntype A6 = P<A5, A5>\nfn f<T>(x: T) -> i64 { 1 }\nfn main() {\n    let a0: A0 = P.X(1)\n    let a1: A1 = P.X(a0)\n    let a2: A2 = P.X(a1)\n    let a3: A3 = P.X(a2)\n    let a4: A4 = P.X(a3)\n    let a5: A5 = P.X(a4)\n    let a6: A6 = P.X(a5)\n    let s = S(a: a5, b: a5)\n    let opt: A6? = a6\n    let iface: any I<A6> = Box(v: a6)\n    let opt_iface: (any I<A6>)? = iface\n    print(f(a6) + f([a6]) + f(opt) + f(iface) + f(opt_iface) + f(s))\n}\n";
        let program = instantiated(src);
        let names: Vec<&str> = program
            .functions
            .iter()
            .map(|f| f.name.as_str())
            .chain(program.enums.iter().map(|e| e.name.as_str()))
            .chain(program.structs.iter().map(|s| s.name.as_str()))
            .collect();
        for prefix in [
            "P<P<...>, P<...>>#",
            "S<P<...>, P<...>>#",
            "f<P<...>>#",
            "f<S<...>>#",
            "f<[P<...>]>#",
            "f<P<...>?>#",
            "f<any I<P<...>>>#",
            "f<(any I<P<...>>)?>#",
        ] {
            assert!(
                names.iter().any(|name| name.starts_with(prefix)),
                "missing `{prefix}` in {names:?}"
            );
        }
        let distinct: FxHashSet<&str> = names.iter().copied().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        for name in &names {
            assert!(delimiters_balanced(name), "unbalanced `{name}`");
            assert_eq!(name.contains('#'), name.contains("..."), "{name}");
        }
    }

    #[test]
    fn method_names_should_reach_owner_and_conformance_arguments_before_naming() {
        let conformance_steps = |n| {
            let mut src =
                String::from("enum P<A, B> {\n    X(A)\n    Y(B)\n}\ntype A0 = P<i64, i64>\n");
            for i in 1..=n {
                writeln!(src, "type A{i} = P<A{}, A{}>", i - 1, i - 1)
                    .expect("writing to a `String` should succeed");
            }
            writeln!(
                src,
                "interface Conv<T> {{\n    fn f<U>(self, u: U) -> U\n}}\nstruct C {{}}\nextend C: Conv<A{n}> {{\n    fn f<U>(self, u: U) -> U {{ u }}\n}}"
            )
            .expect("writing to a `String` should succeed");
            for i in 0..n {
                writeln!(src, "struct T{i} {{}}").expect("writing to a `String` should succeed");
            }
            src.push_str("fn main() {\n    let c = C()\n");
            for i in 0..n {
                writeln!(src, "    let _ = c.f(T{i}())")
                    .expect("writing to a `String` should succeed");
            }
            src.push_str("}\n");
            let (program, diagnostics) = crate::front_end::checked(&src);
            let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
            crate::types::WRITE_STEPS.set(0);
            Mono::new(program)
                .run()
                .unwrap_or_else(|found| panic!("{found:?}"));
            crate::types::WRITE_STEPS.get()
        };
        crate::mir::tests::assert_near_linear(
            conformance_steps(20),
            conformance_steps(40),
            conformance_steps(60),
        );

        let prefix = "enum P<A, B> {\n    X(A)\n    Y(B)\n}\nstruct Stack<T> {\n    items: [T]\n}\nextend<T> Stack<[T]> {\n    fn flat(self) -> i64 { self.items.len() }\n}\ntype A0 = P<i64, i64>\ntype A1 = P<A0, A0>\ntype A2 = P<A1, A1>\ntype A3 = P<A2, A2>\ntype A4 = P<A3, A3>\ntype A5 = P<A4, A4>\nfn main() {\n    let a0: A0 = P.X(1)\n    let a1: A1 = P.X(a0)\n    let a2: A2 = P.X(a1)\n    let a3: A3 = P.X(a2)\n    let a4: A4 = P.X(a3)\n    let a5: A5 = P.X(a4)\n";
        let direct = instantiated(&format!(
            "{prefix}    print(Stack(items: [[a5]]).flat())\n}}\n"
        ));
        let bound = instantiated(&format!(
            "{prefix}    let s = Stack(items: [[a5]])\n    print(s.flat())\n}}\n"
        ));
        let flat_name = |program: &Program| {
            program
                .functions
                .iter()
                .map(|f| f.name.as_str())
                .find(|name| name.contains(".flat"))
                .expect("the program should instantiate `flat`")
                .to_owned()
        };
        let direct_name = flat_name(&direct);
        let bound_name = flat_name(&bound);
        assert_eq!(direct_name, bound_name);
        assert!(direct_name.starts_with("Stack<...>.flat#"), "{direct_name}");
    }

    // A non-generic long conformance argument keeps its whole name, matching the fast path.
    #[test]
    fn non_generic_long_conformance_arg_should_match_fast_path() {
        let l252 = format!("L{}", "a".repeat(251));
        let base = format!(
            "struct {l252} {{}}\ninterface Conv<T> {{\n    fn convert(self) -> i64\n}}\nstruct C {{}}\nextend C: Conv<{l252}> {{\n    fn convert(self) -> i64 {{ 1 }}\n}}\nfn main() {{\n    print(C().convert())\n}}\n"
        );
        let with_generic = format!("fn id<T>(x: T) -> T {{ x }}\n{base}");
        let expected = format!("C.Conv<{l252}>.convert");
        for (row, src, fast) in [("fast", &base, true), ("mono", &with_generic, false)] {
            let program = instantiated(src);
            assert_eq!(program.fast_path, fast, "{row}");
            let names = function_names(&program);
            assert!(names.contains(&expected.as_str()), "{row}: {names:?}");
            for name in &names {
                assert!(
                    !name.contains("...") && !name.contains('#'),
                    "{row}: {name}"
                );
            }
        }
    }

    #[test]
    fn mono_should_name_a_nested_optional_chain_in_linear_steps() {
        let optional_chain = |n| {
            let mut src =
                String::from("fn wrap<T>(t: T) -> T? {\n    t\n}\nfn main() {\n    let a0 = 1\n");
            for k in 1..=n {
                writeln!(src, "    let a{k} = wrap(a{})", k - 1)
                    .expect("writing to a `String` should succeed");
            }
            src + "}\n"
        };
        let steps = |n| {
            let src = optional_chain(n);
            let (program, diagnostics) = crate::front_end::checked(&src);
            let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
            crate::types::WRITE_STEPS.set(0);
            let mono = Mono::new(program)
                .run()
                .unwrap_or_else(|found| panic!("{found:?}"));
            (crate::types::WRITE_STEPS.get(), mono)
        };
        let ((s1, program), (s2, _), (s3, _)) = (steps(300), steps(600), steps(900));
        crate::mir::tests::assert_near_linear(s1, s2, s3);

        let names = function_names(&program);
        let distinct: FxHashSet<&str> = names.iter().copied().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        for name in &names {
            assert!(name.len() <= NAME_LIMIT + 64, "{name}");
            assert!(delimiters_balanced(name), "unbalanced `{name}`");
            assert_eq!(name.contains('#'), name.contains("..."), "{name}");
        }
    }

    #[test]
    fn an_uninstantiated_generic_struct_should_leave_the_fast_path_and_be_dropped() {
        // Must-pass check that holds before and after the fix.
        let before = FAST_PATHS.get();
        let program = instantiated("struct P { x: i64 }\nfn main() {\n    print(1)\n}");
        assert_eq!(
            FAST_PATHS.get() - before,
            1,
            "non-generic struct alone, unchanged"
        );
        let names: Vec<&str> = program.structs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["P"], "non-generic struct alone, unchanged");

        // Every row in this table fails before `instantiate` checks `program.structs`.
        let mut red = Vec::new();
        for (row, src, want_structs) in [
            (
                "generic struct with field",
                "struct _Box<T> { v: T }\nfn main() {\n    print(1)\n}",
                vec![],
            ),
            (
                "generic struct with Eq",
                "struct _Box<T>: Eq { v: T }\nfn main() {\n    print(1)\n}",
                vec![],
            ),
            (
                "generic struct with optional field",
                "struct _Opt<T> { v: T? }\nfn main() {\n    print(1)\n}",
                vec![],
            ),
            (
                "fieldless generic struct",
                "struct _Tag<T> {}\nfn main() {\n    print(1)\n}",
                vec![],
            ),
            (
                "generic struct with array field",
                "struct _Wrap<T> { xs: [T] }\nfn main() {\n    print(1)\n}",
                vec![],
            ),
            (
                "non-generic struct beside generic struct",
                "struct P { x: i64 }\nstruct _Box<T> { v: T }\nfn main() {\n    print(1)\n}",
                vec!["P"],
            ),
        ] {
            let before = FAST_PATHS.get();
            let program = instantiated(src);
            let fast = FAST_PATHS.get() - before;
            let names: Vec<&str> = program.structs.iter().map(|s| s.name.as_str()).collect();
            if fast != 0 || names != want_structs {
                red.push(format!(
                    "row `{row}`: fast={fast}, structs={names:?}, wanted structs={want_structs:?}"
                ));
            }
        }
        assert!(
            red.is_empty(),
            "{} red rows:\n{}",
            red.len(),
            red.join("\n")
        );
    }

    #[test]
    fn assert_concrete_should_reject_generic_struct_fields_and_type_params() {
        let param = Type::intern(TypeKind::Param(crate::symbol::Symbol::intern("T"), 0));
        let assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));

        let mut struct_param = instantiated("struct S { x: i64 }\nfn main() {}");
        struct_param.structs[0].fields[0].ty = param;

        let mut struct_assoc = instantiated("struct S { x: i64 }\nfn main() {}");
        struct_assoc.structs[0].fields[0].ty = assoc;

        let mut fieldless_struct = instantiated("struct S {}\nfn main() {}");
        fieldless_struct.structs[0]
            .type_params
            .push("T".to_string());

        let mut fieldless_enum = instantiated("enum E { A }\nfn main() {}");
        fieldless_enum.enums[0].type_params.push("T".to_string());

        let mut empty_fn = instantiated("fn f() {}\nfn main() {}");
        empty_fn.functions[0].type_params.push("T".to_string());

        let mut red = Vec::new();
        for (row, program) in [
            ("struct field with Param", struct_param),
            ("struct field with Assoc", struct_assoc),
            ("fieldless struct with type_params", fieldless_struct),
            ("fieldless enum with type_params", fieldless_enum),
            ("empty fn with type_params", empty_fn),
        ] {
            let caught = std::panic::catch_unwind(|| assert_concrete(&program));
            if caught.is_ok() {
                red.push(format!("row `{row}`: assert_concrete did not panic"));
            }
        }
        assert!(
            red.is_empty(),
            "{} red rows:\n{}",
            red.len(),
            red.join("\n")
        );
    }

    /// A 17-item chain whose 10th link references links 9 and 8, producing 98,303 instances.
    fn chain_17_sub100k(kind: &str) -> String {
        let mut src = String::new();
        if kind == "enum" {
            src.push_str("enum C1<T> {\n    A([T])\n    B(T?)\n}\n");
            for k in 2..=17 {
                let (left, right) = if k == 10 { (9, 8) } else { (k - 1, k - 1) };
                writeln!(
                    src,
                    "enum C{k}<T> {{\n    A(C{left}<[T]>)\n    B(C{right}<T?>)\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
        } else {
            writeln!(src, "{kind} C1<T> {{\n    a: [T]\n    b: T?\n}}")
                .expect("writing to a `String` should succeed");
            for k in 2..=17 {
                let (left, right) = if k == 10 { (9, 8) } else { (k - 1, k - 1) };
                writeln!(
                    src,
                    "{kind} C{k}<T> {{\n    a: C{left}<[T]>\n    b: C{right}<T?>\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
        }
        src.push_str("fn main() {\n    let x: C17<i64>? = None\n    print(x == None)\n}\n");
        src
    }

    #[test]
    fn mono_should_reject_the_17_struct_repro_under_the_instance_limit() {
        let src = chain_17_sub100k("struct");
        let (program, diagnostics) = crate::front_end::checked(&src);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let Err(found) = instantiate(program) else {
            panic!("the 17-struct chain should stop with E0163 under the default limit");
        };
        let codes: Vec<_> = found.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [crate::diagnostic::Code::TooManyInstances]);
    }

    fn assert_chain_rejected(src: &str, want_kind: InstanceLimit, check_user_span: bool) {
        let mut mono = mono_with_limits(src, Limits::DEFAULT);
        mono.expand();
        assert_eq!(mono.limit_hit(), Some(want_kind));
        let found = mono.stuck_diagnostics();
        let found = if found.is_empty() {
            vec![mono.too_many_instances()]
        } else {
            found
        };
        let codes: Vec<_> = found.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [crate::diagnostic::Code::TooManyInstances]);
        if check_user_span {
            assert!(
                !found[0].span().in_prelude(),
                "span pointed into prelude ({:?})",
                found[0].span()
            );
        }
    }

    #[test]
    fn mono_should_reject_17_enum_chain_below_100k() {
        assert_chain_rejected(&chain_17_sub100k("enum"), InstanceLimit::Instances, false);
    }

    #[test]
    fn mono_should_reject_three_14_level_result_aliases_below_100k() {
        let mut result_chain = String::from(
            "struct E1<T>: Error { v: T }\nstruct E2<T>: Error { v: T }\ntype B1<T> = Result<[[T]], E1<[T?]>>\n",
        );
        for k in 2..=14 {
            let prev = k - 1;
            let wrap = if k % 2 == 0 { "E2" } else { "E1" };
            writeln!(
                result_chain,
                "type B{k}<T> = Result<B{prev}<[T]>, {wrap}<B{prev}<T?>>>"
            )
            .expect("writing to a `String` should succeed");
        }
        result_chain.push_str(
            "fn main() {\n    let a: B14<i64>? = None\n    let b: B14<bool>? = None\n    let c: B14<string>? = None\n    print(a == None && b == None && c == None)\n}\n",
        );
        assert_chain_rejected(&result_chain, InstanceLimit::ArrayTypes, true);
    }

    #[test]
    fn mono_should_stop_without_overshooting_when_locals_pass_the_instance_limit() {
        let mut src = String::from("struct Pair<A, B> {\n    a: A\n    b: B\n}\n");
        src.push_str("type B1<T> = Pair<[T], T?>\n");
        for k in 2..=8 {
            let prev = k - 1;
            writeln!(src, "type B{k}<T> = Pair<B{prev}<[T]>, B{prev}<T?>>")
                .expect("writing to a `String` should succeed");
        }
        src.push_str(
            "fn main() {\n    let a: B8<i64>? = None\n    let b: B8<bool>? = None\n    let c: B8<f64>? = None\n    let d: B8<string>? = None\n    print(a == None && b == None && c == None && d == None)\n}\n",
        );
        let mut mono = mono_with_limit(&src, 10);
        mono.expand();
        assert!(
            mono.instances <= 11,
            "mono made {} instances after limit 10",
            mono.instances
        );
        let Err(found) = mono_with_limit(&src, 10).run() else {
            panic!("locals over the instance limit should return E0163");
        };
        let codes: Vec<_> = found.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [crate::diagnostic::Code::TooManyInstances]);
    }

    #[test]
    fn mono_should_bound_walk_visits_when_print_exceeds_the_instance_limit() {
        let mut src = String::from("struct S1<T> {\n    a: [T]\n    b: T?\n}\n");
        for k in 2..=10 {
            let prev = k - 1;
            writeln!(
                src,
                "struct S{k}<T> {{\n    a: S{prev}<[T]>\n    b: S{prev}<T?>\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("fn main() {\n    let x: S10<i64>? = None\n    print(x)\n}\n");
        WALK_VISITS.set(0);
        let Err(found) = mono_with_limit(&src, 50).run() else {
            panic!("print over the instance limit should return E0163");
        };
        let visits = WALK_VISITS.get();
        assert!(
            visits <= 400,
            "walk visited {visits} entries for instance limit 50"
        );
        let codes: Vec<_> = found.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [crate::diagnostic::Code::TooManyInstances]);
    }

    fn mono_with_limits(src: &str, limits: Limits) -> Mono {
        let (program, diagnostics) = crate::front_end::checked(src);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        Mono::with_limits(program, limits)
    }

    #[test]
    fn mono_should_bound_generic_array_types_regardless_of_non_generic_cache_order() {
        let generic = "fn make<T>(x: T) -> i64 {\n    let a: [T] = [x]\n    let b: [[T]] = [a]\n    b.len()\n}\n";
        let without_cache = format!("{generic}fn main() {{\n    print(make(1))\n}}\n");
        let with_cache = format!(
            "{generic}fn main() {{\n    let a: [i64] = [1]\n    let b: [[i64]] = [a]\n    print(b.len() + make(1))\n}}\n"
        );
        for (row, src) in [
            ("generic first", without_cache),
            ("non-generic pre-cached", with_cache),
        ] {
            let mut exact = mono_with_limits(
                &src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: 2,
                    expansion: EXPANSION_LIMIT,
                },
            );
            exact.expand();
            assert_eq!(exact.array_types, 2, "{row}");
            assert_eq!(exact.limit_hit(), None, "{row}");
            assert_eq!(exact.busiest_arrays().0, "make", "{row}");
            assert_eq!(exact.busiest_arrays().2, 2, "{row}");
            assert!(
                mono_with_limits(
                    &src,
                    Limits {
                        instances: INSTANCE_LIMIT,
                        arrays: 2,
                        expansion: EXPANSION_LIMIT,
                    },
                )
                .run()
                .is_ok(),
                "{row}: array_limit 2 should pass"
            );
            let mut over = mono_with_limits(
                &src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: 1,
                    expansion: EXPANSION_LIMIT,
                },
            );
            over.expand();
            assert_eq!(over.limit_hit(), Some(InstanceLimit::ArrayTypes), "{row}");
            let Err(found) = mono_with_limits(
                &src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: 1,
                    expansion: EXPANSION_LIMIT,
                },
            )
            .run() else {
                panic!("{row}: array_limit 1 should fail");
            };
            assert_eq!(
                found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "{row}"
            );
        }
    }

    #[test]
    fn mono_should_report_array_type_limit_for_prelude_item_in_user_source() {
        let mut src = String::from(
            "struct E1<T>: Error { v: T }\nstruct E2<T>: Error { v: T }\ntype B1<T> = Result<[[T]], E1<[T?]>>\n",
        );
        for k in 2..=14 {
            let prev = k - 1;
            let wrap = if k % 2 == 0 { "E2" } else { "E1" };
            writeln!(
                src,
                "type B{k}<T> = Result<B{prev}<[T]>, {wrap}<B{prev}<T?>>>"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("struct Holder {\n    x: B14<i64>?\n}\nfn main() {\n    print(1)\n}\n");
        let holder_at = src
            .find("Holder")
            .expect("the source should declare `Holder`");
        let mut mono = mono_with_limits(&src, Limits::DEFAULT);
        mono.expand();
        assert_eq!(mono.limit_hit(), Some(InstanceLimit::ArrayTypes));
        assert_eq!(mono.busiest_arrays().0, "Result");
        assert!(mono.busiest_arrays().1.in_prelude());
        let Err(found) = mono_with_limits(&src, Limits::DEFAULT).run() else {
            panic!("Holder over B15 should fail with E0163");
        };
        let reports: Vec<_> = found
            .iter()
            .map(|d| (d.code(), d.span().start(), d.span().in_prelude()))
            .collect();
        assert_eq!(
            reports,
            [(crate::diagnostic::Code::TooManyInstances, holder_at, false)]
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "table test covering every generic item kind and exact expansion weight"
    )]
    fn mono_should_bound_expansion_units_for_each_generic_item_kind() {
        let cases = [
            (
                "generic function",
                "fn f<T>(x: T) -> i64 {\n    let a = 1\n    a + 2\n}\nfn main() {\n    print(f(1))\n}\n"
                    .to_string(),
                "f",
                9usize,
            ),
            (
                "generic method",
                "struct Box {\n    fn read<T>(self, x: T) -> T {\n        let a = x\n        a\n    }\n}\nfn main() {\n    print(Box().read(1))\n}\n"
                    .to_string(),
                "Box.read",
                8,
            ),
            (
                "generic struct",
                "struct Pair<T> {\n    a: T\n    b: T\n}\nfn main() {\n    let p = Pair(a: 1, b: 2)\n    print(p.a)\n}\n"
                    .to_string(),
                "Pair",
                18,
            ),
            (
                "generic enum",
                "enum Choice<T> {\n    First\n    Second(T, T)\n}\nfn main() {\n    let c: Choice<i64> = Choice.First\n    print(c)\n}\n"
                    .to_string(),
                "Choice",
                21,
            ),
            (
                "labeled generic enum",
                "enum Labeled<T> {\n    One(value: T)\n}\nfn main() {\n    let c: Labeled<i64> = Labeled.One(value: 1)\n    print(c)\n}\n"
                    .to_string(),
                "Labeled",
                12,
            ),
            (
                "long labeled generic enum",
                format!(
                    "enum LongLabeled<T> {{\n    One(v{}: T)\n}}\nfn main() {{\n    let c: LongLabeled<i64> = LongLabeled.One(v{}: 1)\n    print(c)\n}}\n",
                    "a".repeat(255),
                    "a".repeat(255),
                ),
                "LongLabeled",
                16,
            ),
            (
                "generic conformance method",
                "interface Showable {\n    fn show_it(self) -> i64\n}\nstruct Box<T> {}\nextend<T> Box<T>: Showable {\n    fn show_it(self) -> i64 {\n        let a = 1\n        a + 2\n    }\n}\nfn main() {\n    print(Box<i64>().show_it())\n}\n"
                    .to_string(),
                "Box<T>.show_it",
                13,
            ),
            (
                "generic interpolation",
                "fn show<T: Display>(x: T) -> string {\n    \"{x} {x}\"\n}\nfn main() {\n    print(show(1))\n}\n"
                    .to_string(),
                "show",
                16,
            ),
            (
                "large string literal",
                format!(
                    "fn big<T>(_x: T) -> i64 {{\n    \"{}\".len()\n}}\nfn main() {{\n    print(big(1) + big(true))\n}}\n",
                    "a".repeat(256)
                ),
                "big",
                18,
            ),
            (
                "generic let-else string pattern",
                format!(
                    "fn pick<T>(x: T, s: string?) -> T {{\n    let Some(\"{}\") = s else {{\n        return x\n    }}\n    x\n}}\nfn main() {{\n    print(pick(1, None))\n}}\n",
                    "a".repeat(256)
                ),
                "pick",
                25,
            ),
            (
                "generic let-else enum pattern",
                "enum Tag {\n    Yes\n    No\n}\nfn pick<T>(x: T, t: Tag) -> T {\n    let Tag.Yes = t else {\n        return x\n    }\n    x\n}\nfn main() {\n    print(pick(1, Tag.Yes))\n}\n"
                    .to_string(),
                "pick",
                12,
            ),
        ];

        for (row, src, expected_owner, exact) in &cases {
            let exact = *exact;
            let mut probe = mono_with_limits(src, Limits::DEFAULT);
            probe.expand();
            assert_eq!(probe.expansion, exact, "{row}: unexpected expansion cost");
            assert_eq!(probe.busiest_expansion().0, *expected_owner, "{row}");

            let at_limit = mono_with_limits(
                src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: ARRAY_TYPE_LIMIT,
                    expansion: exact,
                },
            )
            .run();
            assert!(at_limit.is_ok(), "{row}: exact limit {exact} should pass");

            let mut over = mono_with_limits(
                src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: ARRAY_TYPE_LIMIT,
                    expansion: exact - 1,
                },
            );
            over.expand();
            assert_eq!(over.limit_hit(), Some(InstanceLimit::Expansion), "{row}");

            let Err(found) = mono_with_limits(
                src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: ARRAY_TYPE_LIMIT,
                    expansion: exact - 1,
                },
            )
            .run() else {
                panic!("{row}: limit {} should fail", exact - 1);
            };
            assert_eq!(
                found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "{row}"
            );
        }
    }

    #[test]
    fn mono_should_charge_comparison_chain_temporaries_in_generic_functions() {
        let cmp_i64 = "fn ordered<T: Ord>(a: T, b: T, c: T) -> bool {\n    a < b < c\n}\nfn main() {\n    print(ordered(1, 2, 3))\n}\n";
        let cmp_str = "fn ordered<T: Ord>(a: T, b: T, c: T) -> bool {\n    a < b < c\n}\nfn main() {\n    print(ordered(\"a\", \"b\", \"c\"))\n}\n";
        for (row, src, exact) in [
            ("i64 chain", cmp_i64, 9usize),
            ("string chain", cmp_str, 12),
        ] {
            let mut probe = mono_with_limits(src, Limits::DEFAULT);
            probe.expand();
            assert_eq!(probe.expansion, exact, "{row}");
            assert!(
                mono_with_limits(
                    src,
                    Limits {
                        instances: INSTANCE_LIMIT,
                        arrays: ARRAY_TYPE_LIMIT,
                        expansion: exact,
                    },
                )
                .run()
                .is_ok(),
                "{row}: exact limit {exact} should pass"
            );
            let mut over = mono_with_limits(
                src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: ARRAY_TYPE_LIMIT,
                    expansion: exact - 1,
                },
            );
            over.expand();
            assert_eq!(over.limit_hit(), Some(InstanceLimit::Expansion), "{row}");
        }
    }

    #[test]
    fn mono_should_share_string_literal_bytes_across_generic_instances() {
        let shared_src = format!(
            "fn big<T>(_x: T, s: string) -> i64 {{\n    let a = \"{}\".len()\n    let b = match s {{\n        \"{}\" => 1\n        _ => 0\n    }}\n    dbg(a + b)\n}}\nfn main() {{\n    print(big(1, \"x\") + big(true, \"x\"))\n}}\n",
            "a".repeat(256),
            "b".repeat(256),
        );
        let tir_prog = instantiated(&shared_src);
        let (mut tir_strs, mut tir_pats, mut tir_dbgs) = (Vec::new(), Vec::new(), Vec::new());
        for f in &tir_prog.functions {
            if f.name.starts_with("big<") {
                f.body.visit_nodes(&mut |node| match node {
                    Node::Stmt => {}
                    Node::Expr(e) => match &e.kind {
                        ExprKind::Str(text) => tir_strs.push(std::sync::Arc::clone(text)),
                        ExprKind::Dbg { text, .. } => tir_dbgs.push(std::sync::Arc::clone(text)),
                        _ => {}
                    },
                    Node::Pattern(p) => {
                        if let PatternKind::Str(text) = &p.kind {
                            tir_pats.push(std::sync::Arc::clone(text));
                        }
                    }
                });
            }
        }
        assert_eq!(tir_strs.len(), 2);
        assert!(std::sync::Arc::ptr_eq(&tir_strs[0], &tir_strs[1]));
        assert_eq!(tir_pats.len(), 2);
        assert!(std::sync::Arc::ptr_eq(&tir_pats[0], &tir_pats[1]));
        assert_eq!(tir_dbgs.len(), 2);
        assert!(std::sync::Arc::ptr_eq(&tir_dbgs[0], &tir_dbgs[1]));

        let mir_prog = crate::mir::build(&tir_prog);
        let (mut mir_strs, mut mir_pats, mut mir_dbgs) = (Vec::new(), Vec::new(), Vec::new());
        for f in &mir_prog.functions {
            if !f.name.starts_with("big<") {
                continue;
            }
            for block in &f.blocks {
                for stmt in &block.stmts {
                    if let crate::mir::Statement::Assign { value, .. } = stmt {
                        match value {
                            crate::mir::Rvalue::CopyStr(text) => {
                                mir_strs.push(std::sync::Arc::clone(text));
                            }
                            crate::mir::Rvalue::Dbg { text, .. } => {
                                mir_dbgs.push(std::sync::Arc::clone(text));
                            }
                            _ => {}
                        }
                    }
                }
                if let crate::mir::Terminator::SwitchValue { arms, .. } = &block.term {
                    for (constant, _) in arms {
                        if let crate::mir::Const::Str(text) = constant {
                            mir_pats.push(std::sync::Arc::clone(text));
                        }
                    }
                }
            }
        }
        assert_eq!(mir_strs.len(), 2);
        assert!(std::sync::Arc::ptr_eq(&mir_strs[0], &mir_strs[1]));
        assert_eq!(mir_pats.len(), 2);
        assert!(std::sync::Arc::ptr_eq(&mir_pats[0], &mir_pats[1]));
        assert_eq!(mir_dbgs.len(), 2);
        assert!(std::sync::Arc::ptr_eq(&mir_dbgs[0], &mir_dbgs[1]));
    }

    #[test]
    fn mono_should_exempt_non_generic_code_and_prelude_functions_from_generic_limits() {
        let mut src = String::from("struct Big {\n");
        for i in 0..30 {
            writeln!(src, "    f{i}: i64").expect("writing to a `String` should succeed");
        }
        src.push_str("}\nfn work() -> i64 {\n    let a: [i64] = [1, 2, 3]\n    let b: [[i64]] = [a]\n    let c: [[[i64]]] = [b]\n");
        for i in 0..40 {
            writeln!(src, "    let v{i} = {i} + 1").expect("writing to a `String` should succeed");
        }
        src.push_str("    5.min(3) + c.len() + v39\n}\nfn main() {\n    print(work())\n}\n");
        let tight = Limits {
            instances: INSTANCE_LIMIT,
            arrays: 1,
            expansion: 20,
        };
        let mut mono = mono_with_limits(&src, tight);
        mono.expand();
        assert_eq!(mono.array_types, 0);
        assert_eq!(mono.expansion, 0);
        assert_eq!(mono.limit_hit(), None);
        assert!(mono_with_limits(&src, tight).run().is_ok());
    }

    #[test]
    fn mono_should_report_expansion_limit_for_prelude_item_in_user_source() {
        let src = "struct Holder {\n    x: Result<i64, string>?\n}\nfn main() {\n    print(1)\n}\n";
        let holder_at = src
            .find("Holder")
            .expect("the source should declare `Holder`");
        let tight = Limits {
            instances: INSTANCE_LIMIT,
            arrays: ARRAY_TYPE_LIMIT,
            expansion: 1,
        };
        let mut mono = mono_with_limits(src, tight);
        mono.expand();
        assert_eq!(mono.limit_hit(), Some(InstanceLimit::Expansion));
        assert_eq!(mono.busiest_expansion().0, "Result");
        assert!(mono.busiest_expansion().1.in_prelude());
        let Err(found) = mono_with_limits(src, tight).run() else {
            panic!("Result over expansion limit 1 should fail");
        };
        let reports: Vec<_> = found
            .iter()
            .map(|d| (d.code(), d.span().start(), d.span().in_prelude()))
            .collect();
        assert_eq!(
            reports,
            [(crate::diagnostic::Code::TooManyInstances, holder_at, false)]
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks bounded tables, default-limit failure, layout-only and exact ToAny costs"
    )]
    fn mono_should_bound_generic_any_tables_and_layouts() {
        let make_iface_chain = |ifaces: usize, depth: usize| {
            let mut src = String::from("interface I0 {\n    fn f(self) -> i64\n}\n");
            for i in 1..ifaces {
                writeln!(src, "interface I{i}: I{} {{}}", i - 1)
                    .expect("writing to a `String` should succeed");
            }
            writeln!(
                src,
                "struct Box<T>: I{} {{\n    v: T\n    fn f(self) -> i64 {{ 1 }}\n}}",
                ifaces - 1
            )
            .expect("writing to a `String` should succeed");
            writeln!(
                src,
                "fn g1<T>(x: T) -> i64 {{\n    let a: any I{} = Box(v: x)\n    a.f()\n}}",
                ifaces - 1
            )
            .expect("writing to a `String` should succeed");
            for k in 2..=depth {
                let prev = k - 1;
                writeln!(
                    src,
                    "fn g{k}<T>(x: T) -> i64 {{\n    g{prev}([x]) + g{prev}(Some(x))\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
            writeln!(src, "fn main() {{\n    print(g{depth}(1))\n}}")
                .expect("writing to a `String` should succeed");
            src
        };

        let small = make_iface_chain(20, 2);
        let full = instantiated(&small);
        let full_tables = full.any_tables.len();
        assert!(
            full_tables >= 40,
            "expected >= 40 tables, got {full_tables}"
        );

        let mut bounded = mono_with_limits(
            &small,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 100,
            },
        );
        bounded.expand();
        assert_eq!(bounded.limit_hit(), Some(InstanceLimit::Expansion));
        assert!(
            bounded.out.any_tables.len() < full_tables,
            "bounded run should stop before building all {full_tables} tables (built {})",
            bounded.out.any_tables.len()
        );

        let large = make_iface_chain(100, 12);
        let mut mono = mono_with_limits(&large, Limits::DEFAULT);
        mono.expand();
        assert_eq!(mono.limit_hit(), Some(InstanceLimit::Expansion));
        let Err(found) = mono_with_limits(&large, Limits::DEFAULT).run() else {
            panic!("100-interface chain should fail under default limits");
        };
        assert_eq!(
            found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [crate::diagnostic::Code::TooManyInstances]
        );

        // Layout-only chain with zero `ToAny` conversions pins `Mono::layout`'s expansion charge.
        let mut layout_only = String::from("interface I0<T> {\n    fn f(self) -> T\n}\n");
        for i in 1..20 {
            writeln!(layout_only, "interface I{i}<T>: I{}<T> {{}}", i - 1)
                .expect("writing to a `String` should succeed");
        }
        layout_only.push_str(
            "fn g<T>() -> i64 {\n    let x: (any I19<T>)? = None\n    if x == None { 1 } else { 0 }\n}\nfn main() {\n    print(g<i64>())\n}\n",
        );
        let exact_layout = mono_with_limits(
            &layout_only,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 66,
            },
        )
        .run()
        .unwrap_or_else(|found| panic!("layout-only chain should pass at 66: {found:?}"));
        assert_eq!(exact_layout.any_tables.len(), 0);
        assert_eq!(exact_layout.any_layouts.len(), 1);
        let mut layout_over = mono_with_limits(
            &layout_only,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 65,
            },
        );
        layout_over.expand();
        assert_eq!(layout_over.limit_hit(), Some(InstanceLimit::Expansion));

        // Minimal `ToAny` chain pins both expansion charges in `Mono::table`.
        let minimal = make_iface_chain(1, 1);
        let exact_table = mono_with_limits(
            &minimal,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 40,
            },
        )
        .run()
        .unwrap_or_else(|found| panic!("minimal `ToAny` chain should pass at 40: {found:?}"));
        assert_eq!(exact_table.any_tables.len(), 2);
        let mut table_over = mono_with_limits(
            &minimal,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 39,
            },
        );
        table_over.expand();
        assert_eq!(table_over.limit_hit(), Some(InstanceLimit::Expansion));
    }

    #[test]
    fn mono_should_bound_nested_type_argument_substitutions() {
        let mut aliases = String::from(
            "interface I<A, B> {\n    fn f(self) -> i64\n}\ninterface J<T> {\n    fn g(self) -> i64\n}\n",
        );
        aliases.push_str("type B1<T> = any I<T?, any J<T>>\n");
        for k in 2..=9 {
            let prev = k - 1;
            writeln!(
                aliases,
                "type B{k}<T> = any I<B{prev}<T?>, B{prev}<any J<T>>>"
            )
            .expect("writing to a `String` should succeed");
        }

        // Single-function tight budget proves `subst_shared_budgeted` bounds substitution work.
        let single = format!(
            "{aliases}fn g<T>() -> i64 {{\n    let x: B9<T>? = None\n    if x == None {{ 1 }} else {{ 0 }}\n}}\nfn main() {{\n    print(g<i64>())\n}}\n"
        );
        let mut tight = mono_with_limits(
            &single,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 100,
            },
        );
        crate::types::start_substituting(200);
        tight.expand();
        let substituted = crate::types::substituted();
        crate::types::start_substituting(usize::MAX);
        assert_eq!(tight.limit_hit(), Some(InstanceLimit::Expansion));
        assert!(
            substituted <= 200,
            "substitution ran {substituted} types for budget 200"
        );

        let mut src = aliases;
        src.push_str(
            "fn g1<T>() -> i64 {\n    let x: B9<T>? = None\n    if x == None { 1 } else { 0 }\n}\n",
        );
        for k in 2..=12 {
            let prev = k - 1;
            writeln!(
                src,
                "fn g{k}<T>() -> i64 {{\n    g{prev}<T?>() + g{prev}<any J<T>>()\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("fn main() {\n    print(g12<i64>())\n}\n");

        let mut mono = mono_with_limits(&src, Limits::DEFAULT);
        mono.expand();
        assert_eq!(mono.array_types, 0);
        assert_eq!(mono.limit_hit(), Some(InstanceLimit::Expansion));
        let Err(found) = mono_with_limits(&src, Limits::DEFAULT).run() else {
            panic!("nested `any` alias substitution should fail with E0163");
        };
        assert_eq!(
            found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [crate::diagnostic::Code::TooManyInstances]
        );
    }

    #[test]
    fn mono_should_stop_output_traversal_promptly_after_limit_failure() {
        let make_src = |trailing: usize| {
            let mut src = String::from("struct Pair<A, B> {\n    a: A\n    b: B\n}\n");
            src.push_str("type B1<T> = Pair<[T], T?>\n");
            for k in 2..=8 {
                let prev = k - 1;
                writeln!(src, "type B{k}<T> = Pair<B{prev}<[T]>, B{prev}<T?>>")
                    .expect("writing to a `String` should succeed");
            }
            src.push_str("fn main() {\n    let a0: B8<i64>? = None\n");
            let mut checks = vec!["a0 == None".to_string()];
            for i in 1..=trailing {
                let inner = format!("{}bool{}", "[".repeat(i), "]".repeat(i));
                writeln!(src, "    let a{i}: B8<{inner}>? = None")
                    .expect("writing to a `String` should succeed");
                checks.push(format!("a{i} == None"));
            }
            writeln!(src, "    print({})\n}}", checks.join(" && "))
                .expect("writing to a `String` should succeed");
            src
        };
        // Disable array and expansion limits so only `Instances` stops traversal.
        let limits = Limits {
            instances: 100,
            arrays: usize::MAX,
            expansion: usize::MAX,
        };
        let run = |trailing: usize| {
            let src = make_src(trailing);
            OUTPUT_STEPS.set(0);
            let mut mono = mono_with_limits(&src, limits);
            mono.expand();
            let steps = OUTPUT_STEPS.get();
            assert_eq!(mono.limit_hit(), Some(InstanceLimit::Instances));
            assert_eq!(mono.instances, 101);
            steps
        };
        let steps_short = run(1);
        let steps_long = run(20);
        assert_eq!(
            steps_short, steps_long,
            "trailing locals should not run extra `Mono::output` steps after limit failure"
        );
        assert!(
            steps_short <= 1_000,
            "output ran {steps_short} steps for instance limit 100"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers nested call, walk attribution, split blame and limit precedence together"
    )]
    fn mono_should_attribute_owner_across_nested_generic_calls_and_respect_precedence() {
        // Nested generic call: `outer<T>` reaching `inner<[T]>` credits `[T]` to `outer`.
        let nested_call = "fn inner<U>() -> i64 { 1 }\nfn outer<T>() -> i64 {\n    inner<[T]>()\n}\nfn main() {\n    print(outer<i64>())\n}\n";
        let mut mono = mono_with_limits(nested_call, Limits::DEFAULT);
        mono.expand();
        assert_eq!(mono.array_types, 1);
        assert_eq!(mono.busiest_arrays().0, "outer");
        assert_eq!(mono.busiest_arrays().2, 1);

        // `Mono::walk` via `print(x)` on a wide-array struct chain blames leaf `C1`, not `C11`.
        let mut walk_src = String::from("struct C1<T> {\n");
        for i in 0..20 {
            let ty = format!("{}T{}", "[".repeat(i + 1), "]".repeat(i + 1));
            writeln!(walk_src, "    a{i}: {ty}").expect("writing to a `String` should succeed");
        }
        walk_src.push_str("}\n");
        for k in 2..=11 {
            let prev = k - 1;
            writeln!(
                walk_src,
                "struct C{k}<T> {{ a: C{prev}<[T]>; b: C{prev}<T?> }}"
            )
            .expect("writing to a `String` should succeed");
        }
        walk_src.push_str("fn main() {\n    let x: C11<i64>? = None\n    print(x)\n}\n");
        let mut walk_mono = mono_with_limits(&walk_src, Limits::DEFAULT);
        walk_mono.expand();
        assert_eq!(walk_mono.limit_hit(), Some(InstanceLimit::ArrayTypes));
        assert_eq!(walk_mono.busiest_arrays().0, "C1");

        // Wide item with fewer instances wins `Expansion`; item with more instances wins
        // `Instances`.
        let mut split_src = String::from("struct Wide<T> {\n    x: T?\n");
        for i in 0..25 {
            writeln!(split_src, "    f{i}: i64").expect("writing to a `String` should succeed");
        }
        split_src.push_str(
            "}\nfn small<T>(x: T) -> i64 { 1 }\nfn main() {\n    let w: Wide<i64>? = None\n    print(w == None)\n    print(small(1) + small(true) + small(\"a\") + small(1.0))\n}\n",
        );
        let mut exp_mono = mono_with_limits(
            &split_src,
            Limits {
                instances: INSTANCE_LIMIT,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: 50,
            },
        );
        exp_mono.expand();
        assert_eq!(exp_mono.limit_hit(), Some(InstanceLimit::Expansion));
        assert_eq!(exp_mono.busiest_expansion().0, "Wide");

        let mut inst_mono = mono_with_limits(
            &split_src,
            Limits {
                instances: 3,
                arrays: ARRAY_TYPE_LIMIT,
                expansion: EXPANSION_LIMIT,
            },
        );
        inst_mono.expand();
        assert_eq!(inst_mono.limit_hit(), Some(InstanceLimit::Instances));
        assert_eq!(inst_mono.busiest().0, "small");

        // E0030 takes precedence over E0163 when a stuck associated type also passes a limit.
        let stuck_src = format!(
            "{LOOPING}fn run<S: Source>(_s: S, _a: S.A, _xs: [S]) {{}}\nfn main() {{\n    run(Leaf(), Thing(), [Leaf()])\n}}"
        );
        let (_, broken) = looping(&stuck_src);
        let mut both = Mono::with_limits(
            broken,
            Limits {
                instances: 1,
                arrays: 0,
                expansion: EXPANSION_LIMIT,
            },
        );
        both.expand();
        assert!(
            !both.stuck.borrow().is_empty() && both.over_limit(),
            "both E0030 and an array limit breach should hold together"
        );
        let (_, broken_run) = looping(&stuck_src);
        let Err(found) = Mono::with_limits(
            broken_run,
            Limits {
                instances: 1,
                arrays: 0,
                expansion: EXPANSION_LIMIT,
            },
        )
        .run() else {
            panic!("stuck choice under zero array limit should fail");
        };
        assert!(
            found
                .iter()
                .all(|d| d.code() == crate::diagnostic::Code::UnknownType),
            "E0030 should win over E0163: {found:?}"
        );

        // Strict precedence: `Instances` > `ArrayTypes` > `Expansion`.
        let multi = "fn make<T>(x: T) -> i64 {\n    let a: [T] = [x]\n    a.len()\n}\nfn main() {\n    print(make(1) + make(true))\n}\n";
        let mut all_three = mono_with_limits(
            multi,
            Limits {
                instances: 1,
                arrays: 0,
                expansion: 0,
            },
        );
        all_three.instances = 2;
        all_three.array_types = 1;
        all_three.expansion = 1;
        assert_eq!(all_three.limit_hit(), Some(InstanceLimit::Instances));
        all_three.limit = 10;
        assert_eq!(all_three.limit_hit(), Some(InstanceLimit::ArrayTypes));
        all_three.array_limit = 10;
        assert_eq!(all_three.limit_hit(), Some(InstanceLimit::Expansion));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "builds and checks all eight wide-item default-limit programs in one table"
    )]
    fn mono_should_reject_wide_struct_wide_fn_wide_interp_and_large_string_chains() {
        let mut wide_array = String::from("struct C1<T> {\n");
        for i in 0..20 {
            let ty = format!("{}T{}", "[".repeat(i + 1), "]".repeat(i + 1));
            writeln!(wide_array, "    a{i}: {ty}").expect("writing to a `String` should succeed");
        }
        wide_array.push_str("}\n");
        for k in 2..=11 {
            let prev = k - 1;
            writeln!(
                wide_array,
                "struct C{k}<T> {{ a: C{prev}<[T]>; b: C{prev}<T?> }}"
            )
            .expect("writing to a `String` should succeed");
        }
        wide_array.push_str("fn main() {\n    let x: C11<i64>? = None\n    print(x == None)\n}\n");

        let mut wide_fn = String::from("fn g1<T>(x: i64) -> i64 {\n");
        for i in 0..100 {
            writeln!(wide_fn, "    let v{i} = x + {i}")
                .expect("writing to a `String` should succeed");
        }
        wide_fn.push_str("    v99\n}\n");
        for k in 2..=13 {
            let prev = k - 1;
            writeln!(
                wide_fn,
                "fn g{k}<T>(x: i64) -> i64 {{ g{prev}<[T]>(x) + g{prev}<T?>(x) }}"
            )
            .expect("writing to a `String` should succeed");
        }
        wide_fn.push_str("fn main() {\n    print(g13<i64>(0))\n}\n");

        let mut wide_struct_eq = String::from("struct C1<T> {\n    x: T?\n");
        for i in 0..30 {
            writeln!(wide_struct_eq, "    s{i}: string")
                .expect("writing to a `String` should succeed");
        }
        wide_struct_eq.push_str("}\n");
        for k in 2..=13 {
            let prev = k - 1;
            writeln!(
                wide_struct_eq,
                "struct C{k}<T> {{ a: C{prev}<[T]>; b: C{prev}<T?> }}"
            )
            .expect("writing to a `String` should succeed");
        }
        wide_struct_eq.push_str(
            "fn main() {\n    let x: C13<i64>? = None\n    print(x == None)\n    print(x)\n    dbg(x)\n}\n",
        );

        let mut wide_interp = String::from("fn g1<T>(x: i64) -> i64 {\n    let mut n = 0\n");
        for _ in 0..40 {
            wide_interp.push_str("    n += \"{x} {x}\".len()\n");
        }
        wide_interp.push_str("    n\n}\n");
        for k in 2..=11 {
            let prev = k - 1;
            writeln!(
                wide_interp,
                "fn g{k}<T>(x: i64) -> i64 {{ g{prev}<[T]>(x) + g{prev}<T?>(x) }}"
            )
            .expect("writing to a `String` should succeed");
        }
        wide_interp.push_str("fn main() {\n    print(g11<i64>(0))\n}\n");

        let big_text = "a".repeat(655_360);
        let mut big_lit = format!("fn g1<T>(x: i64) -> i64 {{\n    x + \"{big_text}\".len()\n}}\n");
        for k in 2..=13 {
            let prev = k - 1;
            writeln!(
                big_lit,
                "fn g{k}<T>(x: i64) -> i64 {{ g{prev}<[T]>(x) + g{prev}<T?>(x) }}"
            )
            .expect("writing to a `String` should succeed");
        }
        big_lit.push_str("fn main() {\n    print(g13<i64>(0))\n}\n");

        let mut big_const = format!(
            "const BIG: string = \"{big_text}\"\nfn g1<T>(x: i64) -> i64 {{\n    x + BIG.len()\n}}\n"
        );
        for k in 2..=13 {
            let prev = k - 1;
            writeln!(
                big_const,
                "fn g{k}<T>(x: i64) -> i64 {{ g{prev}<[T]>(x) + g{prev}<T?>(x) }}"
            )
            .expect("writing to a `String` should succeed");
        }
        big_const.push_str("fn main() {\n    print(g13<i64>(0))\n}\n");

        let mut wide_enum = String::from("enum E1<T> {\n");
        for i in 0..200 {
            writeln!(wide_enum, "    V{i}").expect("writing to a `String` should succeed");
        }
        wide_enum.push_str("}\n");
        for k in 2..=13 {
            let prev = k - 1;
            writeln!(
                wide_enum,
                "enum E{k}<T> {{\n    A(E{prev}<[T]>)\n    B(E{prev}<T?>)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        wide_enum.push_str("fn main() {\n    let x: E13<i64>? = None\n    print(x == None)\n}\n");

        let mut wide_method =
            String::from("struct M1<T> {\n    x: T?\n    fn work(self, n: i64) -> i64 {\n");
        for i in 0..100 {
            writeln!(wide_method, "        let v{i} = n + {i}")
                .expect("writing to a `String` should succeed");
        }
        wide_method.push_str("        v99\n    }\n}\n");
        for k in 2..=12 {
            let prev = k - 1;
            writeln!(
                wide_method,
                "struct M{k}<T> {{\n    x: T?\n    fn work(self, n: i64) -> i64 {{\n        let a: M{prev}<[T]> = M{prev}(x: None)\n        let b: M{prev}<T?> = M{prev}(x: None)\n        a.work(n) + b.work(n)\n    }}\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        wide_method
            .push_str("fn main() {\n    let m: M12<i64> = M12(x: None)\n    print(m.work(0))\n}\n");

        let mut red = Vec::new();
        for (row, src, want_kind, want_owner) in [
            (
                "wide array struct",
                wide_array,
                InstanceLimit::ArrayTypes,
                "C1",
            ),
            (
                "100-statement generic fn",
                wide_fn,
                InstanceLimit::Expansion,
                "g1",
            ),
            (
                "30-field generic struct",
                wide_struct_eq,
                InstanceLimit::Expansion,
                "C1",
            ),
            (
                "40-interpolation generic fn",
                wide_interp,
                InstanceLimit::Expansion,
                "g1",
            ),
            (
                "655KB string literal chain",
                big_lit,
                InstanceLimit::Expansion,
                "g1",
            ),
            (
                "655KB const string chain",
                big_const,
                InstanceLimit::Expansion,
                "g1",
            ),
            (
                "200-variant unit enum chain",
                wide_enum,
                InstanceLimit::Expansion,
                "E1",
            ),
            (
                "100-statement generic method",
                wide_method,
                InstanceLimit::Expansion,
                "M1.work",
            ),
        ] {
            let mut mono = mono_with_limits(&src, Limits::DEFAULT);
            mono.expand();
            let hit = mono.limit_hit();
            if hit != Some(want_kind) {
                red.push(format!(
                    "row `{row}`: limit_hit={hit:?}, wanted {want_kind:?}"
                ));
                continue;
            }
            let owner = match want_kind {
                InstanceLimit::Instances => mono.busiest().0,
                InstanceLimit::ArrayTypes => mono.busiest_arrays().0,
                InstanceLimit::Expansion => mono.busiest_expansion().0,
            };
            if owner != want_owner {
                red.push(format!("row `{row}`: owner={owner}, wanted {want_owner}"));
                continue;
            }
            let Err(found) = mono_with_limits(&src, Limits::DEFAULT).run() else {
                red.push(format!("row `{row}`: run returned Ok"));
                continue;
            };
            if found.iter().map(Diagnostic::code).collect::<Vec<_>>()
                != [crate::diagnostic::Code::TooManyInstances]
            {
                red.push(format!("row `{row}`: diagnostics={found:?}"));
            }
        }
        assert!(
            red.is_empty(),
            "{} red rows:\n{}",
            red.len(),
            red.join("\n")
        );
    }

    #[test]
    fn mono_should_not_count_non_generic_prelude_calls_against_instance_limit() {
        let mut src = String::from("fn g1<T>(x: i64) -> i64 {\n    x + 1\n}\n");
        for k in 2..=6 {
            let prev = k - 1;
            writeln!(
                src,
                "fn g{k}<T>(x: i64) -> i64 {{\n    g{prev}<[T]>(x) + g{prev}<T?>(x)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("fn main() {\n    print(g6<i64>(0) + 5.min(3))\n}\n");

        assert!(
            mono_with_limit(&src, 63).run().is_ok(),
            "63 generic instances plus non-generic `5.min(3)` should pass limit 63"
        );
        let mut over = mono_with_limit(&src, 62);
        over.expand();
        assert_eq!(over.limit_hit(), Some(InstanceLimit::Instances));
        let Err(found) = mono_with_limit(&src, 62).run() else {
            panic!("63 generic instances should fail at limit 62");
        };
        assert_eq!(
            found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [crate::diagnostic::Code::TooManyInstances]
        );
    }

    #[test]
    fn mono_should_bound_wide_type_argument_lists_under_expansion_limit() {
        let width = 64;
        let params = (0..width)
            .map(|i| format!("A{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let t_args = vec!["T"; width].join(", ");
        let mut src = format!("interface Wide<{params}> {{\n    fn tag(self) -> i64\n}}\n");
        writeln!(
            src,
            "fn g1<T>() -> i64 {{\n    let x: (any Wide<{t_args}>)? = None\n    if x == None {{ 1 }} else {{ 0 }}\n}}"
        )
        .expect("writing to a `String` should succeed");
        for k in 2..=6 {
            let prev = k - 1;
            writeln!(
                src,
                "fn g{k}<T>() -> i64 {{\n    g{prev}<[T]>() + g{prev}<T?>()\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("fn main() {\n    print(g6<i64>())\n}\n");

        let limits = Limits {
            instances: INSTANCE_LIMIT,
            arrays: ARRAY_TYPE_LIMIT,
            expansion: 1_000,
        };
        let mut mono = mono_with_limits(&src, limits);
        mono.expand();
        assert_eq!(
            mono.limit_hit(),
            Some(InstanceLimit::Expansion),
            "63 instantiations of a 64-arg interface should exceed expansion 1,000 (got {})",
            mono.expansion
        );
        let Err(found) = mono_with_limits(&src, limits).run() else {
            panic!("wide type argument chain should fail under expansion 1,000");
        };
        assert_eq!(
            found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [crate::diagnostic::Code::TooManyInstances]
        );
    }

    #[test]
    fn mono_should_reject_large_string_pattern_or_pattern_dbg_text_and_long_local_chains() {
        let big = "a".repeat(131_072);

        let mut str_pat = format!(
            "fn g1<T>(s: string) -> i64 {{\n    match s {{\n        \"{big}\" => 1\n        _ => 0\n    }}\n}}\n"
        );
        for k in 2..=9 {
            let prev = k - 1;
            writeln!(
                str_pat,
                "fn g{k}<T>(s: string) -> i64 {{\n    g{prev}<[T]>(s) + g{prev}<T?>(s)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        str_pat.push_str("fn main() {\n    print(g9<i64>(\"x\"))\n}\n");

        let branches = (0..300)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(" | ");
        let mut or_pat = format!(
            "fn g1<T>(x: i64) -> i64 {{\n    match x {{\n        {branches} => 1\n        _ => 0\n    }}\n}}\n"
        );
        for k in 2..=12 {
            let prev = k - 1;
            writeln!(
                or_pat,
                "fn g{k}<T>(x: i64) -> i64 {{\n    g{prev}<[T]>(x) + g{prev}<T?>(x)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        or_pat.push_str("fn main() {\n    print(g12<i64>(0))\n}\n");

        let mut dbg_text = format!("fn g1<T>(x: i64) -> i64 {{\n    dbg(x +\n// {big}\n0)\n}}\n");
        for k in 2..=9 {
            let prev = k - 1;
            writeln!(
                dbg_text,
                "fn g{k}<T>(x: i64) -> i64 {{\n    g{prev}<[T]>(x) + g{prev}<T?>(x)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        dbg_text.push_str("fn main() {\n    print(g9<i64>(0))\n}\n");

        let mut long_local =
            format!("fn g1<T>(x: i64) -> i64 {{\n    let v{big} = x\n    v{big}\n}}\n");
        for k in 2..=9 {
            let prev = k - 1;
            writeln!(
                long_local,
                "fn g{k}<T>(x: i64) -> i64 {{\n    g{prev}<[T]>(x) + g{prev}<T?>(x)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        long_local.push_str("fn main() {\n    print(g9<i64>(0))\n}\n");

        let long_name = format!("N{big}");
        let mut long_decl = format!("struct {long_name}<T> {{\n    a: [T]\n    b: T?\n}}\n");
        writeln!(
            long_decl,
            "struct C2<T> {{\n    a: {long_name}<[T]>\n    b: {long_name}<T?>\n}}"
        )
        .expect("writing to a `String` should succeed");
        for k in 3..=9 {
            let prev = k - 1;
            writeln!(
                long_decl,
                "struct C{k}<T> {{\n    a: C{prev}<[T]>\n    b: C{prev}<T?>\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        long_decl.push_str("fn main() {\n    let x: C9<i64>? = None\n    print(x == None)\n}\n");

        let mut red = Vec::new();
        for (row, src) in [
            ("131KB string pattern chain", str_pat),
            ("300-branch Or pattern chain", or_pat),
            ("131KB dbg comment text chain", dbg_text),
            ("131KB local identifier chain", long_local),
            ("131KB struct declaration name chain", long_decl),
        ] {
            let mut mono = mono_with_limits(&src, Limits::DEFAULT);
            mono.expand();
            if mono.limit_hit() != Some(InstanceLimit::Expansion) {
                red.push(format!(
                    "row `{row}`: limit_hit={:?}, expansion={}",
                    mono.limit_hit(),
                    mono.expansion
                ));
                continue;
            }
            let Err(found) = mono_with_limits(&src, Limits::DEFAULT).run() else {
                red.push(format!("row `{row}`: run returned Ok"));
                continue;
            };
            if found.iter().map(Diagnostic::code).collect::<Vec<_>>()
                != [crate::diagnostic::Code::TooManyInstances]
            {
                red.push(format!("row `{row}`: diagnostics={found:?}"));
            }
        }
        assert!(
            red.is_empty(),
            "{} red rows:\n{}",
            red.len(),
            red.join("\n")
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "builds and checks all seven long instance-name chains in one table"
    )]
    fn mono_should_reject_long_conformance_and_type_arg_instance_names() {
        let big = "a".repeat(131_072);
        let fn_links = |src: &mut String| {
            for k in 2..=9 {
                let prev = k - 1;
                writeln!(
                    src,
                    "fn g{k}<T>(x: i64) -> i64 {{\n    g{prev}<[T]>(x) + g{prev}<T?>(x)\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
        };

        let mut conf_iface = format!(
            "interface I{big} {{\n    fn f(self) -> i64\n}}\nstruct Box<T> {{\n    v: T?\n}}\nextend<T> Box<T>: I{big} {{\n    fn f(self) -> i64 {{ 1 }}\n}}\nfn g1<T>(x: i64) -> i64 {{\n    let b: Box<T> = Box(v: None)\n    b.f() + x\n}}\n"
        );
        fn_links(&mut conf_iface);
        conf_iface.push_str("fn main() {\n    print(g9<i64>(0))\n}\n");

        let mut fn_struct_arg =
            format!("struct N{big} {{}}\nfn g1<T>(x: i64) -> i64 {{ x + 1 }}\n");
        fn_links(&mut fn_struct_arg);
        writeln!(fn_struct_arg, "fn main() {{\n    print(g9<N{big}>(0))\n}}")
            .expect("writing to a `String` should succeed");

        let mut struct_struct_arg = format!("struct N{big} {{}}\nstruct C1<T> {{\n    a: T?\n}}\n");
        for k in 2..=9 {
            let prev = k - 1;
            writeln!(
                struct_struct_arg,
                "struct C{k}<T> {{\n    a: C{prev}<[T]>\n    b: C{prev}<T?>\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        writeln!(
            struct_struct_arg,
            "fn main() {{\n    let x: C9<N{big}>? = None\n    print(x == None)\n}}"
        )
        .expect("writing to a `String` should succeed");

        let mut fn_any_arg = format!(
            "interface I{big} {{\n    fn f(self) -> i64\n}}\nfn g1<T>(x: i64) -> i64 {{ x + 1 }}\n"
        );
        fn_links(&mut fn_any_arg);
        writeln!(fn_any_arg, "fn main() {{\n    print(g9<any I{big}>(0))\n}}")
            .expect("writing to a `String` should succeed");

        let mut enum_enum_arg =
            format!("enum En{big} {{\n    A\n}}\nenum E1<T> {{\n    V(T?)\n}}\n");
        for k in 2..=9 {
            let prev = k - 1;
            writeln!(
                enum_enum_arg,
                "enum E{k}<T> {{\n    A(E{prev}<[T]>)\n    B(E{prev}<T?>)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        writeln!(
            enum_enum_arg,
            "fn main() {{\n    let x: E9<En{big}>? = None\n    print(x == None)\n}}"
        )
        .expect("writing to a `String` should succeed");

        let mut conf_type_arg = format!(
            "struct N{big} {{}}\ninterface I<U> {{\n    fn f(self) -> i64\n}}\nstruct Box<T> {{\n    v: T?\n}}\nextend<T> Box<T>: I<N{big}> {{\n    fn f(self) -> i64 {{ 1 }}\n}}\nfn g1<T>(x: i64) -> i64 {{\n    let b: Box<T> = Box(v: None)\n    b.f() + x\n}}\n"
        );
        fn_links(&mut conf_type_arg);
        conf_type_arg.push_str("fn main() {\n    print(g9<i64>(0))\n}\n");

        let mut red = Vec::new();
        for (row, src) in [
            ("131KB conformance interface chain", conf_iface),
            ("131KB struct type arg to generic fn chain", fn_struct_arg),
            (
                "131KB struct type arg to generic struct chain",
                struct_struct_arg,
            ),
            (
                "131KB any interface type arg to generic fn chain",
                fn_any_arg,
            ),
            ("131KB enum type arg to generic enum chain", enum_enum_arg),
            ("131KB conformance type arg chain", conf_type_arg),
        ] {
            let mut mono = mono_with_limits(&src, Limits::DEFAULT);
            mono.expand();
            if mono.limit_hit() != Some(InstanceLimit::Expansion) {
                red.push(format!(
                    "row `{row}`: limit_hit={:?}, expansion={}",
                    mono.limit_hit(),
                    mono.expansion
                ));
                continue;
            }
            let Err(found) = mono_with_limits(&src, Limits::DEFAULT).run() else {
                red.push(format!("row `{row}`: run returned Ok"));
                continue;
            };
            if found.iter().map(Diagnostic::code).collect::<Vec<_>>()
                != [crate::diagnostic::Code::TooManyInstances]
            {
                red.push(format!("row `{row}`: diagnostics={found:?}"));
            }
        }
        assert!(
            red.is_empty(),
            "{} red rows:\n{}",
            red.len(),
            red.join("\n")
        );
    }

    #[test]
    fn mono_should_reject_deeply_nested_generic_optional_chain() {
        let mut red = Vec::new();
        for (levels, depth) in [(12, 180), (10, 240), (11, 180), (11, 150)] {
            let opt = "?".repeat(depth);
            let mut src = format!("struct C1<T> {{\n    a: T{opt}\n}}\n");
            for k in 2..=levels {
                let prev = k - 1;
                writeln!(
                    src,
                    "struct C{k}<T> {{\n    a: C{prev}<[T]>\n    b: C{prev}<T?>\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
            writeln!(
                src,
                "fn main() {{\n    let x: C{levels}<i64>? = None\n    print(x == None)\n}}"
            )
            .expect("writing to a `String` should succeed");

            let mut mono = mono_with_limits(&src, Limits::DEFAULT);
            mono.expand();
            if mono.limit_hit() != Some(InstanceLimit::Expansion) {
                red.push(format!(
                    "row `L={levels}, depth={depth}`: limit_hit={:?}, expansion={}",
                    mono.limit_hit(),
                    mono.expansion
                ));
                continue;
            }
            let Err(found) = mono_with_limits(&src, Limits::DEFAULT).run() else {
                red.push(format!("row `L={levels}, depth={depth}`: run returned Ok"));
                continue;
            };
            if found.iter().map(Diagnostic::code).collect::<Vec<_>>()
                != [crate::diagnostic::Code::TooManyInstances]
            {
                red.push(format!(
                    "row `L={levels}, depth={depth}`: diagnostics={found:?}"
                ));
            }
        }
        assert!(
            red.is_empty(),
            "{} red rows:\n{}",
            red.len(),
            red.join("\n")
        );
    }

    #[test]
    fn mono_should_attribute_walk_arrays_only_to_generic_nominal_types() {
        let zero_arrays = Limits {
            instances: INSTANCE_LIMIT,
            arrays: 0,
            expansion: EXPANSION_LIMIT,
        };
        // Non-generic nominal types walked by `dbg` must stay exempt from generic array limits.
        for (row, src) in [
            (
                "non-generic enum",
                "enum PlainEnum {\n    A([i64])\n}\nfn main() {\n    let x = PlainEnum.A([1])\n    dbg(x)\n}\n",
            ),
            (
                "non-generic struct",
                "struct PlainStruct {\n    a: [i64]\n}\nfn main() {\n    let x = PlainStruct(a: [1])\n    dbg(x)\n}\n",
            ),
        ] {
            let mut mono = mono_with_limits(src, zero_arrays);
            mono.expand();
            assert_eq!(mono.array_types, 0, "{row}");
            assert_eq!(mono.limit_hit(), None, "{row}");
            assert!(mono_with_limits(src, zero_arrays).run().is_ok(), "{row}");
        }

        // Each inner generic sits inside an outer generic of a different nominal kind.
        // Removing any arm's `args != TypeArgs::NONE` guard shifts blame to the outer item.
        for (row, src, expected_owner) in [
            (
                "generic struct inside generic enum",
                "struct GenStruct<T> {\n    a: [T]\n}\nenum OuterForStruct<T> {\n    Wrap(GenStruct<T>)\n}\nfn main() {\n    let x: OuterForStruct<i64>? = None\n    dbg(x)\n}\n",
                "GenStruct",
            ),
            (
                "generic enum inside generic struct",
                "enum GenEnum<T> {\n    Wrap([T])\n}\nstruct OuterForEnum<T> {\n    inner: GenEnum<T>\n}\nfn main() {\n    let x: OuterForEnum<i64>? = None\n    dbg(x)\n}\n",
                "GenEnum",
            ),
        ] {
            let mut mono = mono_with_limits(src, zero_arrays);
            mono.expand();
            assert_eq!(mono.limit_hit(), Some(InstanceLimit::ArrayTypes), "{row}");
            assert_eq!(mono.busiest_arrays().0, expected_owner, "{row}");
            let Err(found) = mono_with_limits(src, zero_arrays).run() else {
                panic!("{row}: should fail under array limit 0");
            };
            assert_eq!(
                found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "{row}"
            );
        }
    }

    #[test]
    fn mono_should_count_walked_generic_arrays_regardless_of_non_generic_print_order() {
        let decls =
            "struct Plain {\n    a: [i64]\n}\nstruct Outer<T> {\n    a: Plain\n    b: T\n}\n";
        let zero_arrays = Limits {
            instances: INSTANCE_LIMIT,
            arrays: 0,
            expansion: EXPANSION_LIMIT,
        };
        for (row, body) in [
            ("print generic first", "    print(x)\n    print(y)\n"),
            ("print non-generic first", "    print(y)\n    print(x)\n"),
            ("eq generic first", "    print(x == x)\n    print(y == y)\n"),
            (
                "eq non-generic first",
                "    print(y == y)\n    print(x == x)\n",
            ),
            ("dbg generic first", "    dbg(x)\n    dbg(y)\n"),
            ("dbg non-generic first", "    dbg(y)\n    dbg(x)\n"),
        ] {
            let src = format!(
                "{decls}fn main() {{\n    let y = Plain(a: [1])\n    let x = Outer(a: y, b: 1)\n{body}}}\n"
            );
            let mut mono = mono_with_limits(&src, zero_arrays);
            mono.expand();
            assert_eq!(mono.limit_hit(), Some(InstanceLimit::ArrayTypes), "{row}");
            assert_eq!(mono.busiest_arrays().0, "Outer", "{row}");
            let Err(found) = mono_with_limits(&src, zero_arrays).run() else {
                panic!("{row}: should fail under array limit 0");
            };
            assert_eq!(
                found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "{row}"
            );
        }

        // A written Display conformance on `Plain` must record once in both print orders.
        let written_decls = "struct Plain {\n    a: [i64]\n}\nextend Plain: Display {\n    fn to_string(self) -> string {\n        \"plain\"\n    }\n}\nstruct Outer<T> {\n    a: Plain\n    b: T\n}\n";
        let generic_first = format!(
            "{written_decls}fn main() {{\n    let y = Plain(a: [1])\n    let x = Outer(a: y, b: 1)\n    print(x)\n    print(y)\n}}\n"
        );
        let plain_first = format!(
            "{written_decls}fn main() {{\n    let y = Plain(a: [1])\n    let x = Outer(a: y, b: 1)\n    print(y)\n    print(x)\n}}\n"
        );
        let mut mono_a = mono_with_limits(&generic_first, Limits::DEFAULT);
        mono_a.expand();
        let mut mono_b = mono_with_limits(&plain_first, Limits::DEFAULT);
        mono_b.expand();
        assert_eq!(mono_a.instances, mono_b.instances);
        assert_eq!(mono_a.array_types, mono_b.array_types);
        assert_eq!(mono_a.expansion, mono_b.expansion);
        for (row, src) in [
            ("written display generic first", &generic_first),
            ("written display non-generic first", &plain_first),
        ] {
            let program = mono_with_limits(src, Limits::DEFAULT)
                .run()
                .unwrap_or_else(|found| panic!("{row}: should pass: {found:?}"));
            let display_count = program
                .conformances
                .iter()
                .filter(|(interface, _)| *interface == program.lang.display)
                .count();
            assert_eq!(
                display_count, 1,
                "{row}: Display conformance should not duplicate"
            );
        }
    }

    #[test]
    fn mono_should_charge_eight_units_for_each_concrete_and_substituted_generic_optional() {
        for (row, src, exact) in [
            (
                "concrete i64",
                "fn f<T>() -> i64 {\n    1\n}\nfn main() {\n    print(f<i64>())\n}\n",
                2usize,
            ),
            (
                "concrete i64?",
                "fn f<T>() -> i64 {\n    1\n}\nfn main() {\n    print(f<i64?>())\n}\n",
                10,
            ),
            (
                "concrete i64??",
                "fn f<T>() -> i64 {\n    1\n}\nfn main() {\n    print(f<i64??>())\n}\n",
                18,
            ),
            (
                "substituted T",
                "fn g<T>(_x: T) -> i64 {\n    1\n}\nfn main() {\n    print(g(1))\n}\n",
                4,
            ),
            (
                "substituted T?",
                "fn g<T>(_x: T?) -> i64 {\n    1\n}\nfn main() {\n    print(g<i64>(None))\n}\n",
                13,
            ),
        ] {
            let mut probe = mono_with_limits(src, Limits::DEFAULT);
            probe.expand();
            assert_eq!(probe.expansion, exact, "{row}: unexpected expansion cost");
            assert!(
                mono_with_limits(
                    src,
                    Limits {
                        instances: INSTANCE_LIMIT,
                        arrays: ARRAY_TYPE_LIMIT,
                        expansion: exact,
                    },
                )
                .run()
                .is_ok(),
                "{row}: exact limit {exact} should pass"
            );
            let mut over = mono_with_limits(
                src,
                Limits {
                    instances: INSTANCE_LIMIT,
                    arrays: ARRAY_TYPE_LIMIT,
                    expansion: exact - 1,
                },
            );
            over.expand();
            assert_eq!(over.limit_hit(), Some(InstanceLimit::Expansion), "{row}");
        }
    }

    #[test]
    fn mono_should_bound_walk_field_visits_for_wide_generic_structs() {
        let mut src = String::from("struct C1<T> {\n");
        for i in 0..64 {
            writeln!(src, "    f{i}: T").expect("writing to a `String` should succeed");
        }
        src.push_str("}\n");
        for k in 2..=6 {
            let prev = k - 1;
            writeln!(
                src,
                "struct C{k}<T> {{\n    a: C{prev}<[T]>\n    b: C{prev}<T?>\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src.push_str("fn main() {\n    let x: C6<i64>? = None\n    print(x)\n}\n");

        let limits = Limits {
            instances: INSTANCE_LIMIT,
            arrays: ARRAY_TYPE_LIMIT,
            expansion: 1_500,
        };
        WALK_PART_VISITS.set(0);
        let mut mono = mono_with_limits(&src, limits);
        mono.expand();
        let visits = WALK_PART_VISITS.get();
        assert_eq!(mono.limit_hit(), Some(InstanceLimit::Expansion));
        assert!(
            visits <= 200,
            "walk pushed {visits} field/payload parts for expansion limit 1,500"
        );
        let Err(found) = mono_with_limits(&src, limits).run() else {
            panic!("wide struct chain should fail under expansion limit 1,500");
        };
        assert_eq!(
            found.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [crate::diagnostic::Code::TooManyInstances]
        );
    }

    #[test]
    fn program_mode_should_leave_out_test_functions() {
        let prelude = crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE);
        let rows = [
            (
                "fast path bypass",
                "@test\nfn t() { assert(false) }\nfn helper() -> string { \"ok\" }\nfn main() { print(helper()) }\n",
            ),
            (
                "prelude call only in test",
                "@test\nfn t() { assert((-1).abs() == 1) }\nfn helper() -> string { \"ok\" }\nfn main() { print(helper()) }\n",
            ),
        ];
        for (row, src) in rows {
            let (program, ds) = crate::check::check_with_mode(
                &parse_ok(src),
                &prelude,
                src,
                &[],
                CompileMode::Program,
                false,
            );
            assert!(ds.is_empty(), "row `{row}`: {ds:?}");
            let program = program.expect("program should check");
            let lowered = instantiate_with_mode(program, CompileMode::Program)
                .unwrap_or_else(|e| panic!("row `{row}`: {e:?}"));
            assert_eq!(function_names(&lowered), ["helper", "main"], "row `{row}`");
        }
    }

    #[test]
    fn test_and_verify_modes_should_root_at_test_functions() {
        let prelude = crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE);
        let src = "fn id<T>(x: T) -> T { x }\n\
fn test_helper() -> i64 { id(1) + (-2).abs() }\n\
fn main_helper() -> string { id(\"only main\") }\n\
@test\nfn t() { assert(test_helper() == 3) }\n\
fn main() { print(main_helper()) }\n";
        for mode in [CompileMode::Test, CompileMode::Verify] {
            let (program, ds) =
                crate::check::check_with_mode(&parse_ok(src), &prelude, src, &[], mode, false);
            assert!(ds.is_empty(), "mode `{mode:?}`: {ds:?}");
            let program = program.expect("program should check");
            let lowered = instantiate_with_mode(program, mode)
                .unwrap_or_else(|e| panic!("mode `{mode:?}`: {e:?}"));
            let names = function_names(&lowered);
            for expected in ["t", "test_helper", "id<i64>", "i64.abs"] {
                assert!(
                    names.contains(&expected),
                    "mode `{mode:?}` missing `{expected}` in {names:?}"
                );
            }
            for omitted in ["main", "main_helper", "id<string>"] {
                assert!(
                    !names.contains(&omitted),
                    "mode `{mode:?}` should omit `{omitted}` in {names:?}"
                );
            }
        }
    }

    #[test]
    fn concrete_should_check_function_params_and_return() {
        // GIVEN function types with concrete and non-concrete parameter or return types
        let p = Type::intern(TypeKind::Param(crate::symbol::Symbol::intern("T"), 0));
        let good = Type::function(&[Type::I64], Type::BOOL, &[crate::ast::ParamMode::Plain]);
        let bad_param = Type::function(&[p], Type::BOOL, &[crate::ast::ParamMode::Plain]);
        let bad_ret = Type::function(&[Type::I64], p, &[crate::ast::ParamMode::Plain]);
        // THEN `concrete` returns true only when every parameter and return type is concrete
        assert!(concrete(good));
        assert!(!concrete(bad_param));
        assert!(!concrete(bad_ret));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one generic fixture program exercises every monomorphization budget"
    )]
    fn mono_should_stop_cleanly_at_every_budget_across_generic_constructs() {
        let src = "\
interface Base<X> {
    fn tag(self) -> X
}
interface Sub<X>: Base<X> {
    fn extra(self) -> i64
}
struct Boxed<T> {
    v: T
}
enum Choice<T> {
    One(T)
    Two
}
extend<T> Boxed<T>: Base<T> {
    fn tag(self) -> T { self.v }
}
extend<T> Boxed<T>: Sub<T> {
    fn extra(self) -> i64 { 1 }
}
extend<T: Display> Boxed<T>: Display {
    fn to_string(self) -> string { \"{self.v}\" }
}
fn id<T>(x: T) -> T { x }
fn call_fn<T>(f: (T) -> T, x: T) -> T { f(x) }
fn exercise<T: Eq & Ord & Display>(a: T, b: T) -> i64 {
    let bx = Boxed(v: a)
    let c: Choice<T> = Choice.One(a)
    let s: any Sub<T> = bx
    let eq = a == b
    let lt = a < b
    assert(eq || !eq)
    assert(a == a)
    print(bx)
    let _ = dbg(c)
    let arr = [a; 2]
    let f: (T) -> T = id
    let _ = call_fn(f, arr[0])
    if lt { s.extra() } else { 0 }
}
struct Holder {
    items: [Boxed<i64>]
}
enum Wrap {
    Item(Boxed<i64>)
}
fn main() {
    let h = Holder(items: [Boxed(v: 1)])
    let w = Wrap.Item(h.items[0])
    let _ = match w {
        Wrap.Item(x) => x.v
    }
    print(exercise(1, 2))
}
";
        let mut full = mono_with_limits(src, Limits::DEFAULT);
        full.expand();
        assert!(full.limit_hit().is_none(), "default limits should fit");
        let needed_instances = full.instances;
        let needed_arrays = full.array_types;
        let needed_expansion = full.expansion;
        assert!(needed_instances > 0 && needed_arrays > 0 && needed_expansion > 0);

        for cap in 0..needed_instances {
            let limits = Limits {
                instances: cap,
                arrays: usize::MAX,
                expansion: usize::MAX,
            };
            let err = mono_with_limits(src, limits)
                .run()
                .expect_err("instance budget below needed should fail");
            assert_eq!(
                err.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "instances={cap}"
            );
        }
        for cap in 0..needed_arrays {
            let limits = Limits {
                instances: usize::MAX,
                arrays: cap,
                expansion: usize::MAX,
            };
            let err = mono_with_limits(src, limits)
                .run()
                .expect_err("array budget below needed should fail");
            assert_eq!(
                err.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "arrays={cap}"
            );
        }
        // Step across every expansion charge site while keeping the unit test well under budget.
        let step = (needed_expansion / 40).max(1);
        let mut cap = 0;
        while cap < needed_expansion {
            let limits = Limits {
                instances: usize::MAX,
                arrays: usize::MAX,
                expansion: cap,
            };
            let err = mono_with_limits(src, limits)
                .run()
                .expect_err("expansion budget below needed should fail");
            assert_eq!(
                err.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                [crate::diagnostic::Code::TooManyInstances],
                "expansion={cap}"
            );
            cap += step;
        }
        let exact = Limits {
            instances: needed_instances,
            arrays: needed_arrays,
            expansion: needed_expansion,
        };
        assert!(
            mono_with_limits(src, exact).run().is_ok(),
            "exact budgets should succeed"
        );
    }

    #[test]
    fn plain_receiver_should_keep_remaining_apart_pairs_between_mut_arguments() {
        let src = "\
interface Swapper {
    fn swap_two(self, mut a: i64, mut b: i64)
}
struct S {
    v: i64
}
extend S: Swapper {
    fn swap_two(self, mut a: i64, mut b: i64) {
        let t = a
        a = b
        b = t + self.v
    }
}
fn run<T: Swapper>(s: T, mut arr: [i64], i: i64, j: i64) {
    s.swap_two(mut arr[i], mut arr[j])
}
fn main() {
    let mut a = [1, 2]
    run(S(v: 10), mut a, 0, 1)
    print(a[0])
}
";
        let program = mono_with_limits(src, Limits::DEFAULT)
            .run()
            .expect("generic plain-receiver call with two mut arguments should monomorphize");
        assert!(function_names(&program).contains(&"run<S>"));
    }

    #[test]
    fn mono_should_resolve_conformance_bindings_iterable_rule3_and_element_fallback() {
        let src = "\
interface Tag<U> { type Out }
struct A {}
extend A: Tag<i64> { type Out = i64 }
struct B {}
extend B: Tag<i64> { type Out = string }

struct Box<T> { x: T }
extend<T: Tag<i64, Out = i64>> Box<T>: Display {
    fn to_string(self) -> string { \"matched\" }
}

struct Iter {}
extend Iter: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
enum EIter { One }
extend EIter: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
struct IterBox<T> { x: T }
extend<T: Iterable> IterBox<T>: Display {
    fn to_string(self) -> string { \"iter\" }
}

struct NoEq { f: (i64) -> i64 }
fn id_i(x: i64) -> i64 { x }
struct EqBox<T> { x: T }
extend<T: Eq> EqBox<T>: Display {
    fn to_string(self) -> string { \"eq\" }
}

struct Mover: NoCopy { v: i64 }
enum MoveWrap<T: NoCopy> { V(T) }
extend<T: NoCopy> MoveWrap<T>: Display {
    fn to_string(self) -> string { \"moved\" }
}

fn first<U: Iterable>(u: U) -> U.Item { loop {} }
fn main() {
    print(\"{Box(x: A())}\")
    print(\"{Box(x: B())}\")
    print(\"{IterBox(x: [1])}\")
    print(\"{IterBox(x: Iter())}\")
    print(\"{IterBox(x: A())}\")
    print(\"{EqBox(x: [NoEq(f: id_i)])}\")
    print(\"{MoveWrap.V(Mover(v: 1))}\")
    if false { let _: i64 = first(EIter.One) }
}
";
        let program = mono_with_limits(src, Limits::DEFAULT)
            .run()
            .expect("conformance Display fallback and Rule 3 Iterable should monomorphize");
        assert!(function_names(&program).contains(&"main"));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "sweeps six compact programs step-by-step across mono budget sites"
    )]
    fn mono_should_stop_cleanly_at_every_expansion_step_across_edge_constructs() {
        let programs: &[(&str, &str)] = &[
            (
                "non-generic enums and non-generic method",
                "\
struct Boxed<T> { v: T }
interface Base<A> { fn tag(self) -> A }
enum Wrap { Item(Boxed<i64>, Boxed<string>) }
enum Wrap2 { A }
struct Holder {}
extend Holder: Base<Boxed<i64>> {
    fn tag(self) -> Boxed<i64> { Boxed(v: 1) }
}
fn main() {
    let _ = Wrap.Item(Boxed(v: 1), Boxed(v: \"a\"))
    let _ = Wrap2.A
    let _ = Holder().tag()
}
",
            ),
            (
                "zero-arg and two-arg function types inside generic",
                "\
struct Boxed<T> { v: T }
fn zero() -> i64 { 1 }
fn pair_fn(a: Boxed<i64>, b: Boxed<i64>) -> Boxed<i64> { Boxed(v: a.v + b.v) }
fn use_fns<T>(z: () -> T, f: (Boxed<T>, Boxed<T>) -> Boxed<T>) -> Boxed<T> {
    f(Boxed(v: z()), Boxed(v: z()))
}
fn main() {
    let _ = use_fns(zero, pair_fn)
}
",
            ),
            (
                "any hierarchy with two type args, multiple methods, and Display",
                "\
struct Boxed<T> { v: T }
extend<T: Display> Boxed<T>: Display {
    fn to_string(self) -> string { \"{self.v}\" }
}
interface Base2<A, B> {
    fn m1(self) -> A
    fn m2(self) -> B
}
interface Sub2<A, B>: Base2<A, B>, Display {
    fn m3(self) -> i64
}
struct Pair<A, B> { a: A; b: B }
extend<A, B> Pair<A, B>: Base2<Boxed<A>, Boxed<B>> {
    fn m1(self) -> Boxed<A> { Boxed(v: self.a) }
    fn m2(self) -> Boxed<B> { Boxed(v: self.b) }
}
extend<A, B> Pair<A, B>: Display {
    fn to_string(self) -> string { \"pair\" }
}
extend<A, B> Pair<A, B>: Sub2<Boxed<A>, Boxed<B>> {
    fn m3(self) -> i64 { 1 }
}
fn dyn_work<T: Display>(x: T) -> i64 {
    let s: any Sub2<Boxed<T>, Boxed<T>> = Pair(a: x, b: x)
    let _ = s.m1()
    let d: any Display = Boxed(v: x)
    print(d)
    s.m3()
}
fn main() {
    print(dyn_work(1))
}
",
            ),
            (
                "generic enum and multi-param conformance method",
                "\
struct Boxed<T> { v: T }
enum Two<A, B> { First(A); Second(B) }
interface Maker<A, B> {
    fn make(self, a: A, b: B) -> Two<Boxed<A>, Boxed<B>>
}
struct Factory<A, B> { a: A; b: B }
extend<A, B> Factory<A, B>: Maker<A, B> {
    fn make(self, a: A, b: B) -> Two<Boxed<A>, Boxed<B>> {
        Two.First(Boxed(v: a))
    }
}
fn run<A, B>(a: A, b: B) -> Two<Boxed<A>, Boxed<B>> {
    let f = Factory(a: a, b: b)
    f.make(a, b)
}
fn main() {
    let _ = run(1, \"x\")
}
",
            ),
            (
                "generic expressions with Ord, interpolation, iter, fn value, guard, and generic interface method",
                "\
struct Boxed<T> { v: T }
extend<T: Display> Boxed<T>: Display {
    fn to_string(self) -> string { \"{self.v}\" }
}
extend<T: Ord> Boxed<T>: Ord {
    fn less(self, other: Boxed<T>) -> bool { self.v < other.v }
}
struct Pair<A, B> { a: A; b: B }
enum Choice<T> { One(T); Two }
interface Mapper<T> {
    fn map<U>(self, u: U) -> Pair<T, U>
}
extend<T> Boxed<T>: Mapper<T> {
    fn map<U>(self, u: U) -> Pair<T, U> { Pair(a: self.v, b: u) }
}
fn id<T>(x: T) -> T { x }
fn take3<A, B, C>(_a: A, _b: B, _c: C) {}
fn expr_work<T: Ord & Display, M: Mapper<T>>(x: T, m: M) {
    let b1 = Boxed(v: x)
    let b2 = Boxed(v: x)
    let _ = b1 == b2
    print(b1)
    let _ = dbg(b2)
    assert(b1 < b2)
    let _ = b1 < b2 < b1
    let _ = \"{b1:10} {b2:#} {b1}\"
    print([b1].iter())
    let f: (Boxed<T>) -> Boxed<T> = id
    let _ = f(b1)
    let _ = m.map(b1)
    let c = Choice.One(b1)
    let _ = match c {
        Choice.One(v) if v == b2 => v
        Choice.Two => b2
        _ => b1
    }
    take3(b1, b2, b1)
}
fn main() {
    expr_work(1, Boxed(v: 1))
}
",
            ),
            (
                "generic MutCall with safe receiver, setup, and apart pairs",
                "\
struct Boxed<T> { v: T }
extend<T> Boxed<T> {
    fn touch(mut self, x: T) { self.v = x }
}
fn swap_two<T>(mut a: T, mut b: T) {
    let t = a
    a = b
    b = t
}
fn idx(n: i64) -> i64 { n }
fn mut_work<T>(mut arr: [Boxed<T>], mut opt: Boxed<T>?, i: i64, j: i64) {
    opt?.touch(arr[0].v)
    swap_two(mut arr[idx(i)], mut arr[idx(j)])
}
fn main() {
    let mut a = [Boxed(v: 1), Boxed(v: 2)]
    let mut o: Boxed<i64>? = Boxed(v: 3)
    mut_work(mut a, mut o, 0, 1)
}
",
            ),
            (
                "fresh generic wrappers in every expr_kind, vtable, and multi-arg type",
                "\
interface Base<X> { fn id(self) -> X }
interface Sub<X>: Base<X> { fn extra(self) -> i64 }
struct W1<T> { v: T }
struct W2<T> { v: T }
struct W3<T> { v: T }
struct W4<T> { v: T }
struct W5<T> { v: T }
struct W6<T> { v: T }
struct Pair<A, B> { a: A; b: B }
enum Wrap<T> { One(T); Two }
extend<T> W1<T>: Base<W2<T>> { fn id(self) -> W2<T> { W2(v: self.v) } }
extend<T> W1<T>: Sub<W2<T>> { fn extra(self) -> i64 { 1 } }
extend<T> W3<T>: Eq {
    fn eq(self, other: Self) -> bool { true }
}
extend<T> W3<T>: Ord {
    fn less(self, other: Self) -> bool { false }
}
extend<T> W4<T> { fn touch(mut self, x: T) { self.v = x } }
fn fn_user<A, B>(f: (A, B) -> Pair<A, B>, a: A, b: B) -> Pair<A, B> { f(a, b) }
fn mk_pair<A, B>(a: A, b: B) -> Pair<A, B> { Pair(a: a, b: b) }
fn fresh_exprs<T: Eq>(x: T) {
    let a = W1(v: x)
    let _dyn: any Sub<W2<T>> = a
    let _ = _dyn.extra()
    let _ = W5(v: x) == W5(v: x)
    print(W6(v: x))
    let _ = \"{W5(v: x):#} {W6(v: x)}\"
    let _ = W3(v: x) < W3(v: x) < W3(v: x)
    let _ = fn_user(mk_pair, W5(v: x), W6(v: x))
    let mut w4 = W4(v: x)
    w4.touch(x)
    let _ = match Wrap.One(W5(v: x)) {
        Wrap.One(v) if v == v => 1
        Wrap.One(_) => 3
        Wrap.Two => 2
    }
}
fn main() {
    fresh_exprs(1)
}
",
            ),
        ];

        for &(label, src) in programs {
            let mut full = mono_with_limits(src, Limits::DEFAULT);
            full.expand();
            assert!(!full.failed(), "{label}: default limits should pass");
            let needed_instances = full.instances;
            let needed_arrays = full.array_types;
            let needed_expansion = full.expansion;
            for cap in 0..needed_instances {
                let limits = Limits {
                    instances: cap,
                    arrays: usize::MAX,
                    expansion: usize::MAX,
                };
                let err = mono_with_limits(src, limits)
                    .run()
                    .expect_err("instance budget below needed should fail");
                assert_eq!(
                    err.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                    [crate::diagnostic::Code::TooManyInstances],
                    "{label}: instances={cap}"
                );
            }
            for cap in 0..needed_arrays {
                let limits = Limits {
                    instances: usize::MAX,
                    arrays: cap,
                    expansion: usize::MAX,
                };
                let err = mono_with_limits(src, limits)
                    .run()
                    .expect_err("array budget below needed should fail");
                assert_eq!(
                    err.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                    [crate::diagnostic::Code::TooManyInstances],
                    "{label}: arrays={cap}"
                );
            }
            for cap in 0..needed_expansion {
                let limits = Limits {
                    instances: usize::MAX,
                    arrays: usize::MAX,
                    expansion: cap,
                };
                let err = mono_with_limits(src, limits)
                    .run()
                    .expect_err("expansion budget below needed should fail");
                assert_eq!(
                    err.iter().map(Diagnostic::code).collect::<Vec<_>>(),
                    [crate::diagnostic::Code::TooManyInstances],
                    "{label}: expansion={cap}"
                );
            }
        }
    }

    #[test]
    fn mono_should_charge_byte_string_literal_bytes_toward_e0163() {
        // GIVEN a generic function holding a 4096-byte byte string literal
        let src = format!(
            "fn big<T>(_x: T) -> i64 {{\n    b\"{}\".len()\n}}\nfn main() {{\n    print(big(1))\n}}\n",
            "a".repeat(4096),
        );
        // WHEN monomorphized with an expansion limit below the byte string cost (4096 / 64 = 64)
        let limits = Limits {
            expansion: 50,
            ..Limits::DEFAULT
        };
        let err = mono_with_limits(&src, limits)
            .run()
            .expect_err("large byte string literal should exceed expansion limit 50");
        // THEN mono stops with E0163
        assert_eq!(err.len(), 1, "{err:?}");
        assert_eq!(err[0].code(), crate::diagnostic::Code::TooManyInstances);
    }

    #[test]
    fn plain_receiver_should_mark_non_safe_mut_arg_plain_and_drop_part_zero_apart() {
        struct Case<'a> {
            row: &'a str,
            src: &'a str,
            fn_name: &'a str,
            want_apart: &'a [(usize, usize)],
        }
        let cases = [
            Case {
                row: "copyable indexed plain receiver",
                src: "struct S { n: i64 }\n\
                      interface I { fn val(mut self, x: i64) -> i64 }\n\
                      extend S: I { fn val(self, x: i64) -> i64 { self.n + x } }\n\
                      fn run<T: I>(mut a: [T], move n: T) -> i64 { a[0].val({ a[0] = move n; 5 }) }\n\
                      fn main() { let mut a = [S(n: 1)]; print(run(mut a, S(n: 2))) }",
                fn_name: "run<S>",
                want_apart: &[],
            },
            Case {
                row: "NoCopy bare local plain receiver",
                src: "struct Handle: NoCopy { v: i64 }\n\
                      struct S: NoCopy { name: string }\n\
                      interface I { fn val(mut self, h: Handle, x: i64) -> i64 }\n\
                      extend S: I { fn val(self, h: Handle, x: i64) -> i64 { self.name.len() + h.v + x } }\n\
                      fn run<T: I & NoCopy>(mut x: T, h: Handle, move n: T) -> i64 {\n\
                          x.val(h, { x = move n; 5 })\n\
                      }\n\
                      fn main() { let mut x = S(name: \"a\"); print(run(mut x, Handle(v: 1), S(name: \"bb\"))) }",
                fn_name: "run<S>",
                want_apart: &[],
            },
            Case {
                row: "3-way apart plain receiver",
                src: "struct S { xs: [i64] }\n\
                      interface I { fn f3(mut self, mut a: Self, mut b: Self) }\n\
                      extend S: I { fn f3(self, mut a: S, mut b: S) { a.xs.push(1); b.xs.push(2); print(self.xs) } }\n\
                      fn run<T: I>(mut a: [T], i: i64, j: i64, k: i64) { a[i].f3(mut a[j], mut a[k]) }\n\
                      fn main() {\n\
                          let mut a = [S(xs: [0]), S(xs: [1]), S(xs: [2])]\n\
                          run(mut a, 0, 1, 2)\n\
                      }",
                fn_name: "run<S>",
                want_apart: &[(1, 2)],
            },
        ];
        for Case {
            row,
            src,
            fn_name,
            want_apart,
        } in cases
        {
            let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
            let program = program.unwrap_or_else(|| panic!("row `{row}`: {diagnostics:?}"));
            let mono = Mono::new(program)
                .run()
                .unwrap_or_else(|found| panic!("row `{row}`: {found:?}"));
            let func = mono
                .functions
                .iter()
                .find(|f| f.name == fn_name)
                .unwrap_or_else(|| panic!("row `{row}` missing `{fn_name}`"));
            let mut exprs = Vec::new();
            func.body.exprs(&mut exprs);
            let mut calls = exprs.into_iter().filter_map(|e| match &e.kind {
                ExprKind::MutCall {
                    muts, back, apart, ..
                } => Some((muts, back, apart)),
                _ => None,
            });
            let (muts, back, apart) = calls
                .next()
                .unwrap_or_else(|| panic!("row `{row}` should keep `ExprKind::MutCall`"));
            assert!(
                calls.next().is_none(),
                "row `{row}` should keep one `MutCall`"
            );
            assert_eq!(
                muts[0].mode,
                MutArgMode::Plain,
                "row `{row}` should mark `muts[0]` as `MutArgMode::Plain`"
            );
            assert!(
                matches!(
                    back.stmts.first(),
                    Some(Stmt::Expr(expr)) if matches!(expr.kind, ExprKind::Unit)
                ),
                "row `{row}` should replace `back.stmts[0]` with `Unit`"
            );
            let got_apart: Vec<(usize, usize)> =
                apart.iter().map(|t| (t.first, t.second)).collect();
            assert_eq!(
                got_apart, want_apart,
                "row `{row}` should drop `first == 0` and keep remaining indices unshifted"
            );
        }
    }

    #[test]
    fn plain_receiver_should_shift_safe_apart_indices() {
        // Place an uncounted `mut u: i64` between `a[i]` and `a[j]` so `apart` starts at `(1, 3)`
        // and shifts to `(0, 2)` after part `0` leaves `muts`.
        let src = "struct S { xs: [i64] }\n\
                   interface I { fn f3(mut self, mut a: Self, mut u: i64, mut b: Self) }\n\
                   extend S: I {\n\
                       fn f3(self, mut a: S, mut u: i64, mut b: S) {\n\
                           a.xs.push(u)\n\
                           u += 1\n\
                           b.xs.push(self.xs.len())\n\
                       }\n\
                   }\n\
                   fn run<T: I>(mut opt: T?, mut a: [T], mut u: i64, i: i64, j: i64) {\n\
                       let _ = opt?.f3(mut a[i], mut u, mut a[j])\n\
                   }\n\
                   fn main() {\n\
                       let mut opt: S? = S(xs: [0])\n\
                       let mut a = [S(xs: [1]), S(xs: [2])]\n\
                       let mut u = 5\n\
                       run(mut opt, mut a, mut u, 0, 1)\n\
                       print(a[0].xs.len())\n\
                   }";
        let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let mono = Mono::new(program)
            .run()
            .unwrap_or_else(|found| panic!("{found:?}"));
        let func = mono
            .functions
            .iter()
            .find(|f| f.name == "run<S>")
            .expect("mono should emit `run<S>`");
        let mut exprs = Vec::new();
        func.body.exprs(&mut exprs);
        let mut calls = exprs.into_iter().filter_map(|e| match &e.kind {
            ExprKind::MutCall {
                muts,
                apart,
                safe: Some(safe),
                ..
            } => Some((muts, apart, safe)),
            _ => None,
        });
        let (muts, apart, safe) = calls
            .next()
            .expect("`run<S>` should keep one safe `MutCall`");
        assert!(calls.next().is_none(), "`run<S>` should keep one `MutCall`");
        assert!(
            safe.plain.is_some(),
            "safe plain receiver should record `safe.plain`"
        );
        assert_eq!(muts.len(), 3, "safe plain receiver should drop part 0");
        let got_apart: Vec<(usize, usize)> = apart.iter().map(|t| (t.first, t.second)).collect();
        assert_eq!(
            got_apart,
            vec![(0, 2)],
            "safe plain receiver should shift `apart` indices down by one"
        );
    }
}
