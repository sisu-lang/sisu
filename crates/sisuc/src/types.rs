//! Interned types. A `Type` stands for a type's structure, as a `Symbol` stands for a name's
//! text, so that copying, comparing and hashing a type costs what an integer does, and a type
//! such as `[i64?]` allocates nothing once interned.

use rustc_hash::{FxHashMap, FxHashSet};
use std::fmt;
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

use crate::ast::ParamMode;
use crate::number::{FloatType, IntType, NumberType};
use crate::symbol::Symbol;
use crate::tir::{EnumId, InterfaceId, StructId};

/// The free stack that a walk over the depth of a type keeps. rustc's `ensure_sufficient_stack`
/// uses the same value.
const STACK_RED_ZONE: usize = 100 * 1024;

/// The size of each new piece of stack. rustc's `ensure_sufficient_stack` uses the same value.
const STACK_SEGMENT: usize = 1024 * 1024;

/// Runs `f` on a new piece of stack when the stack that is left is less than `STACK_RED_ZONE`. A
/// type can nest deeper than the call stack allows, and walks over its depth call themselves once
/// for each level.
pub(crate) fn ensure_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(STACK_RED_ZONE, STACK_SEGMENT, f)
}

/// A type, interned: two types are equal exactly when their structures are. `kind` reads the
/// structure.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Type(u32);

const _: () = assert!(size_of::<Type>() == 4, "a type should be 4 bytes");

/// A type's structure, one level deep: a nested type is a `Type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TypeKind {
    Int(IntType),
    Float(FloatType),
    Bool,
    Char,
    String,
    Unit,
    Never,
    /// A struct, with the type arguments of a generic one (`TypeArgs::NONE` when it takes none).
    Struct(StructId, TypeArgs),
    /// An enum, with the type arguments of a generic one (`TypeArgs::NONE` when it takes none).
    Enum(EnumId, TypeArgs),
    /// A type parameter: its name and its index in its declaration's list.
    Param(Symbol, u32),
    /// `[T]`.
    Array(Type),
    /// Holds `Int`, `Float`, `Bool`, `Char`, `String`, `Unit`, `Struct`, `Enum`, `Param`,
    /// `Assoc`, `Any`, `Array` or `Infer`.
    Optional(Type),
    /// An associated type of a base: `S.Item`. It is the type at the index of the associated type
    /// among the interface's, through the interface with its arguments (without `Self`). The base
    /// is a type parameter, another associated type, or (until `conformance::normalize` replaces
    /// it) a class or an enum.
    Assoc(Type, InterfaceId, TypeArgs, u32),
    /// `any I`: a value of any type that conforms to the interface `I`, with the arguments of a
    /// generic interface (`TypeArgs::NONE` when it takes none, and without `Self`).
    Any(InterfaceId, TypeArgs),
    /// A function value: parameter types, return type, and parameter modes.
    Function(TypeArgs, Type, ModeList),
    /// An inference variable of the table of the function being checked (`check::infer`). It never
    /// leaves the checker: `write_back` puts its type in its place.
    Infer(InferId),
}

/// An inference variable's place in the table of one top-level function. Ids start at 0 for each
/// table, so a type that holds one means something only in the table that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct InferId(pub(crate) u32);

/// The index of the hole, the type parameter that stands for a part a context has not fixed yet
/// (see `check::generic`). No declaration has a parameter at this index.
pub(crate) const HOLE_INDEX: u32 = u32::MAX;

/// The index of the rejected hole, the type parameter that stands for a part of a context whose
/// bound failed (see `check::generic`). It is a hole too: `Type::holds_hole` is true for it. No
/// declaration has a parameter at this index.
pub(crate) const REJECTED_INDEX: u32 = u32::MAX - 1;

/// The index of a join's mark: the callee's type parameter that a call's join decides, at its
/// place in a parameter's type (see `check::parts::part_at`). A type that the call decided before
/// can hold a type parameter of the caller with the same name, never one at this index. No
/// declaration has a parameter at this index.
pub(crate) const MARK_INDEX: u32 = u32::MAX - 2;

/// The index of an associated-type wildcard marker used during structural matching before deferral.
/// It matches any type without binding inference variables and never enters TIR.
pub(crate) const ASSOC_WILD_INDEX: u32 = u32::MAX - 3;

/// What a type names, anywhere inside it. Each interned type and list holds its own, so a read
/// does not walk the type. Packed into `flags: u16` so `without_optionals` stays in `Entry`'s
/// padding.
#[derive(Clone, Copy, Debug, Default)]
struct Names {
    flags: u16,
    /// The least and the largest id of the inference variables, when `FLAG_INFER` is set.
    infer_lo: u32,
    infer_hi: u32,
    /// How many levels of types nest in it: 0 for a type with no part. A list holds the most of
    /// its elements'.
    depth: u32,
}

const FLAG_PARAM: u16 = 1 << 0;
const FLAG_OPEN: u16 = 1 << 1;
const FLAG_REJECTED: u16 = 1 << 2;
const FLAG_ASSOC_WILD: u16 = 1 << 3;
const FLAG_ASSOC: u16 = 1 << 4;
const FLAG_ANY: u16 = 1 << 5;
const FLAG_INFER: u16 = 1 << 7;
const FLAG_OPTIONAL: u16 = 1 << 8;

impl Names {
    fn has(self, flag: u16) -> bool {
        (self.flags & flag) != 0
    }

    fn with(self, flag: u16) -> Names {
        Names {
            flags: self.flags | flag,
            ..self
        }
    }

    fn without(self, flag: u16) -> Names {
        Names {
            flags: self.flags & !flag,
            ..self
        }
    }

    fn or(self, other: Names) -> Names {
        let (infer_lo, infer_hi) = match (self.has(FLAG_INFER), other.has(FLAG_INFER)) {
            (true, true) => (
                self.infer_lo.min(other.infer_lo),
                self.infer_hi.max(other.infer_hi),
            ),
            (true, false) => (self.infer_lo, self.infer_hi),
            (false, _) => (other.infer_lo, other.infer_hi),
        };
        Names {
            flags: self.flags | other.flags,
            infer_lo,
            infer_hi,
            depth: self.depth.max(other.depth),
        }
    }
}

impl Names {
    /// What a type that holds a type with these names names: one level deeper.
    fn deeper(self) -> Names {
        Names {
            depth: self.depth + 1,
            ..self
        }
    }
}

impl TypeKind {
    /// What a type of this kind names, from what its children say.
    // `check::cycle::Graph::parts` and `Type::anys` look into the same kinds: a kind that holds a
    // type goes in all three.
    fn names(self) -> Names {
        #[cfg(test)]
        NAMED.set(NAMED.get() + 1);
        match self {
            TypeKind::Infer(id) => Names {
                flags: FLAG_INFER,
                infer_lo: id.0,
                infer_hi: id.0,
                ..Names::default()
            },
            TypeKind::Param(_, i) => {
                let mut flags = FLAG_PARAM;
                if i == HOLE_INDEX {
                    flags |= FLAG_OPEN;
                }
                if i == REJECTED_INDEX {
                    flags |= FLAG_REJECTED;
                }
                if i == ASSOC_WILD_INDEX {
                    flags |= FLAG_ASSOC_WILD;
                }
                Names {
                    flags,
                    ..Names::default()
                }
            }
            TypeKind::Array(ty) => ty.names().deeper(),
            TypeKind::Optional(ty) => ty.names().deeper().with(FLAG_OPTIONAL),
            TypeKind::Assoc(base, _, args, _) => base
                .names()
                .or(args.names())
                .deeper()
                .with(FLAG_ASSOC)
                .without(FLAG_OPTIONAL),
            TypeKind::Any(_, args) => {
                let inner = if args == TypeArgs::NONE {
                    Names::default()
                } else {
                    args.names().deeper()
                };
                inner.with(FLAG_ANY)
            }
            TypeKind::Function(params, ret, _) => params.names().or(ret.names()).deeper(),
            TypeKind::Struct(_, args) | TypeKind::Enum(_, args) if args == TypeArgs::NONE => {
                Names::default()
            }
            TypeKind::Struct(_, args) | TypeKind::Enum(_, args) => args.names().deeper(),
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never => Names::default(),
        }
    }
}

/// A list of type arguments, interned: two lists are equal exactly when their elements are.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TypeArgs(u32);

#[derive(Default)]
struct ArgsInterner {
    ids: FxHashMap<&'static [Type], TypeArgs>,
    /// Each list, with what its elements name, at its handle.
    lists: Vec<(&'static [Type], Names)>,
}

/// Every list interned in this process, with the empty list at index 0. Each slice is leaked so
/// that `get` can lend it for the rest of the process, as `Symbol::intern` leaks each name.
static ARGS: LazyLock<Mutex<ArgsInterner>> = LazyLock::new(|| {
    Mutex::new(ArgsInterner {
        ids: FxHashMap::from_iter([(&[][..], TypeArgs(0))]),
        lists: vec![(&[], Names::default())],
    })
});

fn args() -> MutexGuard<'static, ArgsInterner> {
    // `intern` changes the tables only after its last fallible step, so a poisoned lock still
    // guards consistent tables.
    ARGS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TypeArgs {
    /// No arguments: the arguments of every non-generic class and enum.
    pub(crate) const NONE: TypeArgs = TypeArgs(0);

    pub(crate) fn intern(list: &[Type]) -> TypeArgs {
        let mut args = args();
        if let Some(&interned) = args.ids.get(list) {
            return interned;
        }
        let interned = TypeArgs(
            u32::try_from(args.lists.len())
                .expect("a process should intern fewer than 2^32 argument lists"),
        );
        let list: &'static [Type] = Box::leak(list.into());
        let names = list
            .iter()
            .fold(Names::default(), |names, ty| names.or(ty.names()));
        args.lists.push((list, names));
        args.ids.insert(list, interned);
        interned
    }

    pub(crate) fn get(self) -> &'static [Type] {
        args().lists[self.0 as usize].0
    }

    fn names(self) -> Names {
        args().lists[self.0 as usize].1
    }

    /// Whether an element holds an associated type, anywhere inside it.
    pub(crate) fn has_assoc(self) -> bool {
        self.names().has(FLAG_ASSOC)
    }

    /// Whether an element holds an inference variable, anywhere inside it.
    pub(crate) fn holds_infer(self) -> bool {
        self.names().has(FLAG_INFER)
    }

    /// The list with `Type::subst` applied to each element. A list without a parameter comes
    /// back as it is.
    pub(crate) fn subst(self, with: &[Type]) -> TypeArgs {
        self.subst_budgeted(with, &mut None)
            .expect("unbounded substitution should not hit a budget")
    }

    /// `subst`, charging each substituted type and argument slot against `budget`.
    /// Returns `None` when `budget` runs out.
    pub(crate) fn subst_budgeted(
        self,
        with: &[Type],
        budget: &mut Option<&mut usize>,
    ) -> Option<TypeArgs> {
        let mut memo = LocalMemo {
            memo: FxHashMap::default(),
            budget: budget.as_deref_mut(),
            exhausted: false,
        };
        let done = self.subst_in(with, &mut memo);
        (!memo.exhausted).then_some(done)
    }

    /// `subst`, sharing `memo` with the walk that called it.
    fn subst_in(self, with: &[Type], memo: &mut impl Memo) -> TypeArgs {
        if !self.names().has(FLAG_PARAM) {
            return self;
        }
        let slice = self.get();
        memo.charge(slice.len());
        if memo.over() {
            return TypeArgs::NONE;
        }
        let mut list = Vec::with_capacity(slice.len());
        for &ty in slice {
            if memo.over() {
                return TypeArgs::NONE;
            }
            #[cfg(test)]
            SUBST_ARG_STEPS.set(SUBST_ARG_STEPS.get() + 1);
            list.push(ty.subst_in(with, memo));
        }
        if memo.over() {
            return TypeArgs::NONE;
        }
        TypeArgs::intern(&list)
    }
}

/// As the slice, so a failing test names the types, not a table index.
impl fmt::Debug for TypeArgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.get(), f)
    }
}

/// A list of parameter modes, interned: two lists are equal exactly when their elements are.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ModeList(u32);

#[derive(Default)]
struct ModesInterner {
    ids: FxHashMap<&'static [ParamMode], ModeList>,
    lists: Vec<&'static [ParamMode]>,
}

/// Every mode list interned in this process, with the empty list at index 0.
static MODES: LazyLock<Mutex<ModesInterner>> = LazyLock::new(|| {
    Mutex::new(ModesInterner {
        ids: FxHashMap::from_iter([(&[][..], ModeList(0))]),
        lists: vec![&[]],
    })
});

fn modes() -> MutexGuard<'static, ModesInterner> {
    MODES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ModeList {
    pub(crate) const NONE: ModeList = ModeList(0);

    pub(crate) fn intern(list: &[ParamMode]) -> ModeList {
        if list.is_empty() {
            return Self::NONE;
        }
        let mut modes = modes();
        if let Some(&interned) = modes.ids.get(list) {
            return interned;
        }
        let interned = ModeList(
            u32::try_from(modes.lists.len())
                .expect("a process should intern fewer than 2^32 mode lists"),
        );
        let list: &'static [ParamMode] = Box::leak(list.into());
        modes.lists.push(list);
        modes.ids.insert(list, interned);
        interned
    }

    pub(crate) fn get(self) -> &'static [ParamMode] {
        modes().lists[self.0 as usize]
    }
}

impl fmt::Debug for ModeList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.get(), f)
    }
}

/// The bytes of type text that `write_type` writes before it cuts the text.
pub(crate) const NAME_LIMIT: usize = 256;

/// Whether `ty` holds a prelude-only `$` struct at any depth.
pub(crate) fn holds_hidden_name(ty: Type, is_hidden_struct: &impl Fn(StructId) -> bool) -> bool {
    let mut seen = FxHashSet::default();
    let mut stack = vec![ty];
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if let TypeKind::Struct(id, _) = cur.kind()
            && is_hidden_struct(id)
        {
            return true;
        }
        let _ = cur.map_children(|child| {
            if !seen.contains(&child) {
                stack.push(child);
            }
            child
        });
    }
    false
}

/// Formats `ty` for user-facing display, rendering prelude-only `$` iterators as
/// `<iterator of T>` via `write_steps` (respecting `NAME_LIMIT`).
pub(crate) fn format_shown_type<'a>(
    ty: Type,
    head: &impl Fn(Head) -> &'a str,
    is_hidden_struct: &impl Fn(StructId) -> bool,
) -> String {
    let mut out = String::new();
    let _ = write_steps(
        &mut out,
        vec![Step::Type(ty)],
        0,
        head,
        &|_| None,
        Some(is_hidden_struct),
    );
    out
}

/// A class, an enum, an interface or an associated type (an interface and the index of the
/// associated type among its), which a type's text names by its head.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Head {
    Struct(StructId),
    Enum(EnumId),
    Interface(InterfaceId),
    Assoc(InterfaceId, u32),
    Array,
    String,
}

/// The nominal head of a `Struct`, `Enum`, or `Any` type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Nominal {
    Struct(StructId),
    Enum(EnumId),
    Any(InterfaceId),
}

/// Returns the nominal head and type arguments of `ty` when `ty` is nominal.
pub(crate) fn nominal(ty: Type) -> Option<(Nominal, TypeArgs)> {
    match ty.kind() {
        TypeKind::Struct(id, args) => Some((Nominal::Struct(id), args)),
        TypeKind::Enum(id, args) => Some((Nominal::Enum(id), args)),
        TypeKind::Any(id, args) => Some((Nominal::Any(id), args)),
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Param(..)
        | TypeKind::Infer(_)
        | TypeKind::Array(_)
        | TypeKind::Optional(_)
        | TypeKind::Function(..)
        | TypeKind::Assoc(..) => None,
    }
}

/// Extracts the nominal head and type arguments of a matched nominal type.
pub(crate) fn nominal_of(ty: Type) -> (Nominal, TypeArgs) {
    let Some(parts) = nominal(ty) else {
        unreachable!("nominal should decompose every nominal type matched by callers");
    };
    parts
}

/// Extracts the `EnumId` of a type that the checker has already proved is an enum.
pub(crate) fn expect_enum(ty: Type) -> EnumId {
    let TypeKind::Enum(id, _) = ty.kind() else {
        unreachable!("the checker should type an enum value as `TypeKind::Enum`");
    };
    id
}

/// Extracts the payload type of a type that the checker has already proved is optional.
pub(crate) fn expect_optional(ty: Type) -> Type {
    let TypeKind::Optional(inner) = ty.kind() else {
        unreachable!("the checker should type an optional value as `TypeKind::Optional`");
    };
    inner
}

/// Extracts the `StructId` of a type that the checker has already proved is a struct.
pub(crate) fn expect_struct(ty: Type) -> StructId {
    let TypeKind::Struct(id, _) = ty.kind() else {
        unreachable!("the checker should type a struct value as `TypeKind::Struct`");
    };
    id
}

/// Extracts the element type of a type that the checker has already proved is an array.
pub(crate) fn expect_array(ty: Type) -> Type {
    let TypeKind::Array(elem) = ty.kind() else {
        unreachable!("the checker should type an array value as `TypeKind::Array`");
    };
    elem
}

/// Extracts the interface and arguments of a type that the checker has already proved is `any`.
pub(crate) fn expect_any(ty: Type) -> (InterfaceId, TypeArgs) {
    let TypeKind::Any(interface, args) = ty.kind() else {
        unreachable!("the checker should type an existential value as `TypeKind::Any`");
    };
    (interface, args)
}

/// Interns a nominal type from its head and type arguments.
pub(crate) fn intern_nominal(head: Nominal, args: TypeArgs) -> Type {
    match head {
        Nominal::Struct(id) => Type::intern(TypeKind::Struct(id, args)),
        Nominal::Enum(id) => Type::intern(TypeKind::Enum(id, args)),
        Nominal::Any(id) => Type::intern(TypeKind::Any(id, args)),
    }
}

/// Returns the type argument lists of `left` and `right` when both share the same nominal head.
pub(crate) fn same_nominal(left: Type, right: Type) -> Option<(TypeArgs, TypeArgs)> {
    let (l_head, l_args) = nominal(left)?;
    let (r_head, r_args) = nominal(right)?;
    (l_head == r_head).then_some((l_args, r_args))
}

#[cfg(test)]
thread_local! {
    /// The types `Type::subst` has substituted on this thread: those that name a parameter.
    static SUBSTITUTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The argument slots that `TypeArgs::subst_in` has walked on this thread.
    static SUBST_ARG_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The kinds `TypeKind::names` has looked at on this thread, one for each type interned.
    static NAMED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The entries `Type::entry` reads on this thread: each read of a kind, a flag, or
    /// `without_optionals`.
    pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The most steps `write_steps` has held at once on this thread.
    static HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The most types `Type::subst` may substitute on this thread: the one that passes it panics,
    /// so a test of a substitution that would take too many steps fails at once.
    static SUBSTITUTED_BUDGET: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// The steps `write_steps` has popped or scanned on this thread.
    pub(crate) static WRITE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many types `Type::subst` has substituted on this thread: those that name a parameter.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn substituted() -> usize {
    SUBSTITUTED.get()
}

/// How many substituted types and argument slots `subst` has walked on this thread.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn subst_steps() -> usize {
    SUBSTITUTED.get() + SUBST_ARG_STEPS.get()
}

/// Sets the count of `substituted` to 0, and the budget after which a substitution panics.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn start_substituting(budget: usize) {
    SUBSTITUTED.set(0);
    SUBSTITUTED_BUDGET.set(budget);
}

/// What a substitution remembers, so that each distinct type is substituted once.
trait Memo {
    fn get(&self, ty: Type) -> Option<Type>;
    fn put(&mut self, ty: Type, done: Type);
    /// Whether the walk must stop. What it gives from then on is not kept, nor is it a type.
    fn over(&self) -> bool {
        false
    }
    /// Charges `n` work units against the walk's budget.
    fn charge(&mut self, _n: usize) {}
}

impl Memo for FxHashMap<Type, Type> {
    fn get(&self, ty: Type) -> Option<Type> {
        FxHashMap::get(self, &ty).copied()
    }

    fn put(&mut self, ty: Type, done: Type) {
        self.insert(ty, done);
    }
}

/// A per-call substitution memo that charges work against an optional caller budget.
struct LocalMemo<'a> {
    memo: FxHashMap<Type, Type>,
    budget: Option<&'a mut usize>,
    exhausted: bool,
}

impl Memo for LocalMemo<'_> {
    fn get(&self, ty: Type) -> Option<Type> {
        self.memo.get(&ty).copied()
    }

    fn put(&mut self, ty: Type, done: Type) {
        self.memo.insert(ty, done);
    }

    fn over(&self) -> bool {
        self.exhausted
    }

    fn charge(&mut self, n: usize) {
        if let Some(rem) = self.budget.as_deref_mut() {
            if *rem < n {
                *rem = 0;
                self.exhausted = true;
            } else {
                *rem -= n;
            }
        }
    }
}

/// What a substitution that many calls share remembers: for each type and list of arguments, the
/// type it gives.
pub(crate) type SharedMemo = FxHashMap<(Type, TypeArgs), Type>;

/// A `SharedMemo` for the arguments `with`, which stops the walk once the memo holds `limit`
/// entries.
struct Shared<'m> {
    with: TypeArgs,
    memo: &'m mut SharedMemo,
    limit: usize,
}

impl Memo for Shared<'_> {
    fn get(&self, ty: Type) -> Option<Type> {
        self.memo.get(&(ty, self.with)).copied()
    }

    fn put(&mut self, ty: Type, done: Type) {
        self.memo.insert((ty, self.with), done);
    }

    fn over(&self) -> bool {
        self.memo.len() > self.limit
    }
}

/// A `SharedMemo` for `with` that tracks substitution work against `budget`.
struct Budgeted<'m> {
    with: TypeArgs,
    memo: &'m mut SharedMemo,
    used: usize,
    budget: usize,
}

impl Memo for Budgeted<'_> {
    fn get(&self, ty: Type) -> Option<Type> {
        self.memo.get(&(ty, self.with)).copied()
    }

    fn put(&mut self, ty: Type, done: Type) {
        self.memo.insert((ty, self.with), done);
    }

    fn over(&self) -> bool {
        self.used > self.budget
    }

    fn charge(&mut self, n: usize) {
        self.used = self.used.saturating_add(n);
    }
}

/// What `write_steps` writes next: a type, the text that closes one, the arguments of a list
/// after its first, each after a `, `, or the `.` and name of an associated type. A list waits as
/// one slice, so a wide list costs one step.
enum Step<'a> {
    Type(Type),
    Close(&'static str),
    Arrow,
    /// The ` | ` of a result. A cut leaves it out.
    Bar,
    /// A type in parentheses: the `(`, then the type and the `)`.
    Paren(Type),
    Rest(&'a [Type]),
    FnRest(&'a [Type], &'a [ParamMode]),
    Assoc(InterfaceId, u32),
}

/// Writes `ty` to `out` as a program writes it, each class and enum named by `head`. Returns
/// whether the text was cut. When `out` and the closers it owes reach `NAME_LIMIT` bytes, `...`
/// and the owed closers and associated type names end it. Each level entered before the cut adds
/// at most one closer or one name.
pub(crate) fn write_type<'n>(out: &mut String, ty: Type, head: impl Fn(Head) -> &'n str) -> bool {
    write_type_with(out, ty, head, |_| None)
}

/// Writes `ty` to `out`, reusing any `(text, cut)` pair that `named` supplies.
fn write_type_with<'n>(
    out: &mut String,
    ty: Type,
    head: impl Fn(Head) -> &'n str,
    named: impl Fn(Type) -> Option<(&'n str, bool)>,
) -> bool {
    write_steps(out, vec![Step::Type(ty)], 0, &head, &named, None)
}

/// Writes the name of a method to `out`: the type `owner` it is declared on, the interface of its
/// conformance block with the interface's arguments, then `method`. Every symbol and every
/// `--emit tir` name of a method is written here, from the parts, so that no code splits a
/// rendered name: a written owner may be cut with `...` before its `.`. Returns whether the text
/// was cut.
pub(crate) fn write_method<'n>(
    out: &mut String,
    owner: Type,
    interface: Option<(&str, TypeArgs)>,
    method: &str,
    head: impl Fn(Head) -> &'n str + Copy,
) -> bool {
    write_method_with(out, owner, interface, method, head, |_| None)
}

/// Writes a method name to `out`, reusing any `(text, cut)` pair that `named` supplies.
pub(crate) fn write_method_with<'n>(
    out: &mut String,
    owner: Type,
    interface: Option<(&str, TypeArgs)>,
    method: &str,
    head: impl Fn(Head) -> &'n str + Copy,
    named: impl Fn(Type) -> Option<(&'n str, bool)> + Copy,
) -> bool {
    let mut cut = write_type_with(out, owner, head, named);
    if let Some((name, args)) = interface {
        out.push('.');
        out.push_str(name);
        cut |= write_args_with(out, args.get(), head, named);
    }
    out.push('.');
    out.push_str(method);
    cut
}

/// Writes `<a, b>` for `args` to `out`, and nothing for none, as `write_type` writes each type.
/// Returns whether the text was cut.
pub(crate) fn write_args<'n>(
    out: &mut String,
    args: &[Type],
    head: impl Fn(Head) -> &'n str,
) -> bool {
    write_args_with(out, args, head, |_| None)
}

/// Writes `<a, b>` for `args` to `out`, reusing any `(text, cut)` pair that `named` supplies.
/// Returns whether the text was cut.
pub(crate) fn write_args_with<'n>(
    out: &mut String,
    args: &[Type],
    head: impl Fn(Head) -> &'n str,
    named: impl Fn(Type) -> Option<(&'n str, bool)>,
) -> bool {
    let mut steps = Vec::new();
    let owed = push_args(out, &mut steps, args);
    write_steps(out, steps, owed, &head, &named, None)
}

/// Writes `steps` to `out`, the last first. One string grows in place, and a stack stands in for
/// recursion: a type can nest deeper than the call stack allows. When `named` returns
/// `Some((head, true))`, it writes `head<...>` and marks the output cut. When `named` returns
/// `Some((text, false))` and `out.len() + owed + text.len() <= NAME_LIMIT`, it pastes `text`
/// without descending. Once `out.len() + owed >= NAME_LIMIT`, no type or separator follows, so
/// the work is linear in `NAME_LIMIT` and in the depth of associated types, which are never cut.
#[expect(
    clippy::too_many_lines,
    reason = "one stack-machine loop handles every step and type kind"
)]
fn write_steps<'n>(
    out: &mut String,
    mut steps: Vec<Step<'_>>,
    mut owed: usize,
    head: &dyn Fn(Head) -> &'n str,
    named: &dyn Fn(Type) -> Option<(&'n str, bool)>,
    hidden_struct: Option<&dyn Fn(StructId) -> bool>,
) -> bool {
    let mut cut = false;
    while let Some(step) = steps.pop() {
        #[cfg(test)]
        HELD.set(HELD.get().max(steps.len() + 1));
        #[cfg(test)]
        WRITE_STEPS.set(WRITE_STEPS.get() + 1);
        let ty = match step {
            Step::Close(text) => {
                owed -= text.len();
                out.push_str(text);
                continue;
            }
            Step::Rest([]) | Step::FnRest([], _) => continue,
            Step::Type(_)
            | Step::Rest(_)
            | Step::FnRest(_, _)
            | Step::Arrow
            | Step::Bar
            | Step::Paren(_)
                if out.len() + owed >= NAME_LIMIT =>
            {
                // The cut elides only what has not begun: a type or the rest of a list. A type
                // that has begun gets its end, each closer and each associated type name, so a
                // name that ends in `.Item` or `]` still names what it began to name.
                out.push_str("...");
                for step in steps.iter().rev() {
                    #[cfg(test)]
                    WRITE_STEPS.set(WRITE_STEPS.get() + 1);
                    match step {
                        Step::Close(text) => out.push_str(text),
                        Step::Assoc(interface, k) => {
                            out.push('.');
                            out.push_str(head(Head::Assoc(*interface, *k)));
                        }
                        Step::Type(_)
                        | Step::Rest(_)
                        | Step::FnRest(_, _)
                        | Step::Arrow
                        | Step::Bar
                        | Step::Paren(_) => {}
                    }
                }
                return true;
            }
            Step::Arrow => {
                out.push_str(" -> ");
                continue;
            }
            Step::Bar => {
                out.push_str(" | ");
                continue;
            }
            Step::Paren(inner) => {
                out.push('(');
                owed += 1;
                steps.extend([Step::Close(")"), Step::Type(inner)]);
                continue;
            }
            Step::Assoc(interface, k) => {
                out.push('.');
                out.push_str(head(Head::Assoc(interface, k)));
                continue;
            }
            Step::Rest([ty, rest @ ..]) => {
                out.push_str(", ");
                steps.extend([Step::Rest(rest), Step::Type(*ty)]);
                continue;
            }
            Step::FnRest([ty, rest @ ..], [mode, rest_modes @ ..]) => {
                out.push_str(", ");
                push_mode(out, *mode);
                steps.extend([Step::FnRest(rest, rest_modes), Step::Type(*ty)]);
                continue;
            }
            Step::FnRest([ty, rest @ ..], []) => {
                out.push_str(", ");
                steps.extend([Step::FnRest(rest, &[]), Step::Type(*ty)]);
                continue;
            }
            Step::Type(ty) => ty,
        };
        if let Some((text, is_cut)) = named(ty) {
            if is_cut {
                out.push_str(text);
                out.push_str("<...>");
                cut = true;
                continue;
            } else if out.len() + owed + text.len() <= NAME_LIMIT {
                out.push_str(text);
                continue;
            }
        }
        if let Some((ok, err)) = result_parts(ty, &head) {
            steps.extend(result_steps(ok, err, &head));
            continue;
        }
        let args = match ty.kind() {
            TypeKind::Struct(id, args) => {
                if hidden_struct.is_some_and(|f| f(id)) && !args.get().is_empty() {
                    out.push_str("<iterator of ");
                    owed += 1;
                    steps.extend([Step::Close(">"), Step::Type(args.get()[0])]);
                    continue;
                }
                out.push_str(head(Head::Struct(id)));
                args
            }
            TypeKind::Enum(id, args) => {
                out.push_str(head(Head::Enum(id)));
                args
            }
            TypeKind::Any(id, args) => {
                out.push_str("any ");
                out.push_str(head(Head::Interface(id)));
                args
            }
            TypeKind::Array(element) => {
                out.push('[');
                owed += 1;
                steps.extend([Step::Close("]"), Step::Type(element)]);
                continue;
            }
            TypeKind::Optional(payload) => {
                // `any I?`, `() -> unit?`, and `(T | E)?` do not mean optional inner values.
                if matches!(payload.kind(), TypeKind::Any(..) | TypeKind::Function(..))
                    || is_result(payload, &head)
                {
                    out.push('(');
                    owed += 2;
                    steps.extend([Step::Close(")?"), Step::Type(payload)]);
                } else {
                    owed += 1;
                    steps.extend([Step::Close("?"), Step::Type(payload)]);
                }
                continue;
            }
            TypeKind::Function(params, ret, modes) => {
                let param_slice = params.get();
                let mode_slice = modes.get();
                if let Some((&first, rest)) = param_slice.split_first() {
                    out.push('(');
                    if let Some((&first_mode, rest_modes)) = mode_slice.split_first() {
                        push_mode(out, first_mode);
                        steps.extend([
                            Step::Type(ret),
                            Step::Arrow,
                            Step::Close(")"),
                            Step::FnRest(rest, rest_modes),
                            Step::Type(first),
                        ]);
                    } else {
                        steps.extend([
                            Step::Type(ret),
                            Step::Arrow,
                            Step::Close(")"),
                            Step::FnRest(rest, &[]),
                            Step::Type(first),
                        ]);
                    }
                    owed += 1;
                } else {
                    out.push_str("() -> ");
                    steps.push(Step::Type(ret));
                }
                continue;
            }
            TypeKind::Assoc(base, interface, _, k) => {
                steps.extend([Step::Assoc(interface, k), Step::Type(base)]);
                continue;
            }
            // A variable that is still open is a hole, as an unbound parameter is.
            TypeKind::Infer(_) => {
                out.push('_');
                continue;
            }
            _ => {
                fmt::Write::write_fmt(out, format_args!("{ty}"))
                    .expect("writing to a `String` should not fail");
                continue;
            }
        };
        owed += push_args(out, &mut steps, args.get());
    }
    debug_assert_eq!(
        owed, 0,
        "all owed closers should be popped before returning"
    );
    cut
}

/// Writes the prefix for a parameter mode in a function type.
fn push_mode(out: &mut String, mode: ParamMode) {
    match mode {
        ParamMode::Plain => {}
        ParamMode::Mut => out.push_str("mut "),
        ParamMode::Move => out.push_str("move "),
    }
}

/// The success and the error type of `ty`, when it is the prelude's `Result`, which a program
/// writes `T | E`. The name `Result` is reserved, so no other enum has it.
fn result_parts<'n>(ty: Type, head: &impl Fn(Head) -> &'n str) -> Option<(Type, Type)> {
    match ty.kind() {
        TypeKind::Enum(id, args) if head(Head::Enum(id)) == "Result" => match args.get() {
            [ok, err] => Some((*ok, *err)),
            _ => None,
        },
        _ => None,
    }
}

/// The steps that write the result `ok | err`, the last first: a side that is a result or a
/// function type has parentheses.
fn result_steps<'a, 'n>(ok: Type, err: Type, head: &impl Fn(Head) -> &'n str) -> [Step<'a>; 3] {
    let side = |side: Type| {
        if is_result(side, head) || matches!(side.kind(), TypeKind::Function(..)) {
            Step::Paren(side)
        } else {
            Step::Type(side)
        }
    };
    [side(err), Step::Bar, side(ok)]
}

/// Whether `ty` is a result, which needs parentheses beside a `|` and before a `?`.
fn is_result<'n>(ty: Type, head: &impl Fn(Head) -> &'n str) -> bool {
    result_parts(ty, head).is_some()
}

/// Writes `<` for a nonempty `args` to `out`, and pushes `<a, b>` onto `steps` with `a` on top.
/// Returns the byte count of any closer pushed.
fn push_args<'a>(out: &mut String, steps: &mut Vec<Step<'a>>, args: &'a [Type]) -> usize {
    let [first, rest @ ..] = args else {
        return 0;
    };
    out.push('<');
    steps.extend([Step::Close(">"), Step::Rest(rest), Step::Type(*first)]);
    1
}

/// The kinds without a payload, at the indices of `Type`'s constants.
const SEEDS: [TypeKind; 15] = [
    TypeKind::Int(IntType::I64),
    TypeKind::Int(IntType::U8),
    TypeKind::Float(FloatType::F64),
    TypeKind::Bool,
    TypeKind::Char,
    TypeKind::String,
    TypeKind::Unit,
    TypeKind::Never,
    TypeKind::Int(IntType::I8),
    TypeKind::Int(IntType::I16),
    TypeKind::Int(IntType::I32),
    TypeKind::Int(IntType::U16),
    TypeKind::Int(IntType::U32),
    TypeKind::Int(IntType::U64),
    TypeKind::Float(FloatType::F32),
];

struct Interner {
    ids: FxHashMap<TypeKind, Type>,
    /// How many types are interned: the index of the next handle.
    len: usize,
}

/// Every type interned in this process. A kind holds only ids and handles, never a program's
/// names or fields, so one table serves every program the process checks.
static TYPES: LazyLock<Mutex<Interner>> = LazyLock::new(|| {
    Mutex::new(Interner {
        ids: SEEDS
            .into_iter()
            .zip(0..)
            .map(|(kind, i)| (kind, Type(i)))
            .collect(),
        len: SEEDS.len(),
    })
});

fn types() -> MutexGuard<'static, Interner> {
    // `intern` changes the table only after its last fallible step, so a poisoned lock still
    // guards a consistent table.
    TYPES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The slots in the first segment of `KINDS`; segment `s` holds `FIRST << s`.
const FIRST: usize = 64;

/// Segments for every `u32` handle: together they hold `FIRST * (2^SEGMENTS - 1)` kinds.
const SEGMENTS: usize = 27;

const _: () = assert!(
    FIRST * ((1 << SEGMENTS) - 1) > u32::MAX as usize,
    "the segments should hold a kind for every u32 handle"
);

/// A type's kind, what it names, and the type with leading `?` removed.
#[derive(Clone, Copy, Debug)]
struct Entry {
    kind: TypeKind,
    names: Names,
    without_optionals: Type,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    size_of::<Entry>() == 48,
    "Entry should stay 48 bytes on 64-bit targets"
);

/// The entry of each interned handle past `SEEDS`: its kind, what it names, and
/// `without_optionals`. `intern` sets a slot under the lock before it returns the handle, and
/// segments never move, so `entry` reads without the lock. `Type::kind` is the hottest read of
/// the checker and codegen.
static KINDS: [OnceLock<Box<[OnceLock<Entry>]>>; SEGMENTS] = [const { OnceLock::new() }; SEGMENTS];

/// The segment of `KINDS` that holds handle index `i`, and `i`'s slot in it.
fn slot(i: usize) -> (usize, usize) {
    let segment = (i / FIRST + 1).ilog2() as usize;
    (segment, i - FIRST * ((1 << segment) - 1))
}

impl Type {
    pub(crate) const I64: Type = Type(0);
    pub(crate) const U8: Type = Type(1);
    pub(crate) const F64: Type = Type(2);
    pub(crate) const BOOL: Type = Type(3);
    pub(crate) const CHAR: Type = Type(4);
    pub(crate) const STRING: Type = Type(5);
    pub(crate) const UNIT: Type = Type(6);
    pub(crate) const NEVER: Type = Type(7);
    pub(crate) const I8: Type = Type(8);
    pub(crate) const I16: Type = Type(9);
    pub(crate) const I32: Type = Type(10);
    pub(crate) const U16: Type = Type(11);
    pub(crate) const U32: Type = Type(12);
    pub(crate) const U64: Type = Type(13);
    pub(crate) const F32: Type = Type(14);

    pub(crate) fn intern(kind: TypeKind) -> Type {
        let mut types = types();
        if let Some(&ty) = types.ids.get(&kind) {
            return ty;
        }
        let ty =
            Type(u32::try_from(types.len).expect("a process should intern fewer than 2^32 types"));
        let (segment, at) = slot(types.len);
        let slots =
            KINDS[segment].get_or_init(|| (0..FIRST << segment).map(|_| OnceLock::new()).collect());
        let without_optionals = match kind {
            TypeKind::Optional(payload) => payload.without_optionals(),
            _ => ty,
        };
        slots[at]
            .set(Entry {
                kind,
                names: kind.names(),
                without_optionals,
            })
            .expect("only `intern` should set a slot, under the lock, at the next index");
        types.len += 1;
        types.ids.insert(kind, ty);
        ty
    }

    /// The integer width when this type is an integer type.
    pub(crate) fn int_type(self) -> Option<IntType> {
        if let TypeKind::Int(int) = self.kind() {
            Some(int)
        } else {
            None
        }
    }

    /// The floating-point width when this type is a float type.
    pub(crate) fn float_type(self) -> Option<FloatType> {
        if let TypeKind::Float(float) = self.kind() {
            Some(float)
        } else {
            None
        }
    }

    /// The numeric width when this type is an integer or float type.
    pub(crate) fn number_type(self) -> Option<NumberType> {
        if let TypeKind::Int(int) = self.kind() {
            Some(NumberType::Int(int))
        } else if let TypeKind::Float(float) = self.kind() {
            Some(NumberType::Float(float))
        } else {
            None
        }
    }

    /// Whether this type is any integer type.
    pub(crate) fn is_int(self) -> bool {
        self.int_type().is_some()
    }

    /// Whether this type is any floating-point type.
    pub(crate) fn is_float(self) -> bool {
        self.float_type().is_some()
    }

    /// Whether this type is any integer or floating-point type.
    pub(crate) fn is_number(self) -> bool {
        self.number_type().is_some()
    }

    /// The structure, read without the lock.
    pub(crate) fn kind(self) -> TypeKind {
        self.entry().kind
    }

    /// This type with leading `?` removed: `T` for `T`, `T?` and `T??`, and `[i64?]` for
    /// `[i64?]?`. A read of one entry.
    pub(crate) fn without_optionals(self) -> Type {
        self.entry().without_optionals
    }

    /// Whether the type names a type parameter, anywhere inside it.
    pub(crate) fn has_param(self) -> bool {
        self.names().has(FLAG_PARAM)
    }

    /// Whether the type names a hole (`HOLE_INDEX` or `REJECTED_INDEX`), anywhere inside it.
    pub(crate) fn holds_hole(self) -> bool {
        let names = self.names();
        names.has(FLAG_OPEN) || names.has(FLAG_REJECTED)
    }

    /// Returns the non-binding associated-type wildcard marker.
    pub(crate) fn assoc_wild() -> Type {
        static ASSOC_WILD: LazyLock<Type> =
            LazyLock::new(|| Type::intern(TypeKind::Param(Symbol::intern("_"), ASSOC_WILD_INDEX)));
        *ASSOC_WILD
    }

    /// Whether the type is the associated-type wildcard marker itself.
    pub(crate) fn is_assoc_wild(self) -> bool {
        matches!(self.kind(), TypeKind::Param(_, ASSOC_WILD_INDEX))
    }

    /// Whether the type holds the associated-type wildcard marker, anywhere inside it.
    pub(crate) fn holds_assoc_wild(self) -> bool {
        self.names().has(FLAG_ASSOC_WILD)
    }

    /// Whether the type holds an associated type, anywhere inside it.
    pub(crate) fn has_assoc(self) -> bool {
        self.names().has(FLAG_ASSOC)
    }

    /// Rebuilds `self` after applying `f` to each direct child type. Returns `self` unchanged when
    /// no child changes or when `self` has no children.
    pub(crate) fn map_children(self, mut f: impl FnMut(Type) -> Type) -> Type {
        self.map_children_dyn(&mut f)
    }

    fn map_children_dyn(self, f: &mut dyn FnMut(Type) -> Type) -> Type {
        let map_args = |args: TypeArgs, f: &mut dyn FnMut(Type) -> Type| -> TypeArgs {
            let slice = args.get();
            let mut changed: Option<Vec<Type>> = None;
            for (idx, &arg) in slice.iter().enumerate() {
                let next = f(arg);
                if let Some(out) = &mut changed {
                    out.push(next);
                } else if next != arg {
                    let mut out = Vec::with_capacity(slice.len());
                    out.extend_from_slice(&slice[..idx]);
                    out.push(next);
                    changed = Some(out);
                }
            }
            changed.map_or(args, |out| TypeArgs::intern(&out))
        };
        match self.kind() {
            TypeKind::Array(el) => {
                let next = f(el);
                if next == el { self } else { Type::array(next) }
            }
            TypeKind::Optional(inner) => {
                let next = f(inner);
                if next == inner {
                    self
                } else {
                    Type::optional(next)
                }
            }
            TypeKind::Struct(id, args) => {
                let next = map_args(args, f);
                if next == args {
                    self
                } else {
                    Type::intern(TypeKind::Struct(id, next))
                }
            }
            TypeKind::Enum(id, args) => {
                let next = map_args(args, f);
                if next == args {
                    self
                } else {
                    Type::intern(TypeKind::Enum(id, next))
                }
            }
            TypeKind::Any(id, args) => {
                let next = map_args(args, f);
                if next == args {
                    self
                } else {
                    Type::intern(TypeKind::Any(id, next))
                }
            }
            TypeKind::Function(params, ret, modes) => {
                let next_params = map_args(params, f);
                let next_ret = f(ret);
                if next_params == params && next_ret == ret {
                    self
                } else {
                    Type::intern(TypeKind::Function(next_params, next_ret, modes))
                }
            }
            TypeKind::Assoc(base, iface, args, k) => {
                let next_base = f(base);
                let next_args = map_args(args, f);
                if next_base == base && next_args == args {
                    self
                } else {
                    Type::intern(TypeKind::Assoc(next_base, iface, next_args, k))
                }
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Infer(_)
            | TypeKind::Param(..) => self,
        }
    }

    /// Whether the type holds an inference variable, anywhere inside it. A cache that outlives a
    /// function's table must not keep a key for which this is true: ids start at 0 in each table.
    pub(crate) fn holds_infer(self) -> bool {
        self.names().has(FLAG_INFER)
    }

    /// The least and the largest id of the inference variables in the type, or `None` when it
    /// holds none.
    pub(crate) fn infer_range(self) -> Option<(u32, u32)> {
        let names = self.names();
        names
            .has(FLAG_INFER)
            .then_some((names.infer_lo, names.infer_hi))
    }

    /// Whether the type is an optional, or holds one, other than under an associated type.
    pub(crate) fn holds_optional(self) -> bool {
        self.names().has(FLAG_OPTIONAL)
    }

    /// Whether the type is `target`, or holds it, other than under an associated type.
    /// Each distinct type is visited once.
    pub(crate) fn holds_enum(self, target: EnumId) -> bool {
        match self.kind() {
            TypeKind::Enum(id, _) if id == target => return true,
            _ if self.depth() == 0 => return false,
            _ => {}
        }
        let (mut found, mut seen, mut stack) = (false, FxHashSet::default(), Vec::new());
        self.walk_parts((false, true), &mut seen, &mut stack, &mut |kind| {
            if matches!(kind, TypeKind::Enum(id, _) if id == target) {
                found = true;
            }
        });
        found
    }

    /// Whether the type holds an `any` type, anywhere inside it.
    pub(crate) fn holds_any(self) -> bool {
        self.names().has(FLAG_ANY)
    }

    /// Each interface of an `any` type inside the type, also inside the arguments of another, once
    /// (`any I<i64>` and `any I<bool>` give `I` once). The walk reads each distinct type once,
    /// however many paths lead to it, and enters none that holds no `any` type.
    pub(crate) fn anys(self) -> Vec<InterfaceId> {
        if !self.holds_any() {
            return Vec::new();
        }
        let (mut found, mut seen, mut stack) = (Vec::new(), FxHashSet::default(), Vec::new());
        self.walk_parts((true, true), &mut seen, &mut stack, &mut |kind| {
            if let TypeKind::Any(interface, _) = kind
                && !found.contains(&interface)
            {
                found.push(interface);
            }
        });
        found
    }

    /// Visits every `StructId` and `EnumId` reached from `self`,
    /// unwrapping arrays and optionals and walking struct and enum type arguments. Each distinct
    /// type is visited once.
    pub(crate) fn for_each_value_holder(
        self,
        seen: &mut FxHashSet<Type>,
        stack: &mut Vec<Type>,
        f: &mut dyn FnMut(Head),
    ) {
        self.walk_parts((false, false), seen, stack, &mut |kind| {
            if let TypeKind::Struct(id, _) = kind {
                f(Head::Struct(id));
            } else if let TypeKind::Enum(id, _) = kind {
                f(Head::Enum(id));
            }
        });
    }

    /// Shared iterative descent over `self`: `any_only` skips subtrees without `any` and enters
    /// associated types; `all_non_assoc` enters `any` and function types too.
    fn walk_parts(
        self,
        (any_only, all_non_assoc): (bool, bool),
        seen: &mut FxHashSet<Type>,
        stack: &mut Vec<Type>,
        visit: &mut dyn FnMut(TypeKind),
    ) {
        seen.clear();
        stack.clear();
        stack.push(self);
        while let Some(ty) = stack.pop() {
            let Entry {
                kind,
                names,
                without_optionals,
            } = ty.entry();
            if (any_only && !names.has(FLAG_ANY)) || !seen.insert(ty) {
                continue;
            }
            match kind {
                TypeKind::Array(inner) => stack.push(inner),
                TypeKind::Optional(_) => stack.push(without_optionals),
                TypeKind::Assoc(base, _, args, _) if any_only => {
                    stack.push(base);
                    stack.extend(args.get());
                }
                TypeKind::Struct(_, args) | TypeKind::Enum(_, args) => {
                    visit(kind);
                    stack.extend(args.get());
                }
                TypeKind::Any(_, args) if all_non_assoc => {
                    visit(kind);
                    stack.extend(args.get());
                }
                TypeKind::Function(params, ret, _) if all_non_assoc => {
                    stack.push(ret);
                    stack.extend(params.get());
                }
                TypeKind::Function(..)
                | TypeKind::Assoc(..)
                | TypeKind::Any(..)
                | TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Infer(_)
                | TypeKind::Param(..) => {}
            }
        }
    }

    /// Whether this monomorphized type is move-only, walking through `Array`, `Optional`,
    /// structs, and enums without entering classes, `any`, or associated types.
    pub(crate) fn is_move_only(
        self,
        struct_move_only: impl Fn(StructId) -> bool,
        enum_move_only: impl Fn(EnumId) -> bool,
    ) -> bool {
        let mut found = false;
        self.for_each_value_holder(&mut FxHashSet::default(), &mut Vec::new(), &mut |head| {
            found |= match head {
                Head::Struct(id) => struct_move_only(id),
                Head::Enum(id) => enum_move_only(id),
                Head::Interface(_) | Head::Assoc(..) | Head::Array | Head::String => {
                    unreachable!("for_each_value_holder should yield only struct or enum heads")
                }
            };
        });
        found
    }

    fn names(self) -> Names {
        self.entry().names
    }

    fn entry(self) -> Entry {
        #[cfg(test)]
        READS.set(READS.get() + 1);
        let i = self.0 as usize;
        // A constant is read before anything is interned, so its kind is not in `KINDS`.
        if let Some(&kind) = SEEDS.get(i) {
            return Entry {
                kind,
                names: Names::default(),
                without_optionals: self,
            };
        }
        let (segment, at) = slot(i);
        *KINDS[segment]
            .get()
            .and_then(|slots| slots[at].get())
            .expect("`intern` should set a handle's slot before it returns the handle")
    }

    /// The type with each `Param(_, i)` replaced by `args[i]`. A type without a parameter comes
    /// back as it is. An optional is rebuilt with `Type::optional`, so it never flattens. Each
    /// distinct type inside this one is substituted once, however many paths lead to it.
    pub(crate) fn subst(self, args: &[Type]) -> Type {
        self.subst_budgeted(args, &mut None)
            .expect("unbounded substitution should not hit a budget")
    }

    /// `subst`, charging each substituted type and argument slot against `budget`.
    /// Returns `None` when `budget` runs out.
    pub(crate) fn subst_budgeted(
        self,
        args: &[Type],
        budget: &mut Option<&mut usize>,
    ) -> Option<Type> {
        let mut memo = LocalMemo {
            memo: FxHashMap::default(),
            budget: budget.as_deref_mut(),
            exhausted: false,
        };
        let done = self.subst_in(args, &mut memo);
        (!memo.exhausted).then_some(done)
    }

    /// `subst` for the list `with`, through `memo`, which the caller keeps from one call to the
    /// next: a type is substituted once for each list, whatever calls ask. `None` when the memo
    /// holds more than `limit` entries before the walk is done.
    pub(crate) fn subst_shared(
        self,
        with: TypeArgs,
        memo: &mut SharedMemo,
        limit: usize,
    ) -> Option<Type> {
        if !self.has_param() {
            return Some(self);
        }
        let mut shared = Shared { with, memo, limit };
        let done = self.subst_walk(with.get(), &mut shared);
        (!shared.over()).then_some(done)
    }

    /// `subst` for the list `with`, through `memo`, charging each substituted type and each
    /// argument slot against `budget`. Returns `(type, used)`, or `None` when `used > budget`.
    pub(crate) fn subst_shared_budgeted(
        self,
        with: TypeArgs,
        memo: &mut SharedMemo,
        budget: usize,
    ) -> Option<(Type, usize)> {
        if !self.has_param() {
            return Some((self, 0));
        }
        let mut budgeted = Budgeted {
            with,
            memo,
            used: 0,
            budget,
        };
        let done = self.subst_walk(with.get(), &mut budgeted);
        (!budgeted.over()).then_some((done, budgeted.used))
    }

    /// How many levels of types nest in the type: 0 for one with no part, such as `i64` and
    /// `Node`, and one more than its deepest part for another. A read of one entry.
    pub(crate) fn depth(self) -> u32 {
        self.names().depth
    }

    /// `subst`, and whether `self` holds an associated type, read with the one look at what the
    /// type names that `subst` takes. A caller that replaces the associated types of the result
    /// asks this, and not `has_assoc` of the result, which is a second look.
    pub(crate) fn subst_noting_assoc(self, args: &[Type]) -> (Type, bool) {
        let names = self.names();
        if !names.has(FLAG_PARAM) {
            return (self, names.has(FLAG_ASSOC));
        }
        (
            self.subst_walk(args, &mut FxHashMap::<Type, Type>::default()),
            names.has(FLAG_ASSOC),
        )
    }

    /// `subst`, with `memo` holding each type that the walk has already substituted.
    fn subst_in(self, args: &[Type], memo: &mut impl Memo) -> Type {
        if !self.has_param() {
            return self;
        }
        self.subst_walk(args, memo)
    }

    /// `subst_in` for a type that names a parameter.
    fn subst_walk(self, args: &[Type], memo: &mut impl Memo) -> Type {
        if memo.over() {
            return self;
        }
        if let Some(done) = memo.get(self) {
            return done;
        }
        memo.charge(1);
        if memo.over() {
            return self;
        }
        #[cfg(test)]
        {
            SUBSTITUTED.set(SUBSTITUTED.get() + 1);
            assert!(
                SUBSTITUTED.get() <= SUBSTITUTED_BUDGET.get(),
                "a substitution should stay within its budget of {} types",
                SUBSTITUTED_BUDGET.get()
            );
        }
        let done = ensure_stack(|| match self.kind() {
            TypeKind::Param(_, ASSOC_WILD_INDEX) => self,
            TypeKind::Param(_, i) => args[i as usize],
            TypeKind::Array(element) => Type::array(element.subst_in(args, memo)),
            TypeKind::Optional(payload) => Type::optional(payload.subst_in(args, memo)),
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (head, list) = nominal_of(self);
                intern_nominal(head, list.subst_in(args, memo))
            }
            TypeKind::Function(params, ret, modes) => Type::intern(TypeKind::Function(
                params.subst_in(args, memo),
                ret.subst_in(args, memo),
                modes,
            )),
            TypeKind::Assoc(base, interface, list, k) => Type::intern(TypeKind::Assoc(
                base.subst_in(args, memo),
                interface,
                list.subst_in(args, memo),
                k,
            )),
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Infer(_) => {
                unreachable!("only a kind with a child can name a parameter")
            }
        });
        if !memo.over() {
            memo.put(self, done);
        }
        done
    }

    /// `[element]`.
    pub(crate) fn array(element: Type) -> Type {
        Type::intern(TypeKind::Array(element))
    }

    /// `payload?`.
    pub(crate) fn optional(payload: Type) -> Type {
        Type::intern(TypeKind::Optional(payload))
    }

    /// `(params) -> ret` with the parameter modes in `modes`.
    pub(crate) fn function(params: &[Type], ret: Type, modes: &[ParamMode]) -> Type {
        debug_assert_eq!(
            params.len(),
            modes.len(),
            "function parameter types and modes should have the same length"
        );
        Type::intern(TypeKind::Function(
            TypeArgs::intern(params),
            ret,
            ModeList::intern(modes),
        ))
    }
}

/// As the kind, so a failing test names the type, not a table index.
impl fmt::Debug for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.kind(), f)
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn equal_structures_should_share_a_handle() {
        let a = Type::array(Type::optional(Type::I64));
        assert_eq!(a, Type::array(Type::optional(Type::I64)));
        assert_ne!(a, Type::optional(Type::array(Type::I64)));
        assert_ne!(Type::array(Type::I64), Type::array(Type::U8));
        assert_ne!(Type::optional(Type::I64), Type::optional(Type::U8));
        let s = |n| Type::intern(TypeKind::Struct(StructId(n), TypeArgs::NONE));
        assert_eq!(s(0), s(0));
        assert_ne!(s(0), s(1));
        assert_ne!(
            s(0),
            Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE))
        );
        assert_eq!(a.kind(), TypeKind::Array(Type::optional(Type::I64)));
    }

    #[test]
    fn type_args_should_be_interned_lists() {
        let pair = TypeArgs::intern(&[Type::I64, Type::STRING]);
        assert_eq!(pair, TypeArgs::intern(&[Type::I64, Type::STRING]));
        assert_ne!(pair, TypeArgs::intern(&[Type::STRING, Type::I64]));
        assert_eq!(TypeArgs::intern(&[]), TypeArgs::NONE);
        assert_eq!(pair.get(), &[Type::I64, Type::STRING]);
        let one = TypeArgs::intern(&[Type::I64]);
        assert_ne!(one, TypeArgs::NONE);
        assert_eq!(one.get(), &[Type::I64]);
        // Kept so that a failing test's message names the types, not a table index.
        assert_eq!(format!("{pair:?}"), "[Int(I64), String]");
        let stack = |args| Type::intern(TypeKind::Struct(StructId(0), args));
        assert_ne!(stack(pair), stack(TypeArgs::NONE));
    }

    /// `t_0 = leaf` and `t_{i+1} = P<t_i, t_i>` over one struct `P`: `depth + 1` interned types
    /// whose text, written whole, doubles at each level.
    fn doubled(leaf: Type, depth: usize) -> Type {
        (0..depth).fold(leaf, |t, _| {
            Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&[t, t])))
        })
    }

    /// The text of `ty`, each struct named `P`, and whether it was cut.
    fn text(ty: Type) -> (String, bool) {
        let mut out = String::new();
        let cut = write_type(&mut out, ty, |_| "P");
        (out, cut)
    }

    fn count(text: &str, c: char) -> usize {
        text.chars().filter(|&x| x == c).count()
    }

    #[test]
    fn type_text_should_be_cut_at_the_limit() {
        let whole = "P<P<P<i64, i64>, P<i64, i64>>, P<P<i64, i64>, P<i64, i64>>>";
        assert_eq!(text(doubled(Type::I64, 3)), (whole.to_string(), false));
        // Written whole, `t_40` has 2^40 leaves.
        let (long, cut) = text(doubled(Type::I64, 40));
        assert!(cut, "{long}");
        assert!(long.len() <= NAME_LIMIT + 64, "{long}");
        assert!(long.contains("..."), "{long}");
        assert_eq!(count(&long, '<'), count(&long, '>'), "{long}");
        let (optional, cut) = text(Type::array(Type::optional(doubled(Type::I64, 40))));
        assert!(cut && optional.ends_with(">?]"), "{optional}");
        let nested = |depth| (0..depth).fold(Type::I64, |t, _| Type::array(t));
        let (deep, cut) = text(nested(300));
        assert!(cut, "{deep}");
        assert_eq!(count(&deep, '['), count(&deep, ']'), "{deep}");
        assert!(deep.len() <= 2 * NAME_LIMIT + 3, "{deep}");
        // 257 bytes, past the limit only by its closers.
        let (closed, cut) = text(nested(127));
        assert_eq!(closed.len(), 257, "{closed}");
        assert!(!cut && !closed.contains("..."), "{closed}");
    }

    /// A cut elides only what has not begun, so a name that is cut inside the type before an
    /// associated type's name keeps that name: the text names an associated type, and not a class.
    /// The names are all `P` here, except where a case says so.
    #[test]
    fn type_text_should_keep_the_associated_type_name_when_the_base_is_cut() {
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let (cut_inside, cut) = text(item(doubled(Type::I64, 40)));
        assert!(cut && cut_inside.contains("..."), "{cut_inside}");
        assert!(cut_inside.ends_with(">.P"), "{cut_inside}");
        assert_eq!(
            count(&cut_inside, '<'),
            count(&cut_inside, '>'),
            "{cut_inside}"
        );
        // The name after the closers of an array and an optional, outermost last.
        let (wrapped, _) = text(Type::array(item(item(Type::optional(doubled(
            Type::I64,
            40,
        ))))));
        assert!(wrapped.ends_with("?.P.P]"), "{wrapped}");
        // A chain of them is begun when its base is written, so it is written whole.
        let chain = (0..200).fold(item(Type::I64), |t, _| item(t));
        let (chain, cut) = text(chain);
        assert!(!cut && chain.rsplit('.').next() == Some("P"), "{chain}");
        // The base ends exactly at the limit, before its name, inside an array: the cut is at the
        // step of the name, which is not elided.
        let long = "x".repeat(NAME_LIMIT - 1);
        let named = |ty| {
            let mut out = String::new();
            let cut = write_type(&mut out, ty, |head| match head {
                Head::Struct(_) => &long,
                Head::Assoc(_, k) => ["B", "C"][k as usize],
                Head::Enum(_) | Head::Interface(_) | Head::Array | Head::String => {
                    unreachable!("the type holds no enum and no interface")
                }
            });
            (out, cut)
        };
        let base = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let assoc =
            |base, k| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, k));
        let (text, cut) = named(Type::array(assoc(base, 0)));
        assert!(!cut && text == format!("[{long}.B]"), "{text}");
        // The name `.C` of the outer associated type stands before the first closer, and stays.
        let (text, cut) = named(Type::array(assoc(assoc(base, 0), 1)));
        assert!(!cut && text == format!("[{long}.B.C]"), "{text}");
    }

    /// A list of 100,000 arguments, cut after a few dozen of them.
    #[test]
    fn steps_held_should_stay_within_the_text_when_a_list_is_wide() {
        let wide = TypeArgs::intern(&vec![Type::I64; 100_000]);
        HELD.set(0);
        let (text, cut) = text(Type::intern(TypeKind::Struct(StructId(0), wide)));
        assert!(cut && text.len() <= NAME_LIMIT + 64, "{text}");
        assert!(HELD.get() <= text.len(), "{} steps for {text}", HELD.get());
    }

    #[test]
    fn seed_kinds_should_name_no_parameter() {
        for kind in SEEDS {
            assert!(!kind.names().has(FLAG_PARAM), "{kind:?}");
        }
    }

    /// `t_20` has 21 distinct types but 2^20 paths to its leaf.
    #[test]
    fn subst_should_visit_each_shared_type_once() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        SUBSTITUTED.set(0);
        assert_eq!(
            doubled(param, 20).subst(&[Type::I64]),
            doubled(Type::I64, 20)
        );
        assert!(SUBSTITUTED.get() <= 2 * 21, "{} visits", SUBSTITUTED.get());
    }

    /// An optional is found inside an array and the arguments of a class, an enum and an `any`
    /// type, and nowhere else: not under an associated type, and not in a type parameter.
    #[test]
    fn holds_optional_should_find_an_optional_outside_an_associated_type() {
        let optional = Type::optional(Type::I64);
        let args = |ty| TypeArgs::intern(&[ty]);
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let assoc = |base, args| Type::intern(TypeKind::Assoc(base, InterfaceId(0), args, 0));
        let s = |ty| Type::intern(TypeKind::Struct(StructId(0), args(ty)));
        for (name, ty, want) in [
            ("i64", Type::I64, false),
            ("i64?", optional, true),
            ("[i64?]", Type::array(optional), true),
            ("[i64]", Type::array(Type::I64), false),
            ("struct of i64?", s(optional), true),
            ("struct of i64", s(Type::I64), false),
            (
                "enum of i64?",
                Type::intern(TypeKind::Enum(EnumId(0), args(optional))),
                true,
            ),
            ("param", param, false),
            ("assoc over i64?", assoc(optional, TypeArgs::NONE), false),
            (
                "assoc with i64? arguments",
                assoc(param, args(optional)),
                false,
            ),
            (
                "any of i64?",
                Type::intern(TypeKind::Any(InterfaceId(0), args(optional))),
                true,
            ),
        ] {
            assert_eq!(ty.holds_optional(), want, "{name}");
        }
    }

    /// `t_20` has 21 distinct types but 2^20 paths to its leaf. A walk of it reads many entries; a
    /// flag read reads one.
    #[test]
    fn flag_queries_should_read_one_entry_whatever_the_depth_of_a_type() {
        let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
        let rejected = Type::intern(TypeKind::Param(Symbol::intern("_"), REJECTED_INDEX));
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let mixed = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[hole, Type::array(rejected)]),
        ));
        NAMED.set(0);
        let (holed, rejected, named, plain) = (
            doubled(hole, 20),
            doubled(rejected, 20),
            doubled(Type::optional(param), 20),
            doubled(Type::I64, 20),
        );
        assert!(NAMED.get() <= 4 * 21, "{} kinds looked at", NAMED.get());
        let reads = |query: fn(Type) -> bool, ty: Type| {
            READS.set(0);
            let answer = query(ty);
            (answer, READS.get())
        };
        for (ty, hole, param, optional) in [
            (holed, true, true, false),
            (rejected, true, true, false),
            (mixed, true, true, false),
            (named, false, true, true),
            (plain, false, false, false),
        ] {
            assert_eq!(reads(Type::holds_hole, ty), (hole, 1));
            assert_eq!(reads(Type::has_param, ty), (param, 1));
            assert_eq!(reads(Type::holds_optional, ty), (optional, 1));
        }
        // A walk of `t_20` for its depth would read the entries of every part.
        for (ty, depth) in [
            (holed, 20),
            (rejected, 20),
            (named, 21),
            (plain, 20),
            (mixed, 2),
        ] {
            READS.set(0);
            assert_eq!((ty.depth(), READS.get()), (depth, 1));
        }
    }

    /// `t_n` has `n + 1` distinct types but 2^n paths to its `any` leaf. The reads for 20, 40 and
    /// 60 levels grow in a line, and a type with no `any` type costs one read.
    #[test]
    fn anys_should_read_each_shared_type_once() {
        let any = Type::intern(TypeKind::Any(InterfaceId(3), TypeArgs::NONE));
        let reads = |depth| {
            let ty = doubled(any, depth);
            READS.set(0);
            assert_eq!(ty.anys(), [InterfaceId(3)], "depth {depth}");
            READS.get()
        };
        crate::mir::tests::assert_near_linear(reads(20), reads(40), reads(60));
        let plain = doubled(Type::I64, 20);
        READS.set(0);
        assert_eq!(plain.anys(), []);
        assert_eq!(READS.get(), 1);
    }

    #[test]
    fn holds_hidden_name_should_read_each_shared_type_once() {
        let hidden_id = StructId(9);
        let is_hidden = |id: StructId| id == hidden_id;
        let hidden = Type::intern(TypeKind::Struct(hidden_id, TypeArgs::NONE));
        let reads = |leaf, depth, want| {
            let ty = doubled(leaf, depth);
            READS.set(0);
            assert_eq!(holds_hidden_name(ty, &is_hidden), want, "depth {depth}");
            READS.get()
        };
        crate::mir::tests::assert_near_linear(
            reads(Type::I64, 20, false),
            reads(Type::I64, 40, false),
            reads(Type::I64, 60, false),
        );
        assert!(holds_hidden_name(doubled(hidden, 20), &is_hidden));
    }

    /// One interface in two `any` types of one type is found once.
    #[test]
    fn anys_should_give_an_interface_once() {
        let any = |args| Type::intern(TypeKind::Any(InterfaceId(7), TypeArgs::intern(&[args])));
        let pair = TypeArgs::intern(&[any(Type::I64), any(Type::BOOL)]);
        let s = Type::intern(TypeKind::Struct(StructId(0), pair));
        assert_eq!(s.anys(), [InterfaceId(7)]);
    }

    /// An `any` type is found inside arrays, optionals, structs, enums, `any` types and
    /// associated types. It is found nowhere else.
    #[test]
    fn anys_should_find_each_interface_inside_a_type() {
        let any = |i, args| Type::intern(TypeKind::Any(InterfaceId(i), args));
        let inner = any(1, TypeArgs::NONE);
        let outer = any(2, TypeArgs::intern(&[Type::optional(inner)]));
        let s = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&[outer])));
        let assoc = Type::intern(TypeKind::Assoc(
            Type::intern(TypeKind::Enum(
                EnumId(0),
                TypeArgs::intern(&[any(4, TypeArgs::NONE)]),
            )),
            InterfaceId(5),
            TypeArgs::intern(&[any(6, TypeArgs::NONE)]),
            0,
        ));
        let mut found = Type::array(s).anys();
        found.sort_unstable_by_key(|i| i.0);
        assert_eq!(found, [InterfaceId(1), InterfaceId(2)]);
        assert!(Type::array(s).holds_any());
        let mut found = assoc.anys();
        found.sort_unstable_by_key(|i| i.0);
        assert_eq!(found, [InterfaceId(4), InterfaceId(6)]);
        assert!(assoc.holds_any());
        let plain = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[Type::I64]),
        ));
        assert!(!plain.holds_any() && plain.anys().is_empty());
    }

    /// A type with no part is 0 levels deep, and each array, optional, type argument list and
    /// associated type adds one over its deepest part.
    #[test]
    fn depth_should_count_the_levels_of_a_type() {
        let class =
            |args: &[Type]| Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(args)));
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        for (ty, depth) in [
            (Type::I64, 0),
            (param, 0),
            (class(&[]), 0),
            (Type::array(Type::I64), 1),
            (Type::optional(Type::array(Type::I64)), 2),
            (class(&[Type::I64]), 1),
            (class(&[Type::I64, Type::array(param)]), 2),
            (Type::array(class(&[class(&[])])), 2),
            (item(param), 1),
            (Type::array(item(item(param))), 3),
        ] {
            assert_eq!(ty.depth(), depth, "{ty:?}");
        }
    }

    /// The memo that the caller owns holds a type once for each list of arguments, so a second
    /// substitution of the same list visits nothing, and another list is substituted afresh. A
    /// walk that passes the limit gives `None` and keeps nothing it computed after the limit.
    #[test]
    fn shared_subst_should_substitute_once_for_each_list_of_arguments() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let ty = doubled(param, 5);
        let (ints, strings) = (
            TypeArgs::intern(&[Type::I64]),
            TypeArgs::intern(&[Type::STRING]),
        );
        let mut memo = SharedMemo::default();
        SUBSTITUTED.set(0);
        assert_eq!(
            ty.subst_shared(ints, &mut memo, usize::MAX),
            Some(doubled(Type::I64, 5))
        );
        let first = SUBSTITUTED.get();
        assert_eq!(first, 6, "one visit for each of the 6 distinct types");
        assert_eq!(
            ty.subst_shared(ints, &mut memo, usize::MAX),
            Some(doubled(Type::I64, 5))
        );
        assert_eq!(
            SUBSTITUTED.get(),
            first,
            "the second use should read the memo"
        );
        assert_eq!(
            ty.subst_shared(strings, &mut memo, usize::MAX),
            Some(doubled(Type::STRING, 5))
        );
        assert_eq!(SUBSTITUTED.get(), 2 * first);
        // 12 entries so far: a limit of 15 lets 3 more in, and the walk of 6 types passes it.
        let atoms = TypeArgs::intern(&[Type::BOOL]);
        assert_eq!(ty.subst_shared(atoms, &mut memo, 15), None);
        assert_eq!(
            memo.len(),
            16,
            "the walk stops at the first entry past the limit"
        );
        // Nothing that the cut walk computed after the limit is kept: it is no type.
        assert_eq!(
            ty.subst_shared(atoms, &mut memo, usize::MAX),
            Some(doubled(Type::BOOL, 5))
        );
    }

    #[test]
    fn a_shared_substitution_should_fit_a_limit_of_exactly_its_entries() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let ty = doubled(param, 5);
        let ints = TypeArgs::intern(&[Type::I64]);
        // The walk adds one entry for each of the 6 distinct types.
        assert_eq!(
            ty.subst_shared(ints, &mut SharedMemo::default(), 6),
            Some(doubled(Type::I64, 5))
        );
        assert_eq!(ty.subst_shared(ints, &mut SharedMemo::default(), 5), None);
    }

    #[test]
    fn subst_should_replace_each_param_by_index() {
        let t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let u = Type::intern(TypeKind::Param(Symbol::intern("U"), 1));
        let class =
            |args: &[Type]| Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(args)));
        let ty = Type::array(class(&[Type::optional(u), t]));
        let args = [Type::STRING, Type::array(Type::I64)];
        assert_eq!(
            ty.subst(&args),
            Type::array(class(&[
                Type::optional(Type::array(Type::I64)),
                Type::STRING
            ]))
        );
        assert!(ty.has_param());
        assert!(!ty.subst(&args).has_param());
        let tree = |args: &[Type]| Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::intern(args)));
        assert_eq!(tree(&[u]).subst(&args), tree(&[Type::array(Type::I64)]));
        assert_eq!(Type::BOOL.subst(&args), Type::BOOL);
    }

    #[test]
    fn constants_should_be_their_kinds() {
        // GIVEN the built-in type constants and their expected TypeKind values
        // WHEN each kind is interned and read back
        // THEN each constant round-trips with its exact kind
        for (ty, kind) in [
            (Type::I64, TypeKind::Int(IntType::I64)),
            (Type::U8, TypeKind::Int(IntType::U8)),
            (Type::F64, TypeKind::Float(FloatType::F64)),
            (Type::I8, TypeKind::Int(IntType::I8)),
            (Type::I16, TypeKind::Int(IntType::I16)),
            (Type::I32, TypeKind::Int(IntType::I32)),
            (Type::U16, TypeKind::Int(IntType::U16)),
            (Type::U32, TypeKind::Int(IntType::U32)),
            (Type::U64, TypeKind::Int(IntType::U64)),
            (Type::F32, TypeKind::Float(FloatType::F32)),
            (Type::BOOL, TypeKind::Bool),
            (Type::CHAR, TypeKind::Char),
            (Type::STRING, TypeKind::String),
            (Type::UNIT, TypeKind::Unit),
            (Type::NEVER, TypeKind::Never),
        ] {
            assert_eq!(Type::intern(kind), ty, "{kind:?}");
            assert_eq!(ty.kind(), kind, "{kind:?}");
        }
    }

    #[test]
    fn slots_fill_each_segment_in_order() {
        assert_eq!(slot(0), (0, 0));
        assert_eq!(slot(FIRST - 1), (0, FIRST - 1));
        assert_eq!(slot(FIRST), (1, 0));
        assert_eq!(slot(3 * FIRST - 1), (1, 2 * FIRST - 1));
        assert_eq!(slot(3 * FIRST), (2, 0));
        let last = slot(u32::MAX as usize);
        assert!(last.0 < SEGMENTS && last.1 < FIRST << last.0, "{last:?}");
    }

    #[test]
    fn threads_should_share_handles() {
        // Thread k interns the 64 structures starting at k * 8, so a per-thread table, which
        // numbers them in its own order, gives each thread different handles.
        let build = |k: usize| {
            let mut handles = vec![None; 64];
            for i in 0..64 {
                let n = (k * 8 + i) % 64;
                handles[n] = Some(Type::array(Type::intern(TypeKind::Struct(
                    StructId(1000 + n),
                    TypeArgs::NONE,
                ))));
            }
            // Another thread may have interned a handle first, so this reads its kind unlocked.
            for (n, ty) in handles.iter().enumerate() {
                let s = Type::intern(TypeKind::Struct(StructId(1000 + n), TypeArgs::NONE));
                assert_eq!(ty.map(Type::kind), Some(TypeKind::Array(s)));
            }
            handles
        };
        let threads: Vec<_> = (1..8)
            .map(|k| std::thread::spawn(move || build(k)))
            .collect();
        let first = build(0);
        for t in threads {
            assert_eq!(
                t.join().expect("an interning thread should not panic"),
                first
            );
        }
    }

    /// An associated type names the parameters of its base and its arguments, holds an associated
    /// type, and is written `S.Item`, also inside the types that hold it.
    #[test]
    fn an_associated_type_should_substitute_and_write_as_a_member() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("S"), 0));
        let item = |base, args| Type::intern(TypeKind::Assoc(base, InterfaceId(2), args, 1));
        let ty = item(param, TypeArgs::NONE);
        assert!(ty.has_param() && ty.has_assoc());
        assert!(!Type::I64.has_assoc() && !param.has_assoc());
        assert!(!Type::array(Type::optional(param)).has_assoc());
        assert!(Type::array(Type::optional(ty)).has_assoc());
        // The arguments of the interface count too.
        let with_arg = item(Type::I64, TypeArgs::intern(&[param]));
        assert!(with_arg.has_param() && with_arg.has_assoc());
        assert!(TypeArgs::intern(&[Type::I64, ty]).has_assoc());
        assert!(!TypeArgs::intern(&[Type::I64, param]).has_assoc());
        // Substituting the base keeps the associated type, which normalizing replaces later.
        let class = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let substituted = ty.subst(&[class]);
        assert_eq!(substituted, item(class, TypeArgs::NONE));
        assert!(!substituted.has_param() && substituted.has_assoc());
        assert_eq!(ty.subst_noting_assoc(&[class]), (substituted, true));
        assert_eq!(Type::I64.subst_noting_assoc(&[class]), (Type::I64, false));
        assert_eq!(param.subst_noting_assoc(&[class]), (class, false));
        // `S.Item`, and `S.Item.Item`, with the name of the associated type from the head.
        let named = |ty| {
            let mut out = String::new();
            let cut = write_type(&mut out, ty, |_| "Item");
            (out, cut)
        };
        assert_eq!(named(ty), ("S.Item".to_string(), false));
        assert_eq!(
            named(Type::array(Type::optional(item(ty, TypeArgs::NONE)))),
            ("[S.Item.Item?]".to_string(), false)
        );
        // A chain of them is begun when its base is written, and a type that has begun gets its
        // end: no link is elided, so the text is as long as the whole type (`S` and 201 `.Item`),
        // and no more, and it is not cut.
        let mut deep = ty;
        for _ in 0..200 {
            deep = item(deep, TypeArgs::NONE);
        }
        let (text, cut) = named(deep);
        assert!(!cut && text.starts_with("S.Item.Item"), "{text}");
        assert!(
            text.rsplit('.').next() == Some("Item") && text.len() == 1 + 201 * ".Item".len(),
            "{text}"
        );
    }

    /// A deeply nested type substitutes on a 64 KiB stack without stack overflow.
    #[test]
    fn subst_walk_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `subst_walk`, 449 levels abort on this stack and 448 pass:
        // 4,500 levels give about ten times the abort depth.
        let levels = 4_500;
        let result = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
                let mut ty = param;
                let mut want = Type::I64;
                for _ in 0..levels {
                    ty = Type::array(ty);
                    want = Type::array(want);
                }
                (ty.subst(&[Type::I64]), want)
            })
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(result.0, result.1);
    }

    #[test]
    fn write_args_with_should_paste_fitting_whole_names_and_fall_through_on_overflow() {
        let leaf = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let wrapped = doubled(leaf, 4);
        let mut whole_wrapped = String::new();
        assert!(!write_type(&mut whole_wrapped, wrapped, |_| "P"));
        assert!(whole_wrapped.len() < NAME_LIMIT);

        // Exact boundary: `prefix` + `<` + `whole_wrapped` + `>` reaches `NAME_LIMIT` without
        // descending.
        let prefix = "X".repeat(NAME_LIMIT - 2 - whole_wrapped.len());
        let mut out = prefix.clone();
        WRITE_STEPS.set(0);
        let cut = write_args_with(
            &mut out,
            &[wrapped],
            |_| "P",
            |ty| (ty == wrapped).then_some((whole_wrapped.as_str(), false)),
        );
        assert!(!cut);
        assert_eq!(out, format!("{prefix}<{whole_wrapped}>"));
        assert_eq!(WRITE_STEPS.get(), 3);

        // One byte over `NAME_LIMIT`: falls through and walks `wrapped` just like `write_args`.
        let mut over = format!("Y{prefix}");
        let mut plain = over.clone();
        WRITE_STEPS.set(0);
        let cut_with = write_args_with(
            &mut over,
            &[wrapped],
            |_| "P",
            |ty| (ty == wrapped).then_some((whole_wrapped.as_str(), false)),
        );
        let steps_over = WRITE_STEPS.get();
        let cut_plain = write_args(&mut plain, &[wrapped], |_| "P");
        assert_eq!((cut_with, over), (cut_plain, plain));
        assert!(steps_over > 3, "{steps_over} steps");

        // Cut cached child: writes `head<...>` and returns `true`.
        let mut cut_out = String::from("C");
        WRITE_STEPS.set(0);
        let cut = write_args_with(
            &mut cut_out,
            &[wrapped],
            |_| "P",
            |ty| (ty == wrapped).then_some(("P", true)),
        );
        assert!(cut);
        assert_eq!(cut_out, "C<P<...>>");
        assert_eq!(WRITE_STEPS.get(), 3);
    }

    #[test]
    fn nested_optionals_should_cut_at_the_limit_with_bounded_steps() {
        let nested_opt = |depth| (0..depth).fold(Type::I64, |t, _| Type::optional(t));
        HELD.set(0);
        WRITE_STEPS.set(0);
        let (deep, cut) = text(nested_opt(10_000));
        assert!(cut, "{deep}");
        assert_eq!(deep, format!("...{}", "?".repeat(NAME_LIMIT)));
        assert!(HELD.get() <= NAME_LIMIT + 4, "{} held", HELD.get());
        assert!(
            WRITE_STEPS.get() <= 2 * NAME_LIMIT + 4,
            "{} steps",
            WRITE_STEPS.get()
        );

        let (uncut, cut) = text(nested_opt(NAME_LIMIT - 1));
        assert!(!cut, "{uncut}");
        assert_eq!(uncut, format!("i64{}", "?".repeat(NAME_LIMIT - 1)));
        let (at_limit, cut) = text(nested_opt(NAME_LIMIT));
        assert!(cut, "{at_limit}");
        assert_eq!(at_limit, format!("...{}", "?".repeat(NAME_LIMIT)));

        let class = |arg| Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&[arg])));
        let (uncut, cut) = text(class(nested_opt(NAME_LIMIT - 4)));
        assert!(!cut, "{uncut}");
        assert_eq!(uncut, format!("P<i64{}>", "?".repeat(NAME_LIMIT - 4)));
        let (at_limit, cut) = text(class(nested_opt(NAME_LIMIT - 3)));
        assert!(cut, "{at_limit}");
        assert_eq!(at_limit, format!("P<...{}>", "?".repeat(NAME_LIMIT - 3)));

        let args_text = |arg| {
            let mut out = String::from("f");
            let cut = write_args(&mut out, &[arg], |_| "P");
            (out, cut)
        };
        let (uncut, cut) = args_text(nested_opt(NAME_LIMIT - 4));
        assert!(!cut, "{uncut}");
        assert_eq!(uncut, format!("f<i64{}>", "?".repeat(NAME_LIMIT - 4)));
        let (at_limit, cut) = args_text(nested_opt(NAME_LIMIT - 3));
        assert!(cut, "{at_limit}");
        assert_eq!(at_limit, format!("f<...{}>", "?".repeat(NAME_LIMIT - 3)));

        let any_i = Type::intern(TypeKind::Any(InterfaceId(0), TypeArgs::NONE));
        let opt_any = Type::optional(any_i);
        let wrap_opt = |base, depth| (0..depth).fold(base, |t, _| Type::optional(t));
        let named_any = |ty| {
            let mut out = String::new();
            let cut = write_type(&mut out, ty, |_| "I");
            (out, cut)
        };
        let (uncut, cut) = named_any(wrap_opt(opt_any, NAME_LIMIT - 4));
        assert!(!cut, "{uncut}");
        assert_eq!(uncut, format!("(any I)?{}", "?".repeat(NAME_LIMIT - 4)));
        let (at_limit, cut) = named_any(wrap_opt(opt_any, NAME_LIMIT - 3));
        assert!(cut, "{at_limit}");
        assert_eq!(at_limit, format!("(...)?{}", "?".repeat(NAME_LIMIT - 3)));
    }

    #[test]
    fn popped_closers_should_not_count_toward_later_arguments() {
        let nested_opt = (0..130).fold(Type::I64, |t, _| Type::optional(t));
        let pair = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[nested_opt, Type::I64]),
        ));
        let (got, cut) = text(pair);
        assert!(!cut, "{got}");
        assert_eq!(got, format!("P<i64{}, i64>", "?".repeat(130)));
    }

    #[test]
    fn write_args_with_should_not_paste_past_limit_when_closers_are_owed() {
        let leaf = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let wrapped = doubled(leaf, 4);
        let mut whole_wrapped = String::new();
        assert!(!write_type(&mut whole_wrapped, wrapped, |_| "P"));
        assert!(2 + whole_wrapped.len() <= NAME_LIMIT);

        // `out` starts as `"C"` (`"C<"` is 2 bytes), and `owed` is `1 + k` (`>` and `k` `?`s).
        let k = NAME_LIMIT - 3 - whole_wrapped.len();
        assert!(3 + k < NAME_LIMIT);
        let fit_ty = (0..k).fold(wrapped, |t, _| Type::optional(t));
        let mut fitted = String::from("C");
        WRITE_STEPS.set(0);
        let cut_fit = write_args_with(
            &mut fitted,
            &[fit_ty],
            |_| "P",
            |ty| (ty == wrapped).then_some((whole_wrapped.as_str(), false)),
        );
        assert!(!cut_fit);
        assert_eq!(fitted, format!("C<{whole_wrapped}{}>", "?".repeat(k)));
        assert_eq!(fitted.len(), NAME_LIMIT);
        assert_eq!(WRITE_STEPS.get(), 2 * k + 3);

        let over_ty = Type::optional(fit_ty);
        let mut over = String::from("C");
        let mut plain = String::from("C");
        WRITE_STEPS.set(0);
        let cut_with = write_args_with(
            &mut over,
            &[over_ty],
            |_| "P",
            |ty| (ty == wrapped).then_some((whole_wrapped.as_str(), false)),
        );
        let over_steps = WRITE_STEPS.get();
        let cut_plain = write_args(&mut plain, &[over_ty], |_| "P");
        assert!(cut_with);
        assert_eq!((cut_with, over), (cut_plain, plain));
        assert!(over_steps > 2 * (k + 1) + 3, "{over_steps} steps");
    }

    #[test]
    fn without_optionals_should_read_one_entry_at_any_depth() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let bases = [
            ("i64", Type::I64),
            ("u8", Type::U8),
            ("f64", Type::F64),
            ("bool", Type::BOOL),
            ("char", Type::CHAR),
            ("string", Type::STRING),
            ("unit", Type::UNIT),
            ("never", Type::NEVER),
            (
                "struct",
                Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE)),
            ),
            (
                "enum",
                Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE)),
            ),
            ("param", param),
            ("array", Type::array(Type::I64)),
            (
                "assoc",
                Type::intern(TypeKind::Assoc(param, InterfaceId(0), TypeArgs::NONE, 0)),
            ),
            (
                "any",
                Type::intern(TypeKind::Any(InterfaceId(0), TypeArgs::NONE)),
            ),
        ];
        for (name, base) in bases {
            for depth in [0, 1, 2, 1_000] {
                let ty = (0..depth).fold(base, |t, _| Type::optional(t));
                READS.set(0);
                assert_eq!(
                    (ty.without_optionals(), READS.get()),
                    (base, 1),
                    "{name} depth {depth}"
                );
            }
        }
    }

    #[test]
    fn anys_should_skip_optional_layers_in_constant_reads() {
        let any = Type::intern(TypeKind::Any(InterfaceId(3), TypeArgs::NONE));
        let deep = (0..1_000).fold(any, |t, _| Type::optional(t));
        READS.set(0);
        assert_eq!(deep.anys(), [InterfaceId(3)]);
        assert_eq!(READS.get(), 3, "(any I)?^1000");

        let wrapped = Type::array(deep);
        READS.set(0);
        assert_eq!(wrapped.anys(), [InterfaceId(3)]);
        assert_eq!(READS.get(), 4, "[(any I)?^1000]");
    }

    #[test]
    fn subst_shared_budgeted_should_charge_wide_type_args_and_reuse_memo() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let wide_args = TypeArgs::intern(&[param; 16]);
        let wide_any = Type::intern(TypeKind::Any(InterfaceId(0), wide_args));
        let with = TypeArgs::intern(&[Type::I64]);
        let expected = Type::intern(TypeKind::Any(
            InterfaceId(0),
            TypeArgs::intern(&[Type::I64; 16]),
        ));

        let mut memo = SharedMemo::default();
        assert_eq!(
            Type::I64.subst_shared_budgeted(with, &mut memo, 0),
            Some((Type::I64, 0))
        );

        // 1 outer `Any` + 16 argument slots + 1 first `T` = 18 units.
        let mut tight = SharedMemo::default();
        assert_eq!(wide_any.subst_shared_budgeted(with, &mut tight, 17), None);

        let mut exact = SharedMemo::default();
        assert_eq!(
            wide_any.subst_shared_budgeted(with, &mut exact, 18),
            Some((expected, 18))
        );
        // Memo hit charges zero additional units.
        assert_eq!(
            wide_any.subst_shared_budgeted(with, &mut exact, 0),
            Some((expected, 0))
        );
    }

    #[test]
    fn subst_budgeted_should_enforce_exact_boundaries_and_charge_wide_args() {
        let param = Type::intern(TypeKind::Param(Symbol::intern("A"), 0));
        let wide_args = TypeArgs::intern(&[param; 10]);
        let wide_struct = Type::intern(TypeKind::Struct(StructId(0), wide_args));
        let expected_args = TypeArgs::intern(&[Type::I64; 10]);
        let expected_struct = Type::intern(TypeKind::Struct(StructId(0), expected_args));

        let mut zero = 0;
        assert_eq!(
            Type::I64.subst_budgeted(&[Type::U8], &mut Some(&mut zero)),
            Some(Type::I64)
        );
        assert_eq!(
            expected_args.subst_budgeted(&[Type::U8], &mut Some(&mut zero)),
            Some(expected_args)
        );

        let mut rem = 0;
        assert_eq!(
            param.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            None
        );
        assert_eq!(rem, 0);
        let mut rem = 1;
        assert_eq!(
            param.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            Some(Type::I64)
        );
        assert_eq!(rem, 0);

        SUBSTITUTED.set(0);
        let mut rem = 5;
        assert_eq!(
            wide_args.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            None
        );
        assert_eq!((rem, substituted()), (0, 0));

        let mut rem = 10;
        assert_eq!(
            wide_args.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            None
        );
        assert_eq!(rem, 0);
        SUBSTITUTED.set(0);
        let mut rem = 11;
        assert_eq!(
            wide_args.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            Some(expected_args)
        );
        assert_eq!((rem, substituted()), (0, 1));

        SUBSTITUTED.set(0);
        let mut rem = 5;
        assert_eq!(
            wide_struct.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            None
        );
        assert_eq!((rem, substituted()), (0, 1));

        let mut rem = 11;
        assert_eq!(
            wide_struct.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            None
        );
        assert_eq!(rem, 0);
        SUBSTITUTED.set(0);
        let mut rem = 12;
        assert_eq!(
            wide_struct.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            Some(expected_struct)
        );
        assert_eq!((rem, substituted()), (0, 2));

        // Repeated optional child reuses `LocalMemo` so `Struct(1, [A?, A?])` costs 5, not 6.
        let opt_param = Type::optional(param);
        let pair_opt = Type::intern(TypeKind::Struct(
            StructId(1),
            TypeArgs::intern(&[opt_param, opt_param]),
        ));
        let expected_pair = Type::intern(TypeKind::Struct(
            StructId(1),
            TypeArgs::intern(&[Type::optional(Type::I64); 2]),
        ));
        let mut rem = 4;
        assert_eq!(
            pair_opt.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            None
        );
        assert_eq!(rem, 0);
        SUBSTITUTED.set(0);
        let mut rem = 5;
        assert_eq!(
            pair_opt.subst_budgeted(&[Type::I64], &mut Some(&mut rem)),
            Some(expected_pair)
        );
        assert_eq!((rem, substituted()), (0, 3));
    }

    #[test]
    fn function_types_should_intern_modes_format_and_hold_no_value_inline() {
        // GIVEN plain, `mut`, and `move` variants of `([i64]) -> unit`
        let arr_i64 = Type::array(Type::I64);
        let plain = Type::function(&[arr_i64], Type::UNIT, &[ParamMode::Plain]);
        let mut_fn = Type::function(&[arr_i64], Type::UNIT, &[ParamMode::Mut]);
        let move_fn = Type::function(&[arr_i64], Type::UNIT, &[ParamMode::Move]);
        // WHEN compared and formatted
        // THEN each mode combination interns to a distinct handle and prints consistently
        assert_eq!(
            plain,
            Type::function(&[arr_i64], Type::UNIT, &[ParamMode::Plain])
        );
        assert_ne!(plain, mut_fn);
        assert_ne!(plain, move_fn);
        assert_ne!(mut_fn, move_fn);
        let show = |ty: Type| {
            let mut out = String::new();
            let cut = write_type(&mut out, ty, |_| "File");
            assert!(!cut, "{out}");
            out
        };
        let file = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let mixed = Type::function(
            &[arr_i64, file],
            Type::UNIT,
            &[ParamMode::Mut, ParamMode::Move],
        );
        assert_eq!(show(plain), "([i64]) -> unit");
        assert_eq!(show(mut_fn), "(mut [i64]) -> unit");
        assert_eq!(show(move_fn), "(move [i64]) -> unit");
        assert_eq!(show(mixed), "(mut [i64], move File) -> unit");
        let unit_fn = Type::function(&[], Type::UNIT, &[]);
        assert_eq!(show(unit_fn), "() -> unit");
        assert_eq!(show(Type::optional(unit_fn)), "(() -> unit)?");
        assert_eq!(
            show(Type::function(&[], Type::optional(Type::UNIT), &[])),
            "() -> unit?"
        );
        assert!(!mixed.is_move_only(|_| true, |_| true));
        let any_i = Type::intern(TypeKind::Any(InterfaceId(3), TypeArgs::NONE));
        assert_eq!(
            Type::function(&[any_i], Type::UNIT, &[ParamMode::Plain]).anys(),
            [InterfaceId(3)]
        );
        // `subst` preserves parameter modes.
        let t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let poly = Type::function(&[t], t, &[ParamMode::Mut]);
        assert_eq!(
            poly.subst(&[Type::I64]),
            Type::function(&[Type::I64], Type::I64, &[ParamMode::Mut])
        );
    }

    #[test]
    fn function_types_should_implement_display_without_eq_or_ord() {
        // GIVEN a function type and language interfaces
        let lang = crate::tir::LangInterfaces {
            display: InterfaceId(0),
            eq: InterfaceId(1),
            ord: InterfaceId(2),
            no_copy: InterfaceId(3),
            iterator: InterfaceId(4),
            iterable: InterfaceId(5),
            error: InterfaceId(6),
            convert: InterfaceId(7),
            range: StructId(0),
        };
        let fn_ty = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Plain]);
        // WHEN checking generated conformances
        // THEN Display holds while Eq and Ord fail
        assert_eq!(
            crate::conformance::generated(lang, fn_ty, lang.display),
            crate::conformance::Generated::Holds
        );
        assert_eq!(
            crate::conformance::generated(lang, fn_ty, lang.eq),
            crate::conformance::Generated::Fails
        );
        assert_eq!(
            crate::conformance::generated(lang, fn_ty, lang.ord),
            crate::conformance::Generated::Fails
        );
    }

    #[test]
    fn truncated_fn_should_not_dangle_arrow() {
        // GIVEN a 7-parameter function type of long struct names exceeding NAME_LIMIT inside
        // `Step::FnRest`
        let long_name = "VeryLongStructNameForTruncatedFunctionTypeTest";
        let s = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let long_fn = Type::function(&[s, s, s, s, s, s, s], Type::I64, &[ParamMode::Plain; 7]);
        // WHEN formatted with `write_type`
        let mut out = String::new();
        let cut = write_type(&mut out, long_fn, |_| long_name);
        // THEN truncation does not leave a dangling `) -> `
        assert!(cut, "{out}");
        assert!(!out.ends_with(") -> "), "{out}");
    }

    #[test]
    fn mode_list_debug_and_empty_modes_write_type_should_format() {
        // GIVEN a `ModeList` and a function type constructed with an empty mode list
        let modes = ModeList::intern(&[ParamMode::Plain, ParamMode::Mut, ParamMode::Move]);
        let fn_ty = Type::intern(TypeKind::Function(
            TypeArgs::intern(&[Type::I64, Type::BOOL]),
            Type::UNIT,
            ModeList::NONE,
        ));
        // WHEN formatted via Debug and `write_type`
        let dbg = format!("{modes:?}");
        let mut out = String::new();
        let cut = write_type(&mut out, fn_ty, |_| "X");
        // THEN both produce valid output without panicking
        assert_eq!(dbg, "[Plain, Mut, Move]");
        assert!(!cut);
        assert_eq!(out, "(i64, bool) -> unit");
    }

    #[test]
    fn nominal_should_decompose_and_intern_struct_enum_and_any_and_reject_non_nominal() {
        let args = TypeArgs::intern(&[Type::I64]);
        for (head, ty) in [
            (
                Nominal::Struct(StructId(7)),
                Type::intern(TypeKind::Struct(StructId(7), args)),
            ),
            (
                Nominal::Enum(EnumId(8)),
                Type::intern(TypeKind::Enum(EnumId(8), args)),
            ),
            (
                Nominal::Any(InterfaceId(9)),
                Type::intern(TypeKind::Any(InterfaceId(9), args)),
            ),
        ] {
            assert_eq!(nominal(ty), Some((head, args)));
            assert_eq!(intern_nominal(head, args), ty);
        }

        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        for non_nominal in [
            Type::I64,
            Type::array(Type::I64),
            Type::optional(Type::I64),
            Type::function(&[], Type::UNIT, &[]),
            param,
            Type::intern(TypeKind::Infer(InferId(0))),
            Type::intern(TypeKind::Assoc(param, InterfaceId(0), TypeArgs::NONE, 0)),
        ] {
            assert_eq!(nominal(non_nominal), None, "{non_nominal:?}");
        }
    }

    #[test]
    fn same_nominal_should_pair_args_only_for_matching_heads() {
        let a = TypeArgs::intern(&[Type::I64]);
        let b = TypeArgs::intern(&[Type::BOOL]);
        let s0_a = Type::intern(TypeKind::Struct(StructId(0), a));
        let s0_b = Type::intern(TypeKind::Struct(StructId(0), b));
        let s1_b = Type::intern(TypeKind::Struct(StructId(1), b));
        let e0_b = Type::intern(TypeKind::Enum(EnumId(0), b));

        assert_eq!(same_nominal(s0_a, s0_b), Some((a, b)));
        assert_eq!(same_nominal(s0_a, s1_b), None);
        assert_eq!(same_nominal(s0_a, e0_b), None);
    }

    #[test]
    fn map_children_should_rebuild_only_changed_variants() {
        let p = Type::I64;
        let q = Type::STRING;
        let s0 = StructId(1);
        let e0 = EnumId(2);
        let i0 = InterfaceId(3);
        let flip = |t: Type| if t == p { q } else { t };

        assert_eq!(Type::array(p).map_children(flip), Type::array(q));
        assert_eq!(Type::array(q).map_children(flip), Type::array(q));
        assert_eq!(Type::optional(p).map_children(flip), Type::optional(q));
        assert_eq!(
            Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[p, q]))).map_children(flip),
            Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[q, q]))),
        );
        assert_eq!(
            Type::intern(TypeKind::Enum(e0, TypeArgs::intern(&[q, p]))).map_children(flip),
            Type::intern(TypeKind::Enum(e0, TypeArgs::intern(&[q, q]))),
        );
        assert_eq!(
            Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[p]))).map_children(flip),
            Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[q]))),
        );
        assert_eq!(
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&[p, q]),
                p,
                ModeList::NONE,
            ))
            .map_children(flip),
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&[q, q]),
                q,
                ModeList::NONE,
            )),
        );
        assert_eq!(
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&[q, q]),
                p,
                ModeList::NONE,
            ))
            .map_children(flip),
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&[q, q]),
                q,
                ModeList::NONE,
            )),
        );
        assert_eq!(
            Type::intern(TypeKind::Assoc(p, i0, TypeArgs::intern(&[p]), 0)).map_children(flip),
            Type::intern(TypeKind::Assoc(q, i0, TypeArgs::intern(&[q]), 0)),
        );
    }

    #[test]
    fn write_type_with_hidden_struct_should_format_zero_arg_hidden_struct_by_name() {
        let hidden_id = StructId(11);
        let zero_arg = Type::intern(TypeKind::Struct(hidden_id, TypeArgs::NONE));
        let mut out = String::new();
        let cut = write_steps(
            &mut out,
            vec![Step::Type(zero_arg)],
            0,
            &|_| "HiddenZero",
            &|_| None,
            Some(&|id| id == hidden_id),
        );
        assert!(!cut);
        assert_eq!(out, "HiddenZero");
    }

    #[test]
    fn holds_enum_should_find_nested_result_enum() {
        // GIVEN an optional wrapping an enum type
        let target = EnumId(7);
        let other = EnumId(8);
        let nested = Type::optional(Type::intern(TypeKind::Enum(
            target,
            TypeArgs::intern(&[Type::I64, Type::STRING]),
        )));
        // WHEN queried for both the wrapped enum and an unrelated enum
        // THEN only the wrapped enum matches
        assert!(nested.holds_enum(target));
        assert!(!nested.holds_enum(other));
    }
}
