//! Generic declarations: type parameters, the type arguments written for them or inferred at
//! a call, and what a value of a type parameter may not do.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::hash::Hash;
use std::rc::Rc;
use std::sync::LazyLock;
use std::{fmt, iter};

use rustc_hash::{FxHashMap, FxHashSet};

use super::alias::{Through, UseCheck, Via};
use super::array::innermost;
use super::expr::{option_written, read_jump};
use super::infer::{Kind, ObligationId, OpenCall, PendingWatches};
use super::interface::{AppliedBound, AppliedScope, Bound, Bounds, Required};
use super::join::{Heading, JoinForm, JoinMember, Place, target};
use super::member::FieldOwner;
use super::mut_args::{MutParts, MutSite, PlaceShape, marked};
use super::names::{self, ItemId, Resolved};
use super::parts::{exact_part_at, part_at};
use super::pattern::{LetPattern, LetValue, arm_key, matchable};
use super::prelude::PRELUDE;
use super::reports::{Held, Reported};
use super::stmt::BlockSoFar;
use super::use_kind::Use;
use super::{
    Binding, BreakStashKind, Checked, Checker, Declared, Definition, DiagnosticKind, Expectation,
    Origin, Poisoned, block_value, built_in_type, own_args, payload, tail, type_of,
};
use crate::ast::{self, StmtKind};
use crate::diagnostic::{
    ArgumentsForm, Diagnostic, Expected, MainForm, NeedsParenthesesForm, NoValueCause, Unwrap,
};
use crate::lexer::{TokenKind, lex};
use crate::parser::is_place;
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use crate::types::{
    HOLE_INDEX, MARK_INDEX, Nominal, REJECTED_INDEX, intern_nominal, nominal, nominal_of,
    same_nominal,
};

/// How many visits a walk makes before its `WalkMemo` keeps answers. The types of a normal call
/// are small, so such a walk makes no entry and does no hashing.
const MEMO_AFTER: usize = 64;

/// Work budget per call part for speculative unification inside `broken_member`.
const SPECULATIVE_UNIFY_BUDGET_PER_PART: usize = 64;

/// Wait tier of a join member that may depend on a context-provided pick guide.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum PickWait {
    /// No ambiguous method waits for a pick guide.
    Ready,
    /// Contains a waiting method, but an inner concrete sibling can settle its type.
    SelfSettling,
    /// Every value path waits for an outer pick guide or is neutral.
    PureWaiting,
}

/// The answers of one walk over types, by the type (or pair of types) it has met. A type can
/// share its children, so it has more paths than distinct types: an alias that names the one
/// before it twice has 2^n paths for n types. A walk that asks its `WalkMemo` before it visits a
/// type, and that puts its answer after, visits each distinct type once. A walk whose answer to a
/// question is the same on each visit within one top-level call can use one. A set is a `WalkMemo`
/// of `()`.
struct WalkMemo<K, V> {
    visits: usize,
    /// Made at the first answer, so a walk that keeps none allocates and hashes nothing.
    answers: Option<FxHashMap<K, V>>,
}

impl<K, V> Default for WalkMemo<K, V> {
    fn default() -> Self {
        WalkMemo {
            visits: 0,
            answers: None,
        }
    }
}

impl<K: Eq + Hash, V: Copy> WalkMemo<K, V> {
    /// The answer that the walk put for `key`, if any. It counts one visit.
    fn get(&mut self, key: &K) -> Option<V> {
        self.visits += 1;
        self.answers.as_ref()?.get(key).copied()
    }

    /// Keeps `answer` for `key`, once the walk has made `MEMO_AFTER` visits.
    fn put(&mut self, key: K, answer: V) {
        if self.visits > MEMO_AFTER {
            self.answers.get_or_insert_default().insert(key, answer);
        }
    }

    /// Forgets each answer, for a new walk.
    fn clear(&mut self) {
        self.visits = 0;
        if let Some(answers) = &mut self.answers {
            answers.clear();
        }
    }
}

/// Marks in `named` each type parameter that `ty` names, by its place; `named` has a place for
/// each type parameter in scope. `seen` holds each type already visited, so each distinct type of
/// `ty` is visited once, whatever the number of paths to it. It can be shared by several types.
fn mark_params(ty: Type, named: &mut [bool], seen: &mut WalkMemo<Type, ()>) {
    #[cfg(test)]
    MARKED.set(MARKED.get() + 1);
    type_step();
    // A type without a parameter names none: its subtree is not walked again at each call.
    if !ty.has_param() {
        return;
    }
    if let TypeKind::Param(_, j) = ty.kind() {
        named[j as usize] = true;
        return;
    }
    if seen.get(&ty).is_some() {
        return;
    }
    match ty.kind() {
        TypeKind::Array(inner) | TypeKind::Optional(inner) => mark_params(inner, named, seen),
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
            for &arg in args.get() {
                mark_params(arg, named, seen);
            }
        }
        TypeKind::Assoc(base, _, args, _) => {
            mark_params(base, named, seen);
            for &arg in args.get() {
                mark_params(arg, named, seen);
            }
        }
        TypeKind::Function(params, ret, _) => {
            for &param in params.get() {
                mark_params(param, named, seen);
            }
            mark_params(ret, named, seen);
        }
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Infer(_)
        | TypeKind::Param(..) => unreachable!("only a kind with a child can name a parameter"),
    }
    seen.put(ty, ());
}

/// Where `params_named` looks for the type parameters that a type names.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// Under an associated type too.
    Everywhere,
    /// Only outside each associated type, as `names_outside_assoc` does.
    OutsideAssoc,
}

/// The places of the type parameters that `ty` names where `reach` looks, each once, in order.
/// One walk finds them all: `names_outside_assoc` for each place costs the number of places
/// times the size of `ty`.
pub(super) fn params_named(ty: Type, reach: Reach) -> Vec<usize> {
    fn walk(ty: Type, reach: Reach, found: &mut Vec<usize>, seen: &mut WalkMemo<Type, ()>) {
        type_step();
        if !ty.has_param() {
            return;
        }
        if let TypeKind::Param(_, j) = ty.kind() {
            found.push(j as usize);
            return;
        }
        if seen.get(&ty).is_some() {
            return;
        }
        match ty.kind() {
            TypeKind::Array(inner) | TypeKind::Optional(inner) => walk(inner, reach, found, seen),
            TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
                for &arg in args.get() {
                    walk(arg, reach, found, seen);
                }
            }
            TypeKind::Assoc(base, _, args, _) => {
                if reach == Reach::Everywhere {
                    walk(base, reach, found, seen);
                    for &arg in args.get() {
                        walk(arg, reach, found, seen);
                    }
                }
            }
            TypeKind::Function(params, ret, _) => {
                for &param in params.get() {
                    walk(param, reach, found, seen);
                }
                walk(ret, reach, found, seen);
            }
            _ => unreachable!("only a kind with a child can name a parameter"),
        }
        seen.put(ty, ());
    }
    let mut found = Vec::new();
    walk(ty, reach, &mut found, &mut WalkMemo::default());
    found.sort_unstable();
    found.dedup();
    found
}

/// Whether the result type of `sig` names each of its type parameters other than under an
/// associated type, found in one walk.
fn result_names(sig: &GenericSig<'_>) -> Vec<bool> {
    let mut named = vec![false; sig.declared.len()];
    for k in sig
        .ret
        .map_or_else(Vec::new, |ret| params_named(ret, Reach::OutsideAssoc))
    {
        named[k] = true;
    }
    named
}

/// Whether `ty` names the type parameter at place `param` other than under an associated type:
/// only such a name lets the type that a result is annotated with bind the parameter.
fn names_outside_assoc(ty: Type, param: usize) -> bool {
    names_outside_in(ty, param, &mut WalkMemo::default())
}

/// The walk of `names_outside_assoc`; `seen` holds each type that does not, so each distinct type
/// is visited once.
fn names_outside_in(ty: Type, param: usize, seen: &mut WalkMemo<Type, ()>) -> bool {
    type_step();
    if !ty.has_param() {
        return false;
    }
    if let TypeKind::Param(_, j) = ty.kind() {
        return j as usize == param;
    }
    if seen.get(&ty).is_some() {
        return false;
    }
    let names = match ty.kind() {
        TypeKind::Array(inner) | TypeKind::Optional(inner) => names_outside_in(inner, param, seen),
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
            (args.get().iter()).any(|&arg| names_outside_in(arg, param, seen))
        }
        TypeKind::Function(params, ret, _) => {
            (params.get().iter()).any(|&arg| names_outside_in(arg, param, seen))
                || names_outside_in(ret, param, seen)
        }
        TypeKind::Assoc(..) => false,
        _ => unreachable!("only a kind with a child can name a parameter"),
    };
    if !names {
        seen.put(ty, ());
    }
    names
}

/// Marks in `outside` each type parameter that `ty` names other than under an associated type,
/// and in `inside` each that it names under one, as the base or an interface argument of it.
/// Each is by its place. One walk finds both: `names_outside_assoc` for each place would cost
/// the number of places times the size of `ty`. `seen` holds each type already visited, with its
/// `under`, so each distinct type is visited once.
fn mark_by_assoc(
    ty: Type,
    under: bool,
    inside: &mut [bool],
    outside: &mut [bool],
    seen: &mut WalkMemo<(Type, bool), ()>,
) {
    type_step();
    if !ty.has_param() {
        return;
    }
    if let TypeKind::Param(_, j) = ty.kind() {
        let marks = if under { inside } else { outside };
        marks[j as usize] = true;
        return;
    }
    if seen.get(&(ty, under)).is_some() {
        return;
    }
    match ty.kind() {
        TypeKind::Array(t) | TypeKind::Optional(t) => {
            mark_by_assoc(t, under, inside, outside, seen);
        }
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
            for &arg in args.get() {
                mark_by_assoc(arg, under, inside, outside, seen);
            }
        }
        TypeKind::Assoc(base, _, args, _) => {
            mark_by_assoc(base, true, inside, outside, seen);
            for &arg in args.get() {
                mark_by_assoc(arg, true, inside, outside, seen);
            }
        }
        TypeKind::Function(params, ret, _) => {
            for &arg in params.get() {
                mark_by_assoc(arg, under, inside, outside, seen);
            }
            mark_by_assoc(ret, under, inside, outside, seen);
        }
        _ => unreachable!("only a kind with a child can name a parameter"),
    }
    seen.put((ty, under), ());
}

/// Which of the first `len` type parameters `types` name. A type that did not resolve names
/// nothing.
pub(super) fn named_params(types: impl Iterator<Item = Option<Type>>, len: usize) -> Vec<bool> {
    let mut named = vec![false; len];
    let mut seen = WalkMemo::default();
    for ty in types.flatten() {
        mark_params(ty, &mut named, &mut seen);
    }
    named
}

/// Whether the type parameter `name` is broken, as `type_params` reports it: it takes the name
/// of one in `seen`, which then holds it, or of a built-in type. A call poisons such a parameter
/// rather than leave it uninferred, and no call waits for it.
fn broken_param(seen: &mut FxHashSet<Symbol>, name: Symbol) -> bool {
    !seen.insert(name) || built_in_type(name.as_str()).is_some()
}

/// The binding of a broken type parameter, or of an unbound or rejected one as a bound sees it.
const NO_BINDING: Type = Type::NEVER;

/// Finds each of `names`, a declaration's type parameters, that is broken (see `broken_param`)
/// and that nothing decided: `unbound` holds such a parameter. Each one gets `NO_BINDING`, and the
/// result tells whether any did. Such a parameter may be one no type names: it poisons the call
/// rather than go uninferred. One pass over the names finds them, and only a call that leaves a
/// parameter open (`leaves_open`) makes it.
fn poison_broken_params(
    bindings: &mut Bindings,
    names: &[Symbol],
    leaves_open: bool,
    unbound: &[bool],
) -> bool {
    let mut broken = false;
    if leaves_open {
        let mut seen = FxHashSet::default();
        for (i, &name) in names.iter().enumerate() {
            #[cfg(test)]
            SCANNED.set(SCANNED.get() + 1);
            let broken_name = broken_param(&mut seen, name);
            if unbound[i] && broken_name {
                bindings.found[i] = Some(NO_BINDING);
                broken = true;
            }
        }
    }
    broken
}

/// Which of `names`, a declaration's type parameters, are broken (see `broken_param`).
fn broken_params(names: &[Symbol]) -> Vec<bool> {
    let mut seen = FxHashSet::default();
    names
        .iter()
        .map(|&name| broken_param(&mut seen, name))
        .collect()
}

/// The type parameters in `names` from `owner` on that no type in `params` names, so that no
/// argument can bind them. For a construction, whose built type names all of them: the call needs
/// its context, whatever its arguments are. A broken parameter is not open.
fn open_params(
    params: impl Iterator<Item = Option<Type>>,
    names: &[Symbol],
    owner: usize,
) -> Vec<usize> {
    let bound = named_params(params, names.len());
    let broken = broken_params(names);
    (owner..names.len())
        .filter(|&i| !bound[i] && !broken[i])
        .collect()
}

/// The type parameters of a callee after its `owner` ones, as themselves at their indices.
/// They follow the owner's arguments in a list that `Type::subst` reads.
fn own_params(names: &[Symbol], owner: usize, record: bool) -> impl Iterator<Item = Type> {
    #[cfg(test)]
    if record {
        super::reached("own_params");
    }
    #[cfg(not(test))]
    let _ = record;
    (0u32..)
        .zip(names)
        .skip(owner)
        .map(|(i, &name)| Type::intern(TypeKind::Param(name, i)))
}

/// The open parameters (see `open_params`) of a call of a function or method that returns `ret`,
/// or none when the call is not open. The context binds only what the type of the call names. So
/// the call is open if `ret` names a parameter that no parameter type does. It is not open if
/// one parameter is named by no type at all. Nothing can bind that parameter, so the call reports
/// it. `ret` is `None` when it did not resolve; the call is not open then.
fn open_params_of_call(
    params: impl Iterator<Item = Option<Type>>,
    ret: Option<Type>,
    names: &[Symbol],
    owner: usize,
) -> Vec<usize> {
    let Some(ret) = ret else {
        return Vec::new();
    };
    let built = named_params(iter::once(Some(ret)), names.len());
    let open = open_params(params, names, owner);
    if open.iter().all(|&i| built[i]) {
        open
    } else {
        Vec::new()
    }
}

/// Counts one visit of a walk over a type (see `TYPE_STEPS`).
fn type_step() {
    #[cfg(test)]
    TYPE_STEPS.set(TYPE_STEPS.get() + 1);
}

/// A call of a generic callee as ranking sees it (see `Checker::rank_value`).
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate fact that ranking or the context asks of a call"
)]
struct CallShape {
    /// Whether the callee has type parameters of its own to infer.
    generic: bool,
    /// Whether the arguments fit the callee's declaration, whose return type resolved.
    shaped: bool,
    /// Whether no argument can bind one of its type parameters, and the type of the call names
    /// it. Then only the call's context can bind it.
    open: bool,
    /// How the call makes an optional by itself (see `Ranked::optional`).
    makes: Makes,
    /// Whether the declared type of the call holds an optional: `[X?]`, `Bx<X?>`, or the type that
    /// a construction through an alias builds (see `Ranked::holds_optional`). For a method it
    /// reads the type after the receiver binds the owner's type parameters.
    ret_optional: bool,
    /// The places whose arguments give the call its type (see `Places`).
    places: Places,
    /// The places of the callee's `mut` parameters, as bits. A `mut` argument is a place, whose
    /// type is known without checking it ahead.
    muts: u64,
}

/// The places of a call's parameters that give the call its type, as bits: bit `i` is set for the
/// place `i`. A place from 64 on does not count (see `Makes::Through`).
#[derive(Clone, Default)]
struct Places {
    /// The places whose declared type names, other than under an associated type, a type
    /// parameter of the callee's own that the declared return type names too (see
    /// `carried_places`). Only the arguments there give the call its type, so ranking walks no
    /// other argument. A generic call that is not open and has no such place is `Concrete`.
    carried: u64,
    /// The places of `carried` whose declared type names such a parameter by a path with no
    /// optional on it: `T`, `[T]` and `Bx<T>` count, `T?`, `[T?]` and `Bx<T?>` do not. An argument
    /// that holds an optional at such a place makes the call hold one (see
    /// `Ranked::holds_optional`). At a place `T?` an optional fills the place's own `?`.
    plain: u64,
    /// One non-zero argument bitmask per carried own type parameter. Empty when no ambiguous
    /// method exists in the program, so normal checks allocate nothing.
    param_args: Vec<u64>,
}

impl Places {
    /// The first place alone, which both masks have, with one parameter group when tracked.
    fn first(track_groups: bool) -> Self {
        Places {
            carried: 1,
            plain: 1,
            param_args: if track_groups { vec![1] } else { Vec::new() },
        }
    }
}

/// How a call of a generic callee makes an optional by itself, from its declaration.
#[derive(Default)]
enum Makes {
    /// Its declared return type is not an optional, nor a bare type parameter.
    #[default]
    No,
    /// Its declared return type is an optional of a type that is not a type parameter, such as
    /// `[T]?`.
    // shortcut: such a call is not `Ranked::nested`, though `T??` is a nested optional; upgrade if
    // such a call needs a context to meet its return type whole.
    Always,
    /// Its declared return type is a type parameter `P`, or an optional `P?` of one (`wraps`):
    /// `Some`, or `fn opt<T>(x: T) -> T?`. Bit `i` of a mask is set for the place `i`.
    // shortcut: a place from 64 on does not count, so a callee of 64 parameters or more, with an
    // optional argument from place 64 on, reports "expected `u8`, found `u8?`"; upgrade if a callee
    // with more parameters needs it.
    // shortcut: an argument at a place of `inside` counts when it holds an optional at any depth,
    // so `first([[Some(1)]])` for `fn first<T>(xs: [T]) -> T` counts, and `T` is `[i64?]`; upgrade
    // if such a call needs a context that is not an optional.
    // shortcut: a nested optional counts at a place `P?` and a bare place only, not under an array
    // or a type argument. So `g([Some(Some(1))])` for `fn g<T>(xs: [T?]) -> T` is not an optional,
    // and a context `i64?` meets the payload; upgrade if such a call needs the context to meet
    // the return type whole.
    Through {
        /// The places of the declared type `P`. The call is an optional when one of the
        /// arguments there is.
        bare: u64,
        /// The places whose declared type holds `P` under arrays or the type arguments of a class
        /// or an enum, such as `[P]` or `Bx<P>`. The call is an optional when one of the
        /// arguments there holds an optional.
        inside: u64,
        /// The places of the declared type `P?`. An optional there fills the `?`, so the call is
        /// an optional only when the argument is `Ranked::nested`.
        lifted: u64,
        /// Whether the declared return type is `P?`, not `P`. The call is an optional then,
        /// whatever its arguments are, and `Ranked::nested` when one of them makes `P` an
        /// optional.
        wraps: bool,
    },
}

/// Whether bit `i` of `mask` is set. A place from 64 on is not.
#[expect(clippy::cast_possible_truncation, reason = "clamped to u64::BITS (64)")]
fn has_place(mask: u64, i: usize) -> bool {
    (mask.unbounded_shr(i.min(u64::BITS as usize) as u32) & 1) == 1
}

impl Makes {
    /// How a callee with the return type `ret` and the parameter types `params` makes an
    /// optional.
    fn of(ret: Option<Type>, params: impl Iterator<Item = Option<Type>>) -> Makes {
        let Some(ret) = ret else {
            return Makes::No;
        };
        let (payload, wraps) = match ret.kind() {
            TypeKind::Param(..) => (ret, false),
            TypeKind::Optional(inner) if matches!(inner.kind(), TypeKind::Param(..)) => {
                (inner, true)
            }
            TypeKind::Optional(_) => return Makes::Always,
            _ => return Makes::No,
        };
        let (mut bare, mut inside, mut lifted) = (0, 0, 0);
        let mut seen = WalkMemo::default();
        for (i, param) in params.take(u64::BITS as usize).enumerate() {
            match param {
                Some(param) if param == payload => bare |= 1 << i,
                Some(param) if matches!(param.kind(), TypeKind::Optional(t) if t == payload) => {
                    lifted |= 1 << i;
                }
                Some(param) if holds_param(param, payload, &mut seen) => inside |= 1 << i,
                _ => {}
            }
        }
        Makes::Through {
            bare,
            inside,
            lifted,
            wraps,
        }
    }

    /// `Some(x)`: its return type is `T?`, and `x` is at the place of `T`.
    fn some() -> Makes {
        #[cfg(test)]
        super::reached("Makes::some");
        Makes::Through {
            bare: 1,
            inside: 0,
            lifted: 0,
            wraps: true,
        }
    }

    /// Whether the call makes an optional whatever its arguments are: its declared return type is
    /// `P?`.
    fn wraps(&self) -> bool {
        matches!(self, Makes::Always | Makes::Through { wraps: true, .. })
    }

    /// Whether the argument at place `i` is of the bare return parameter.
    fn through(&self, i: usize) -> bool {
        matches!(self, Makes::Through { bare, .. } if has_place(*bare, i))
    }

    /// Whether the argument at place `i` is of the return parameter in arrays or in the type
    /// arguments of a class or an enum.
    fn inside(&self, i: usize) -> bool {
        matches!(self, Makes::Through { inside, .. } if has_place(*inside, i))
    }

    /// Whether the argument at place `i` is of the return parameter, as an optional's payload.
    fn lifted(&self, i: usize) -> bool {
        matches!(self, Makes::Through { lifted, .. } if has_place(*lifted, i))
    }

    /// Whether the argument `ranked` at place `i` makes the parameter an optional by its own
    /// type: it is one at a place of the bare parameter, or it holds one at a place that holds
    /// the parameter.
    fn passes_optional(&self, i: usize, ranked: Ranked) -> bool {
        self.through(i) && ranked.optional || self.inside(i) && ranked.holds_optional
    }

    /// Whether the argument `ranked` at place `i` is `nested` at a place of the parameter's
    /// optional (`T?`). It makes the parameter an optional, as `passes_optional` does. Both prove
    /// only that for a return type `T?`.
    /// When the context has more optionals than the call makes, the payload of the context is the
    /// optional already (see `Checker::infer_call`).
    fn passes_lifted(&self, i: usize, ranked: Ranked) -> bool {
        self.lifted(i) && ranked.nested
    }

    /// Whether the argument `ranked` at place `i` makes the parameter an optional, in any way.
    fn makes_optional(&self, i: usize, ranked: Ranked) -> bool {
        self.passes_optional(i, ranked) || self.passes_lifted(i, ranked)
    }

    /// Whether the argument `ranked` at place `i` makes the call `Ranked::nested`. For a call that
    /// returns `P?`, it is one that makes `P` an optional. For a call that returns `P`, it is one
    /// that is nested at a place of `P`: the call returns it.
    fn passes_nested(&self, i: usize, ranked: Ranked) -> bool {
        match self {
            Makes::Through { wraps: true, .. } => self.makes_optional(i, ranked),
            Makes::Through { wraps: false, .. } => self.through(i) && ranked.nested,
            _ => false,
        }
    }
}

/// Whether `ty` holds `param`, a type parameter, other than as itself: under arrays or the type
/// arguments of a class or an enum, not under an optional nor an associated type. `seen` holds
/// each type that does not, so each distinct type is visited once.
fn holds_param(ty: Type, param: Type, seen: &mut WalkMemo<Type, ()>) -> bool {
    type_step();
    // A type without a parameter cannot hold `param`.
    if !ty.has_param() {
        return false;
    }
    if seen.get(&ty).is_some() {
        return false;
    }
    let holds = match ty.kind() {
        TypeKind::Array(t) => t == param || holds_param(t, param, seen),
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
            (args.get().iter()).any(|&arg| arg == param || holds_param(arg, param, seen))
        }
        TypeKind::Function(params, ret, _) => {
            (params.get().iter()).any(|&arg| arg == param || holds_param(arg, param, seen))
                || ret == param
                || holds_param(ret, param, seen)
        }
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Infer(_)
        | TypeKind::Optional(_)
        | TypeKind::Param(..)
        | TypeKind::Assoc(..) => false,
    };
    if !holds {
        seen.put(ty, ());
    }
    holds
}

/// Whether `ty` names a type parameter that `marked` marks by its place, other than under an
/// associated type (see `names_outside_assoc`), and under an optional only if `optionals`.
fn names_marked(ty: Type, marked: impl Fn(usize) -> bool + Copy, optionals: bool) -> bool {
    names_marked_in(ty, &marked, optionals, &mut WalkMemo::default())
}

/// The walk of `names_marked`; `seen` holds each type that names none, so each distinct type is
/// visited once.
fn names_marked_in(
    ty: Type,
    marked: &dyn Fn(usize) -> bool,
    optionals: bool,
    seen: &mut WalkMemo<Type, ()>,
) -> bool {
    type_step();
    if !ty.has_param() {
        return false;
    }
    if let TypeKind::Param(_, j) = ty.kind() {
        return marked(j as usize);
    }
    if seen.get(&ty).is_some() {
        return false;
    }
    let names = match ty.kind() {
        TypeKind::Array(inner) => names_marked_in(inner, marked, optionals, seen),
        TypeKind::Optional(inner) => optionals && names_marked_in(inner, marked, optionals, seen),
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
            (args.get().iter()).any(|&arg| names_marked_in(arg, marked, optionals, seen))
        }
        TypeKind::Function(params, ret, _) => {
            (params.get().iter()).any(|&arg| names_marked_in(arg, marked, optionals, seen))
                || names_marked_in(ret, marked, optionals, seen)
        }
        TypeKind::Assoc(..) => false,
        _ => unreachable!("only a kind with a child can name a parameter"),
    };
    if !names {
        seen.put(ty, ());
    }
    names
}

/// The places of the `mut` parameters among `modes`, as bits.
fn mut_places(modes: &[ast::ParamMode]) -> u64 {
    modes
        .iter()
        .take(u64::BITS as usize)
        .enumerate()
        .filter(|&(_, m)| m.is_mut())
        .fold(0, |bits, (i, _)| bits | 1 << i)
}

/// Sets `bit` in `param_args[j]` for each marked type parameter `j` that `ty` names outside an
/// associated type, and sets `found` when at least one matches.
fn mark_carried_params(
    ty: Type,
    marked: &[bool],
    bit: u64,
    param_args: &mut [u64],
    seen: &mut WalkMemo<Type, ()>,
    found: &mut bool,
) {
    type_step();
    if !ty.has_param() {
        return;
    }
    if let TypeKind::Param(_, j) = ty.kind() {
        let j = j as usize;
        if marked[j] {
            param_args[j] |= bit;
            *found = true;
        }
        return;
    }
    if seen.get(&ty).is_some() {
        return;
    }
    if let Some((_, args)) = nominal(ty) {
        for &arg in args.get() {
            mark_carried_params(arg, marked, bit, param_args, seen, found);
        }
    } else if let TypeKind::Array(inner) | TypeKind::Optional(inner) = ty.kind() {
        mark_carried_params(inner, marked, bit, param_args, seen, found);
    } else if let TypeKind::Function(params, ret, _) = ty.kind() {
        for &arg in params.get() {
            mark_carried_params(arg, marked, bit, param_args, seen, found);
        }
        mark_carried_params(ret, marked, bit, param_args, seen, found);
    }
    seen.put(ty, ());
}

/// The places among `params` whose type names a type parameter that `marked` marks, as
/// `Places` says. A place from 64 on does not count (see `Makes::Through`).
fn carried_places(
    params: impl Iterator<Item = Option<Type>>,
    marked: &[bool],
    track_groups: bool,
) -> Places {
    let mut places = Places::default();
    let mut param_args = if track_groups {
        vec![0u64; marked.len()]
    } else {
        Vec::new()
    };
    for (i, param) in params.take(u64::BITS as usize).enumerate() {
        let Some(param) = param else { continue };
        let bit = 1 << i;
        let carried = if track_groups {
            let mut found = false;
            mark_carried_params(
                param,
                marked,
                bit,
                &mut param_args,
                &mut WalkMemo::default(),
                &mut found,
            );
            found
        } else {
            names_marked(param, |j| marked[j], true)
        };
        if carried {
            places.carried |= bit;
            if names_marked(param, |j| marked[j], false) {
                places.plain |= bit;
            }
        }
    }
    param_args.retain(|&m| m != 0);
    places.param_args = param_args;
    places
}

/// The places among `params` whose type names a type parameter, of `count`, that the declared
/// return type `ret` names too, other than under an associated type. Only the parameters from
/// `owner` on count, which are the callee's own: the receiver binds the others, so the arguments
/// do not give the call their types. `ret` is `None` when it did not resolve: no place is
/// carried then.
fn carried(
    ret: Option<Type>,
    params: impl Iterator<Item = Option<Type>>,
    count: usize,
    owner: usize,
    track_groups: bool,
) -> Places {
    let Some(ret) = ret.filter(|_| count > 0) else {
        return Places::default();
    };
    let (mut inside, mut outside) = (vec![false; count], vec![false; count]);
    mark_by_assoc(
        ret,
        false,
        &mut inside,
        &mut outside,
        &mut WalkMemo::default(),
    );
    outside[..owner].fill(false);
    carried_places(params, &outside, track_groups)
}

/// The places among `params` that name a type parameter, of `count`, for a construction, whose
/// built type names all of them.
fn carried_by_construction(
    params: impl Iterator<Item = Option<Type>>,
    count: usize,
    track_groups: bool,
) -> Places {
    carried_places(params, &vec![true; count], track_groups)
}

/// The hole, `_`: the type of a part that a context has not fixed yet (see `Bindings::partial`).
/// No declaration has a parameter of this name, and its index (`HOLE_INDEX`) is out of range for
/// `found`, so a hole that leaks into `known` or `subst` panics at once and does not give a
/// wrong type. `found` never holds it: `bind` keeps it out.
static HOLE: LazyLock<Type> =
    LazyLock::new(|| Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX)));

/// `ty`, a type to show, with each hole that meets a known part of `want` replaced by that part.
/// A failed call shows a parameter that nothing bound as a hole (`misfit_type`); the place it
/// was checked against can know that part, as `u8` in `Two<i64, _>` against `Two<i64?, u8>`. An
/// optional meets a place that is not optional, and a value an optional place, through the
/// payload, as in `meet_parts`.
fn fill_holes(ty: Type, want: Type) -> Type {
    if !ty.holds_hole() {
        return ty;
    }
    crate::conformance::ensure_stack(|| match (ty.kind(), want.kind()) {
        _ if ty == *HOLE => {
            if want.holds_hole() || want.holds_infer() {
                ty
            } else {
                want
            }
        }
        (TypeKind::Optional(t), TypeKind::Optional(w)) => Type::optional(fill_holes(t, w)),
        (TypeKind::Optional(t), _) => Type::optional(fill_holes(t, want)),
        (_, TypeKind::Optional(w)) => fill_holes(ty, w),
        (TypeKind::Array(t), TypeKind::Array(w)) => Type::array(fill_holes(t, w)),
        (TypeKind::Struct(a, ta), TypeKind::Struct(b, wa)) if a == b => {
            Type::intern(TypeKind::Struct(a, fill_args(ta, wa)))
        }
        (TypeKind::Enum(a, ta), TypeKind::Enum(b, wa)) if a == b => {
            Type::intern(TypeKind::Enum(a, fill_args(ta, wa)))
        }
        (TypeKind::Function(tp, tr, tm), TypeKind::Function(wp, wr, wm)) if tm == wm => {
            Type::intern(TypeKind::Function(
                fill_args(tp, wp),
                fill_holes(tr, wr),
                tm,
            ))
        }
        _ => ty,
    })
}

/// `fill_holes` for each pair of type arguments.
fn fill_args(ty: TypeArgs, want: TypeArgs) -> TypeArgs {
    let filled: Vec<Type> = (ty.get().iter().zip(want.get()))
        .map(|(&t, &w)| fill_holes(t, w))
        .collect();
    TypeArgs::intern(&filled)
}

/// The rejected hole, `_`: the type of a part of a context that a failed bound has rejected. It
/// is a hole too, but it says why the part is not fixed: the outer call reported the bound, so a
/// call that meets it in its own context reports nothing for that part (see `Bindings::bind`).
/// Its index (`REJECTED_INDEX`) is out of range for `found`, as the index of `HOLE` is. `found`
/// holds it for one reason only: a parameter that is rejected (see `Bindings::reject`). A call
/// that has a rejected parameter fails, and does not use its list of types (see
/// `Bindings::finish`).
static REJECTED: LazyLock<Type> =
    LazyLock::new(|| Type::intern(TypeKind::Param(Symbol::intern("_"), REJECTED_INDEX)));

/// Whether `kind` is of a class, a struct, an enum or an `any` type. Such a type can hold the same
/// type in more than one of its arguments, so a walk over it can use a `WalkMemo`.
fn has_type_args(kind: TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) | TypeKind::Function(..)
    )
}

/// What `Bindings::resolve` puts for a parameter that is unbound.
#[derive(Clone, Copy)]
enum Unbound {
    /// Nothing: the walk gives `None`.
    Fail,
    /// The hole, without `REJECTED`: a callee's name for a parameter means
    /// nothing at the call.
    Print,
}

/// A callee's type parameters as a call binds them: `found[i]` is parameter `i`'s type once
/// the receiver, an argument or the expected type fixes it. A parameter whose bound failed is
/// rejected: `found[i]` is `REJECTED`, which no argument replaces. The rest of the call meets
/// such a parameter as one that is unbound and that nothing binds.
pub(super) struct Bindings {
    pub(super) found: Vec<Option<Type>>,
    /// The parameters the last `unify` or `constrain` bound: the only ones whose types need
    /// checking.
    pub(super) fresh: Vec<usize>,
    /// How many parameters `bind` has bound and kept: a change shows a new binding.
    pub(super) kept: usize,
    /// What the walk in progress of `bind` has met: for a pair of a pattern and a
    /// value, its answer. A walk begins with `clear`.
    walked: WalkMemo<(Type, Type), bool>,
}

impl Bindings {
    /// `count` parameters, the first of them bound to `owner`, a receiver's arguments.
    fn new(count: usize, owner: &[Type]) -> Self {
        let unbound = iter::repeat_n(None, count - owner.len());
        Bindings {
            found: owner.iter().copied().map(Some).chain(unbound).collect(),
            fresh: Vec::new(),
            kept: 0,
            walked: WalkMemo::default(),
        }
    }

    /// Binds the type parameters in `pattern` by exact structural match against `value`.
    /// Optional layers must match with no implicit wrapping. Returns `false` and binds nothing on
    /// mismatch.
    pub(super) fn unify(&mut self, pattern: Type, value: Type) -> bool {
        self.fresh.clear();
        self.walked.clear();
        let unified = self.bind(pattern, value);
        if !unified {
            self.undo_fresh();
        }
        unified
    }

    /// Undoes the bindings that the last `unify` recorded in `fresh`.
    pub(super) fn undo_fresh(&mut self) {
        for &i in &self.fresh {
            #[cfg(test)]
            VISITS.set(VISITS.get() + 1);
            self.found[i] = None;
        }
        self.kept -= self.fresh.len();
        self.fresh.clear();
    }

    /// Binds each unbound parameter `pattern` names where it meets `value`, recording it in
    /// `fresh`; whether all of `pattern` meets it. `HOLE` meets any part of `pattern`, and binds
    /// nothing: the context has not fixed it. A parameter of `pattern` also meets a part that
    /// holds a hole, and binds nothing. The rest of `pattern` must meet the structure of `value`,
    /// as it does when `value` has no hole.
    ///
    /// `REJECTED` meets any part of `pattern` too, and rejects each parameter that part names: a
    /// parameter that meets it is bound to `REJECTED`, as an argument would bind a type, so that
    /// `unify` undoes it when the rest fails. A parameter that is rejected meets every type and
    /// binds nothing.
    ///
    /// A pair of a pattern and a value gives the same answer on each visit within one `unify` or
    /// `constrain`: a parameter binds once and never changes. So a pattern with type arguments is
    /// visited once for each value, however many paths lead to it.
    fn bind(&mut self, pattern: Type, value: Type) -> bool {
        type_step();
        debug_assert!(
            !value.holds_hole(),
            "Bindings::bind should not receive HOLE or REJECTED values"
        );
        if !pattern.has_param() {
            return pattern == value;
        }
        let kind = pattern.kind();
        let memo = has_type_args(kind);
        if memo && let Some(met) = self.walked.get(&(pattern, value)) {
            return met;
        }
        let met = crate::conformance::ensure_stack(|| self.bind_kinds(pattern, kind, value));
        if memo {
            self.walked.put((pattern, value), met);
        }
        met
    }

    /// `bind`, by the kinds of `pattern` and `value`.
    fn bind_kinds(&mut self, pattern: Type, pattern_kind: TypeKind, value: Type) -> bool {
        match (pattern_kind, value.kind()) {
            (TypeKind::Param(_, i), _) => {
                let i = i as usize;
                if let Some(bound) = self.found[i] {
                    return bound == value || bound == *REJECTED;
                }
                self.found[i] = Some(value);
                self.fresh.push(i);
                self.kept += 1;
                true
            }
            (TypeKind::Array(p), TypeKind::Array(v))
            | (TypeKind::Optional(p), TypeKind::Optional(v)) => self.bind(p, v),
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
                if let Some((p, v)) = same_nominal(pattern, value) {
                    self.bind_all(p, v)
                } else {
                    false
                }
            }
            (TypeKind::Function(ap, ar, am), TypeKind::Function(bp, br, bm)) if am == bm => {
                self.bind_all(ap, bp) && self.bind(ar, br)
            }
            // An associated type binds nothing: the type it stands for is known once its base is
            // bound, and the argument is then checked against it (see `Checker::known`).
            (TypeKind::Assoc(..), _) => true,
            (
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Infer(_)
                | TypeKind::Array(_)
                | TypeKind::Optional(_)
                | TypeKind::Function(..),
                _,
            ) => false,
        }
    }

    /// Rejects parameter `i`, whose bound failed. It is bound to `REJECTED`, so that no argument
    /// binds it again and it meets every type. `known` and `printed` treat it as unbound, and
    /// a call in an argument that waits for it sees `REJECTED`. It then knows that the fault is
    /// reported. Without this, each later argument would meet the type that the bound rejected.
    fn reject(&mut self, i: usize) {
        debug_assert!(
            self.found[i].is_some(),
            "a parameter should be bound before its bound fails"
        );
        self.found[i] = Some(*REJECTED);
    }

    /// The first parameter that `ty`, a callee's, names and that is unbound or rejected, which
    /// `known` has no type for. `None` when `ty` names none.
    fn unknown_param(&self, ty: Type) -> Option<usize> {
        #[cfg(test)]
        super::reached("unknown_param");
        self.unknown_in(ty, &mut WalkMemo::default())
    }

    /// The walk of `unknown_param`; `seen` holds each type that names none, so each distinct type
    /// is visited once.
    fn unknown_in(&self, ty: Type, seen: &mut WalkMemo<Type, ()>) -> Option<usize> {
        type_step();
        if !ty.has_param() {
            return None;
        }
        if let TypeKind::Param(_, i) = ty.kind() {
            return match self.found[i as usize] {
                Some(bound) if bound != *REJECTED => None,
                _ => Some(i as usize),
            };
        }
        if seen.get(&ty).is_some() {
            return None;
        }
        let unknown = match ty.kind() {
            TypeKind::Array(inner) | TypeKind::Optional(inner) => self.unknown_in(inner, seen),
            TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => args
                .get()
                .iter()
                .find_map(|&arg| self.unknown_in(arg, seen)),
            TypeKind::Assoc(base, _, args, _) => self.unknown_in(base, seen).or_else(|| {
                args.get()
                    .iter()
                    .find_map(|&arg| self.unknown_in(arg, seen))
            }),
            TypeKind::Function(params, ret, _) => params
                .get()
                .iter()
                .find_map(|&arg| self.unknown_in(arg, seen))
                .or_else(|| self.unknown_in(ret, seen)),
            _ => unreachable!("only a kind with a child can name a parameter"),
        };
        if unknown.is_none() {
            seen.put(ty, ());
        }
        unknown
    }

    /// `bind` for each pair, every one of them tried.
    fn bind_all(&mut self, patterns: TypeArgs, values: TypeArgs) -> bool {
        iter::zip(patterns.get(), values.get()).fold(true, |all, (&p, &v)| self.bind(p, v) && all)
    }

    /// `ty`, a callee's, with its parameters' bindings in their place; `None` while it names
    /// one that is unbound or rejected.
    pub(super) fn known(&self, ty: Type) -> Option<Type> {
        self.resolve(ty, Unbound::Fail, &mut WalkMemo::default())
    }

    /// As `known`, with a hole for each unbound or rejected parameter, so it always gives a type.
    /// For a diagnostic: the callee's name for a parameter is not a type of the caller's code.
    fn printed(&self, ty: Type) -> Type {
        self.resolve(ty, Unbound::Print, &mut WalkMemo::default())
            .expect("a hole should stand for each unbound parameter")
    }

    /// The walk of `known` and `printed`: `unbound` says what an unbound or rejected parameter
    /// becomes. `seen` holds the answer for each type with a parameter that the walk has finished,
    /// so each distinct type is visited once.
    fn resolve(
        &self,
        ty: Type,
        unbound: Unbound,
        seen: &mut WalkMemo<Type, Option<Type>>,
    ) -> Option<Type> {
        type_step();
        #[cfg(test)]
        if !matches!(unbound, Unbound::Print) {
            WALKED.set(WALKED.get() + 1);
        }
        if !ty.has_param() {
            return Some(ty);
        }
        let kind = ty.kind();
        if matches!(kind, TypeKind::Param(..)) {
            return self.resolve_kind(ty, kind, unbound, seen);
        }
        if let Some(resolved) = seen.get(&ty) {
            return resolved;
        }
        let resolved = self.resolve_kind(ty, kind, unbound, seen);
        seen.put(ty, resolved);
        resolved
    }

    /// `resolve`, by `kind`, the kind of a type that has a parameter.
    fn resolve_kind(
        &self,
        ty: Type,
        kind: TypeKind,
        unbound: Unbound,
        seen: &mut WalkMemo<Type, Option<Type>>,
    ) -> Option<Type> {
        Some(match kind {
            TypeKind::Param(_, i) => match (self.found[i as usize], unbound) {
                (Some(bound), _) if bound != *REJECTED => bound,
                (_, Unbound::Fail) => return None,
                (_, Unbound::Print) => *HOLE,
            },
            TypeKind::Array(element) => Type::array(self.resolve(element, unbound, seen)?),
            TypeKind::Optional(payload) => Type::optional(self.resolve(payload, unbound, seen)?),
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (head, args) = nominal_of(ty);
                intern_nominal(head, self.resolve_all(args, unbound, seen)?)
            }
            TypeKind::Function(params, ret, modes) => Type::intern(TypeKind::Function(
                self.resolve_all(params, unbound, seen)?,
                self.resolve(ret, unbound, seen)?,
                modes,
            )),
            TypeKind::Assoc(base, interface, args, k) => {
                let base = self.resolve(base, unbound, seen)?;
                // A hole stands for the whole type, which its base fixes.
                if base.holds_hole() {
                    debug_assert_ne!(
                        base, *REJECTED,
                        "resolve should replace rejected parameters with a hole"
                    );
                    return Some(*HOLE);
                }
                let args = self.resolve_all(args, unbound, seen)?;
                Type::intern(TypeKind::Assoc(base, interface, args, k))
            }
            _ => unreachable!("only a kind with a child can name a parameter"),
        })
    }

    fn resolve_all(
        &self,
        args: TypeArgs,
        unbound: Unbound,
        seen: &mut WalkMemo<Type, Option<Type>>,
    ) -> Option<TypeArgs> {
        let list: Option<Vec<Type>> = args
            .get()
            .iter()
            .map(|&ty| self.resolve(ty, unbound, seen))
            .collect();
        list.map(|list| TypeArgs::intern(&list))
    }
}

/// Whether `value` is `pattern` for some types of its `count` parameters.
pub(super) fn type_meets(count: usize, pattern: Type, value: Type) -> bool {
    #[cfg(test)]
    super::reached("type_meets");
    Bindings::new(count, &[]).unify(pattern, value)
}

#[cfg(test)]
thread_local! {
    /// How many bindings inference has checked or undone on this thread.
    pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types `Bindings::known` and `partial` have looked at on this thread, which
    /// checking a call uses. A `printed` walk is not counted: it runs for a diagnostic.
    pub(super) static WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many type parameter names the search for reported ones has looked at on this
    /// thread.
    pub(super) static SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types the walk for the type parameters that types name has visited on this
    /// thread.
    pub(super) static MARKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many layers of patterns the search for the argument that bound a parameter has read on
    /// this thread (see `inferred_origin`).
    pub(super) static PEELED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many reads of a call's origins (`Origins::get`) and searches for the argument that
    /// bound a parameter (`inferred_origin`) there have been on this thread.
    pub(super) static ORIGIN_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many entries of the substitution lists of early bound checks have been written on this
    /// thread.
    pub(super) static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many binding slots `bind_param` fallback or `infer_mut_arg` retry touched.
    pub(super) static BIND_PARAM_SLOTS_VISITED: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    /// How many binding entries `listed_all` has copied on this thread.
    pub(super) static TIED_BIND_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many sorted member entries `member_index_at` has read in `openable.retain` on this
    /// thread.
    pub(super) static OPENABLE_MEMBER_CHECKS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    /// How many due bounds `check_early` has looked at on this thread.
    pub(super) static EXAMINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many lookups of `body.memos.ahead` have found an entry on this thread.
    pub(super) static INSPECTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `takes_context` has looked at on this thread.
    pub(super) static CONTEXT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `rank_value` has walked on this thread, those it answers from
    /// `body.memos.ranked` not counted.
    pub(super) static RANK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `takes_member` has walked on this thread, those it answers from
    /// `body.memos.members` not counted.
    pub(super) static MEMBER_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many expressions `forget_open_at_closed_place` has visited on this thread.
    pub(super) static FORGET_OPEN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many entries of a call's lone arguments `note_lone_arg` has read, written or added on
    /// this thread. The guard against a scan of `args` is its indexed form, `args[t]`: the counter
    /// counts one step for each note and one for each entry that the vector grows by, not a scan.
    pub(super) static LONE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `waits_for` has unified the type of a waiting call with its context on this
    /// thread.
    pub(super) static WAIT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times a walk over a type has visited a type on this thread, a visit that a memo
    /// answers too: `Bindings::bind`, `resolve` and `unknown_param`, `holds_param`,
    /// `mark_params`, `mark_by_assoc`, `names_marked` and `names_outside_assoc`.
    pub(super) static TYPE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many `...` the example of an E0050 has written on this thread: one for each type
    /// parameter of the callee, each time the report is made.
    pub(super) static EXAMPLE_DOTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types `resolve_open_wait_type` has resolved in `check_open_wait` on this thread.
    pub(super) static OPEN_WAIT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A generic callee as a call sees it: a function or method, a class's constructor, or an
/// enum's variant.
pub(super) struct GenericSig<'a> {
    /// The name the call writes: the function's, the method's, the class's, or the variant's
    /// enum's.
    pub(super) name: &'a ast::Ident,
    /// The variant after `name`, which the call builds.
    pub(super) variant: Option<&'a ast::Ident>,
    /// Every type parameter, a method's receiver's first.
    pub(super) declared: &'a [Symbol],
    /// The receiver's type arguments, which bind the first of `declared`.
    pub(super) owner: &'a [Type],
    pub(super) params: &'a [Option<Type>],
    pub(super) ret: Option<Type>,
    /// The bounds of the parameters after the receiver's, in order; a parameter past the end has
    /// none. The call checks each as soon as its parameter is bound, and at no other time (see
    /// `Early`).
    pub(super) bounds: &'a [Bounds],
    /// Alias body checks (`UseCheck`) that must hold when a failed call already proved an error on
    /// an associated type before `use_checks_in_call` runs.
    pub(super) checks: &'a [UseCheck],
    /// The callee's `mut` parameters, when it has any: an argument at one is a place, checked
    /// before the others.
    pub(super) mut_site: Option<&'a MutSite<'a>>,
    /// What declares `params`.
    pub(super) declarer: Declarer,
}

/// What the E0050 of a parameter that a call cannot infer reads of the callee (see
/// `GenericSig`). A call keeps it, and makes the text of the report only when it reports.
#[derive(Clone)]
pub(super) struct OpenParam {
    name: ast::Ident,
    variant: Option<ast::Ident>,
    /// The parameter's name.
    param: Symbol,
    /// The type parameters of the callee after the receiver's: one `...` each in the example.
    count: usize,
    /// Whether the variant has a payload.
    payload: bool,
}

impl OpenParam {
    /// The parameter at `param` of `sig`.
    pub(super) fn of(sig: &GenericSig<'_>, param: usize) -> Self {
        Self {
            name: sig.name.clone(),
            variant: sig.variant.cloned(),
            param: sig.declared[param],
            count: sig.declared.len() - sig.owner.len(),
            payload: !sig.params.is_empty(),
        }
    }

    /// The E0050. `in_result` tells whether the result type names the parameter other than
    /// under an associated type.
    pub(super) fn kind(&self, in_result: bool) -> DiagnosticKind {
        let name = &self.name;
        let variant = self.variant.as_ref();
        // `Some(...)`, or `Option.Some(...)`. A user variant `Some`, which E0026 reports, is
        // neither.
        let option = variant.is_none_or(|_| name.name == Symbol::OPTION);
        if option && variant.unwrap_or(name).name == Symbol::SOME {
            let (callee, at) = match variant {
                Some(variant) => (
                    format!("{}.{}", name.name, variant.name),
                    name.span.to(variant.span),
                ),
                None => (name.name.to_string(), name.span),
            };
            return DiagnosticKind::CannotInferSome { callee, at };
        }
        // Prelude `Ok` and `Err` write no enum (`v.span == name.span`); bare user variants pass
        // the enum's name as `name`. `qualifier` (enums.rs) tests `span` in the same way.
        if let Some(variant) =
            variant.filter(|v| v.span == name.span && matches!(v.name, Symbol::OK | Symbol::ERR))
        {
            return DiagnosticKind::CannotInferResult {
                param: self.param.to_string(),
                variant: variant.name.to_string(),
                at: name.span,
            };
        }
        #[cfg(test)]
        EXAMPLE_DOTS.set(EXAMPLE_DOTS.get() + self.count);
        let dots = vec!["..."; self.count].join(", ");
        let (callee, example, at) = match variant {
            Some(variant) => {
                let payload = if self.payload { "(...)" } else { "" };
                (
                    format!("{}.{}", name.name, variant.name),
                    format!("{}<{dots}>.{}{payload}", name.name, variant.name),
                    name.span.to(variant.span),
                )
            }
            None => (
                name.name.to_string(),
                format!("{}<{dots}>(...)", name.name),
                name.span,
            ),
        };
        DiagnosticKind::CannotInferParam {
            param: self.param.to_string(),
            callee,
            example,
            at,
            in_result,
        }
    }
}

/// What declares the parameters of a generic callee. It gives the origin and the shown text of
/// the type of each argument: argument `i` is parameter `i` of a function, field `i` of a class
/// or a struct, or payload field `i` of a variant. A call writes the fields and the payload in
/// declaration order (see `Checker::shaped`).
#[derive(Clone, Copy)]
pub(super) enum Declarer {
    /// Nothing that a report names: a prelude variant, or a requirement of an interface.
    None,
    /// The function or method.
    Function(tir::FuncId),
    /// The class or struct that a constructor builds.
    Fields(FieldOwner),
    /// The variant, by its index, of the enum.
    Variant(tir::EnumId, usize),
}

impl Declarer {
    /// The origin of the type of argument `i`.
    fn origin(self, i: usize) -> Origin {
        let index = Origin::id(i);
        match self {
            Self::None => Origin::None,
            Self::Function(f) => Origin::Parameter {
                function: Origin::id(f.0),
                index,
            },
            Self::Fields(FieldOwner::Struct(id)) => Origin::StructField {
                id: Origin::id(id.0),
                index,
            },
            Self::Variant(id, variant) => Origin::Payload {
                enum_: Origin::id(id.0),
                variant: Origin::id(variant),
                field: index,
            },
        }
    }
}

/// The shape of a variant that a call of a generic enum builds: the type that it builds, its
/// enum's type parameters, or an alias's, the types of its payload and its labels.
pub(super) struct VariantShape {
    pub(super) built: Type,
    pub(super) names: Vec<Symbol>,
    pub(super) fields: Vec<Option<Type>>,
    pub(super) labels: Vec<Option<Symbol>>,
}

/// How a call writes its callee: its name, the type arguments in `angles` (none written when
/// `written` is empty), and the type the call's context expects. A method call also has the span
/// of its `(args)`.
#[derive(Clone, Copy)]
pub(super) struct Site<'a> {
    pub(super) name: &'a ast::Ident,
    pub(super) written: &'a [ast::TypeExpr],
    pub(super) angles: Span,
    /// The span of the `(args)` of a method call, none for any other call.
    pub(super) parens: Option<Span>,
    pub(super) expected: Expectation,
}

/// The type arguments after the first `owner` of `found`, which inference found for a callee,
/// when `site` writes them. Else none (see `Checker::failed_call`).
pub(super) fn written_args<'t>(site: Site<'_>, found: &'t [Type], owner: usize) -> &'t [Type] {
    if site.written.is_empty() {
        &[]
    } else {
        found.get(owner..).unwrap_or_default()
    }
}

/// The one member of a parameter's join: the parameter, the member's span, its type and its
/// parameter type (see `Checker::lone_mismatch`).
type Lone = (usize, Span, Type, Option<Type>);

/// The type arguments of `call` so far, each one that is not known `NO_BINDING`.
fn listed_all(call: &Inference<'_>) -> Vec<Type> {
    #[cfg(test)]
    TIED_BIND_COPIES.set(TIED_BIND_COPIES.get() + call.bindings.found.len());
    call.bindings.found.iter().map(|&ty| listed(ty)).collect()
}

/// Replaces each associated type in `ty` with the non-binding wildcard marker.
pub(super) fn assoc_open(ty: Type) -> Type {
    super::infer::Table::open_all_assocs(ty)
}

/// Whether `ty`, after peeling array layers, is an optional type.
fn ends_in_optional(mut ty: Type) -> bool {
    while let TypeKind::Array(inner) = ty.kind() {
        ty = inner;
    }
    matches!(ty.kind(), TypeKind::Optional(_))
}

/// Returns whether `target` is at `of[*cursor]`, advancing `cursor` when matched.
fn sorted_member_contains(of: &[usize], cursor: &mut usize, target: usize) -> bool {
    let Some(&member) = of.get(*cursor) else {
        return false;
    };
    #[cfg(test)]
    OPENABLE_MEMBER_CHECKS.set(OPENABLE_MEMBER_CHECKS.get() + 1);
    debug_assert!(member >= target, "of should stay a subset of dependents_of");
    if member == target {
        *cursor += 1;
        true
    } else {
        false
    }
}

/// How a late argument matched its expected type.
enum LateMatch {
    Whole,
    Payload,
}

/// A deferred check of a tied or late argument whose parameter or argument type holds an open
/// associated type.
pub(super) struct TiedArgCheck {
    pub(super) at: Span,
    /// `[want, arg_ty]`.
    pub(super) tys: [Type; 2],
    pub(super) origin: Origin,
    pub(super) wrapped: bool,
    pub(super) pending: PendingWatches,
}

/// What triggered a deferred copy check for `E0187`.
#[derive(Clone)]
pub(super) enum CopyObligationKind {
    PlainParam {
        param: Symbol,
        owner: String,
        help: crate::diagnostic::PlainParamHelp,
    },
    ExtendNeedsCopy {
        param: Symbol,
    },
    Slice,
    ArrayFill {
        written: String,
    },
    Dbg,
}

impl CopyObligationKind {
    /// Converts this deferred kind into the diagnostic reason for `MoveOnlyNeedsCopy`.
    pub(super) fn into_reason(self) -> crate::diagnostic::MoveOnlyReason {
        match self {
            Self::PlainParam { param, owner, help } => {
                crate::diagnostic::MoveOnlyReason::PlainParam {
                    param: param.to_string(),
                    owner,
                    help,
                }
            }
            Self::ExtendNeedsCopy { param } => crate::diagnostic::MoveOnlyReason::ExtendNeedsCopy {
                param: param.to_string(),
            },
            Self::Slice => crate::diagnostic::MoveOnlyReason::Slice,
            Self::ArrayFill { written } => crate::diagnostic::MoveOnlyReason::ArrayFill { written },
            Self::Dbg => crate::diagnostic::MoveOnlyReason::Dbg,
        }
    }
}

/// A deferred copy check for a type that may settle to a move-only type.
pub(super) struct CopyObligation {
    pub(super) at: Span,
    pub(super) on: Type,
    pub(super) kind: CopyObligationKind,
    pub(super) call: Option<Span>,
}

/// A deferred `Display` check (`E0191`) for a type that may settle to a move-only type.
pub(super) struct DisplayObligation {
    pub(super) at: Span,
    pub(super) on: Type,
}

/// A deferred check queued in `TableState::obligations` and watched through `Table::obligation`.
pub(super) enum DeferredCheck {
    Bound(BoundObligation),
    Copy(CopyObligation),
    Display(DisplayObligation),
    MutArg(super::mut_args::DeferredMutArg),
    TiedArg(TiedArgCheck),
    BinaryOp(super::operator::DeferredBinaryOp),
    Compare(super::operator::DeferredCompare),
    Equal(super::operator::DeferredEqual),
    Join(super::join::DeferredJoin),
}

impl DeferredCheck {
    /// Returns the span and watched type slice for deferred value checks handled by `FinalKahn`
    /// and `report_left_waiting`.
    pub(super) fn deferred_types(&self) -> Option<(Span, &[Type])> {
        match self {
            Self::MutArg(entry) => Some((entry.arg_span, &entry.tys)),
            Self::TiedArg(entry) => Some((entry.at, &entry.tys)),
            Self::BinaryOp(entry) => Some((entry.op_span, &entry.tys)),
            Self::Compare(entry) => Some((entry.expr_span, &entry.operand_tys)),
            Self::Equal(entry) => Some((entry.expr_span, &entry.tys)),
            Self::Join(entry) => Some((entry.whole_span(), &entry.tys)),
            Self::Bound(_) | Self::Copy(_) | Self::Display(_) => None,
        }
    }

    /// Returns mutable access to the partitioned watch queue for deferred value checks.
    pub(super) fn pending_watches_mut(&mut self) -> Option<&mut PendingWatches> {
        match self {
            Self::MutArg(entry) => Some(&mut entry.pending),
            Self::TiedArg(entry) => Some(&mut entry.pending),
            Self::BinaryOp(entry) => Some(&mut entry.pending),
            Self::Compare(entry) => Some(&mut entry.pending),
            Self::Equal(entry) => Some(&mut entry.pending),
            Self::Join(entry) => Some(&mut entry.pending),
            Self::Bound(_) | Self::Copy(_) | Self::Display(_) => None,
        }
    }

    /// Updates a deferred pair obligation's watched types and queue for re-deferral.
    pub(super) fn update_pair(&mut self, a: Type, b: Type, pending: PendingWatches) {
        match self {
            Self::MutArg(entry) => {
                entry.tys = [a, b];
                entry.read = b;
                entry.pending = pending;
            }
            Self::TiedArg(entry) => {
                entry.tys = [a, b];
                entry.pending = pending;
            }
            Self::BinaryOp(entry) => {
                entry.tys = [a, b];
                entry.pending = pending;
            }
            Self::Equal(entry) => {
                entry.tys = [a, b];
                entry.pending = pending;
            }
            Self::Bound(_)
            | Self::Copy(_)
            | Self::Display(_)
            | Self::Compare(_)
            | Self::Join(_) => {
                unreachable!("settled_pair should only update pair-typed deferred checks");
            }
        }
    }
}

/// A deferred bound check that waits for `on` and then each open argument of `bound`.
/// `arg_cursor` tracks the first bound argument that may still hold an open variable.
/// `call` marks a closed-form bound that becomes stale when its open form settles.
pub(super) struct BoundObligation {
    pub(super) at: Span,
    pub(super) bound: AppliedBound,
    pub(super) on: Type,
    pub(super) arg_cursor: std::cell::Cell<usize>,
    pub(super) call: Option<Span>,
    pub(super) need_method: Option<Symbol>,
    pub(super) implied: Option<Span>,
}

/// What the open form of a generic call needs (see `Checker::open_at`).
pub(super) struct OpenEntry {
    /// The call's result type, as the callee declares it.
    ret: Type,
    /// The result type with each open parameter as its mark (`MARK_INDEX`), and each other
    /// parameter as the closed form decided it. A decided type can hold a parameter of the caller
    /// with the name of an open one, never its mark.
    marked: Type,
    /// The call's type arguments, a method's receiver's first. An open parameter has its mark.
    types: Vec<Type>,
    /// The name and the index of each open parameter.
    params: Vec<(Symbol, usize)>,
    /// Each bound that an open parameter can change, with the index of its parameter and the
    /// place that it reports at: each bound of an open parameter, and each bound of another
    /// parameter whose interface arguments name an open one.
    bounds: Vec<(usize, Bound, Span)>,
    /// Alias `UseCheck`s attached to this call so open forms re-check them.
    pub(super) checks: Rc<[UseCheck]>,
    /// Each member at a place of an open parameter: the span of its argument, the type of its
    /// parameter as the callee declares it, and whether it requires an exact match with zero wraps.
    members: Vec<(Span, Type, bool)>,
    /// The report of a join of an open parameter that had no candidate, held for the outer join
    /// (review sol 4). The open form that settles drops it. Else it is reported where the outer
    /// join fails, where the value closes, or at the end of the function.
    conflict: Option<(Held, Reported)>,
}

impl OpenEntry {
    /// Whether the call holds a conflict: its closed form has no type, so a join tries only its
    /// open form.
    pub(super) fn conflicts(&self) -> bool {
        self.conflict.is_some()
    }
}

/// A bound of an open form whose subject or arguments hold an open variable.
pub(super) struct OpenWait {
    pub(super) on: Type,
    pub(super) bound: AppliedBound,
    pub(super) at: Span,
    pub(super) implied: Option<Span>,
}

/// Where a bound of the parameter `t` of `call` reports: at the argument that bound the parameter,
/// as `check_early` does, else at `span`, the call. `members` are the arguments whose parameter
/// type names `t` (see `CallIndex`).
fn bound_site(call: &Inference<'_>, members: &[usize], span: Span) -> Span {
    (members.iter())
        .find(|&&i| call.slots[i].is_some())
        .map_or(span, |&i| call.args[i].value.span)
}

/// The arguments of the call node `e`, each found by its span in one step.
struct ArgumentsAt<'e> {
    args: &'e mut [tir::Expr],
    /// The place of each argument in `args`, by its span: the first, when two have one span.
    places: FxHashMap<Span, usize>,
}

impl<'e> ArgumentsAt<'e> {
    /// The arguments of `e`, or `None` when `e` is not a call node.
    fn of(e: &'e mut tir::Expr) -> Option<Self> {
        let (tir::ExprKind::Call { args, .. }
        | tir::ExprKind::Struct { args, .. }
        | tir::ExprKind::Variant { args, .. }) = &mut e.kind
        else {
            return None;
        };
        let mut places = FxHashMap::default();
        for (k, arg) in args.iter().enumerate() {
            places.entry(arg.span).or_insert(k);
        }
        Some(ArgumentsAt { args, places })
    }

    /// The argument at `at`.
    fn get(&mut self, at: Span) -> Option<&mut tir::Expr> {
        let &k = self.places.get(&at)?;
        Some(&mut self.args[k])
    }
}

/// The index of a generic call, made once for each call: the join of each parameter then looks
/// only at its own arguments and bounds, not at all of them.
struct CallIndex {
    /// For each argument, the parameters that its parameter type names other than under an
    /// associated type (see `names_outside_assoc`).
    outside: Vec<Vec<usize>>,
    /// For each argument, each parameter that its parameter type names.
    everywhere: Vec<Vec<usize>>,
    /// For each parameter, the arguments whose parameter type names it other than under an
    /// associated type, in order: the members of its join.
    members: Vec<Vec<usize>>,
    /// For each parameter, the parameters that its bounds name.
    bound_named: Vec<Vec<usize>>,
    /// Whether the arguments decide each parameter.
    decided: Vec<bool>,
}

impl CallIndex {
    fn new(sig: &GenericSig<'_>, decided: &[(usize, Type)]) -> Self {
        let len = sig.declared.len();
        let named = |reach| -> Vec<Vec<usize>> {
            (sig.params.iter())
                .map(|param| param.map_or_else(Vec::new, |param| params_named(param, reach)))
                .collect()
        };
        let (outside, everywhere) = (named(Reach::OutsideAssoc), named(Reach::Everywhere));
        let mut members = vec![Vec::new(); len];
        for (i, params) in outside.iter().enumerate() {
            for &t in params {
                members[t].push(i);
            }
        }
        let bound_named = (0..len)
            .map(|t| {
                let bounds = t
                    .checked_sub(sig.owner.len())
                    .and_then(|b| sig.bounds.get(b));
                let mut named: Vec<usize> = (bounds.into_iter())
                    .flat_map(|bounds| bounds.list.iter())
                    .flat_map(Bound::all_types)
                    .flat_map(|arg| params_named(arg, Reach::Everywhere))
                    .collect();
                named.sort_unstable();
                named.dedup();
                named
            })
            .collect();
        let mut flags = vec![false; len];
        for &(t, _) in decided {
            flags[t] = true;
        }
        CallIndex {
            outside,
            everywhere,
            members,
            bound_named,
            decided: flags,
        }
    }

    /// The decided parameters that the type of the argument `i` names other than under an
    /// associated type.
    fn decided_at(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        (self.outside[i].iter().copied()).filter(|&t| self.decided[t])
    }

    /// The order in which the `decided` parameters join. A parameter whose bound names another
    /// decided one joins after it, so that the bound is closed when the members are checked
    /// against it (Q22): `T` of `fn h<T: K<U>, U>`. The first in `decided` whose bound names no
    /// parameter still to join goes next; when each one does, as in a cycle, the first goes.
    fn join_order(&self, decided: &[(usize, Type)]) -> Vec<(usize, Type)> {
        let mut at = vec![0; self.decided.len()];
        for (p, &(t, _)) in decided.iter().enumerate() {
            at[t] = p;
        }
        // For each one, how many parameters it still waits for, and which ones wait for it.
        let mut waits = vec![0_usize; decided.len()];
        let mut after = vec![Vec::new(); decided.len()];
        for (p, &(t, _)) in decided.iter().enumerate() {
            for &u in &self.bound_named[t] {
                if u != t && self.decided[u] {
                    waits[p] += 1;
                    after[at[u]].push(p);
                }
            }
        }
        let mut ready: BinaryHeap<Reverse<usize>> = (0..decided.len())
            .filter(|&p| waits[p] == 0)
            .map(Reverse)
            .collect();
        let mut done = vec![false; decided.len()];
        let mut first = 0;
        let mut order = Vec::with_capacity(decided.len());
        while order.len() < decided.len() {
            let p = if let Some(Reverse(p)) = ready.pop() {
                p
            } else {
                while done[first] {
                    first += 1;
                }
                first
            };
            done[p] = true;
            order.push(decided[p]);
            for &q in &after[p] {
                waits[q] -= 1;
                if waits[q] == 0 && !done[q] {
                    ready.push(Reverse(q));
                }
            }
        }
        order
    }
}

/// A generic call while its arguments bind its callee's parameters.
pub(super) struct Inference<'s> {
    /// The call's span.
    at: Span,
    pub(super) bindings: Bindings,
    /// Each argument once checked, in source order.
    slots: Vec<Option<Checked>>,
    /// The proof of the report, when a parameter was bound to a type that no parameter takes, or
    /// its bound failed: the call reported it.
    failed: Option<Reported>,
    /// Where each parameter was bound: the argument, or the type argument written for it.
    pub(super) origin: Origins,
    /// The bounds that the call checks as soon as a parameter is bound; none when the callee has
    /// no bound and no parameter type writes an associated type.
    early: Option<Early<'s>>,
    /// The place of each `mut` argument that checked, by its place among the arguments, until
    /// `mut_final` compares it with the parameter's final type.
    pub(super) mut_shapes: Vec<(usize, PlaceShape)>,
    /// What declares the parameters (see `GenericSig::declarer`).
    declarer: Declarer,
    /// The call's arguments, for the one that bound a parameter (see `inferred_origin`).
    args: &'s [ast::Arg],
    /// The place among `args` of the argument that the call checks now, which a binding in it
    /// records (see `Origins::set_first`).
    arg: Option<usize>,
}

impl Inference<'_> {
    /// Whether any checked argument slot failed.
    fn has_failed_slot(&self) -> bool {
        self.slots.iter().any(|s| matches!(s, Some(Err(_))))
    }
}

mod origins {
    use crate::source::Span;

    /// Where each parameter of a call was bound (see `Inference::origin`), and the place of the
    /// argument that the call checked then. The list is private, so each read goes through `get`
    /// or `arg`.
    #[derive(Clone)]
    pub(in crate::check) struct Origins(Vec<Option<(Span, Option<usize>)>>);

    impl Origins {
        /// No place yet for each of `count` parameters.
        pub(super) fn new(count: usize) -> Self {
            Self(vec![None; count])
        }

        /// Where parameter `i` was bound. Panics when `i` is not a parameter of the call.
        pub(super) fn get(&self, i: usize) -> Option<Span> {
            #[cfg(test)]
            super::ORIGIN_READS.set(super::ORIGIN_READS.get() + 1);
            self.0[i].map(|(at, _)| at)
        }

        /// The place of the argument that the call checked when parameter `i` was bound. Panics
        /// when `i` is not a parameter of the call.
        pub(super) fn arg(&self, i: usize) -> Option<usize> {
            self.0[i].and_then(|(_, arg)| arg)
        }

        /// Records that parameter `i` was bound at `at`, outside an argument.
        pub(super) fn set(&mut self, i: usize, at: Option<Span>) {
            self.0[i] = at.map(|at| (at, None));
        }

        /// Records that parameter `i` was bound at `at` while the call checked the argument at
        /// `arg`, unless it has a place already.
        pub(super) fn set_first(&mut self, i: usize, at: Span, arg: Option<usize>) {
            self.0[i].get_or_insert((at, arg));
        }

        /// Returns the raw origin entry for parameter `i`.
        pub(in crate::check) fn raw(&self, i: usize) -> Option<(Span, Option<usize>)> {
            self.0[i]
        }

        /// Restores a previously saved raw origin entry for parameter `i`.
        pub(in crate::check) fn restore(&mut self, i: usize, entry: Option<(Span, Option<usize>)>) {
            self.0[i] = entry;
        }
    }
}

use origins::Origins;

/// The argument that bound the one type parameter that `pattern` is, under its array and optional
/// layers. None for any other pattern, and for a parameter that a written type argument or the
/// context bound: neither is in an argument.
fn inferred_origin(call: &Inference<'_>, pattern: Type) -> Option<Origin> {
    #[cfg(test)]
    ORIGIN_READS.set(ORIGIN_READS.get() + 1);
    // A pattern with no type parameter has none to name: its layers are not read.
    if !pattern.has_param() {
        return None;
    }
    let mut ty = pattern;
    let (param, j) = loop {
        #[cfg(test)]
        PEELED.set(PEELED.get() + 1);
        match ty.kind() {
            TypeKind::Array(inner) | TypeKind::Optional(inner) => ty = inner,
            TypeKind::Param(param, j) => break (param, j as usize),
            _ => return None,
        }
    };
    let bound = call.origin.get(j)?;
    let arg = call.args.get(call.origin.arg(j)?)?;
    // A binding by the context while the argument is checked is not in the argument.
    let inside = arg.value.span.start() <= bound.start() && bound.end() <= arg.value.span.end();
    inside.then_some(Origin::Inferred {
        at: arg.value.span,
        param,
        ty: call.bindings.found[j]?,
    })
}

/// Whether an argument at a non-associated place of parameter `t` failed with no type, as a
/// `mut` argument that is no place.
fn failed_at_param(call: &Inference<'_>, index: &CallIndex, t: usize) -> bool {
    index.members[t]
        .iter()
        .any(|&i| matches!(&call.slots[i], Some(Err(p)) if p.ty.is_none()))
}

/// `found`, a parameter's binding, as a bound sees it: `NO_BINDING` while it is unbound or
/// rejected.
fn listed(found: Option<Type>) -> Type {
    found.filter(|&t| t != *REJECTED).unwrap_or(NO_BINDING)
}

/// The bounds a call checks as soon as the parameter they bound is bound. An argument that waits
/// for an associated type of the parameter must not meet a type that has none. A parameter whose
/// bound fails is rejected at once (see `Bindings::reject`), so no later argument is checked
/// against the type that the bound rejected. This is the only check of a bound: each binding of a
/// parameter reaches `check_early`, from the type arguments that the call writes, or from
/// `report_fresh` for an argument, the expected type and `blame_arguments`. A receiver's
/// parameters have no bound of the method to check, and `poison_broken_params` fails the call.
struct Early<'s> {
    /// Whether a parameter type writes an associated type, which `Checker::known_in` replaces.
    assoc: bool,
    /// How many of the callee's parameters its receiver binds.
    owned: usize,
    /// The bounds of the parameters after the receiver's, as `GenericSig::bounds`.
    bounds: &'s [Bounds],
    /// The type of each parameter as a bound sees it: its binding, or `NO_BINDING` while it is
    /// unbound or rejected. The first check that needs it builds it. Each later binding changes
    /// only its own entry, so the list is built once for the call.
    with: Option<Vec<Type>>,
    /// The bounds of a parameter that is bound, that name a parameter that is not bound yet, by
    /// the place of the first such parameter, which the bound waits for. Each bound has its place
    /// and its parameter's place. A binding takes only the lists of the parameters that it binds,
    /// and a bound that still names an unbound parameter goes to the list of that one. So a bound
    /// moves at most once for each parameter that it names.
    waiting: FxHashMap<usize, Vec<(usize, usize)>>,
}

impl<'s> Early<'s> {
    /// The bounds `sig`'s call checks early: none unless the callee has a bound or a parameter
    /// type writes an associated type. The second needs no bound of the callee's when the
    /// receiver binds the parameter that the type writes it through.
    fn of(sig: &GenericSig<'s>) -> Option<Early<'s>> {
        let assoc = sig.params.iter().flatten().any(|param| param.has_assoc());
        if !assoc && sig.bounds.iter().all(|b| b.list.is_empty()) {
            return None;
        }
        Some(Early {
            assoc,
            owned: sig.owner.len(),
            bounds: sig.bounds,
            with: None,
            waiting: FxHashMap::default(),
        })
    }
}

/// `checked`, an argument, made `Error` that its rule rejected when `mismatched`. A mismatched
/// argument is poisoned by its report already, and keeps that proof.
pub(super) fn mark((checked, mismatched): (Checked, bool)) -> Checked {
    debug_assert!(
        !mismatched || checked.is_err(),
        "a mismatched argument should be poisoned"
    );
    match checked {
        Err(poisoned) if mismatched => Err(mismatch_poison(poisoned.reported())),
        checked => checked,
    }
}

/// The poison of an argument that its rule rejected, with the proof of the report.
pub(super) fn mismatch_poison(reported: Reported) -> Poisoned {
    Poisoned {
        mismatch: true,
        ..Poisoned::untyped(reported)
    }
}

/// Whether `args` fit parameters `params`, each a resolved type and its label (`None` for a
/// positional one) in order: a call whose own check reports nothing of its shape.
fn fits(
    params: impl ExactSizeIterator<Item = (Option<Type>, Option<Symbol>)>,
    args: &[ast::Arg],
) -> bool {
    params.len() == args.len()
        && iter::zip(params, args)
            .all(|((ty, label), arg)| ty.is_some() && arg.label.as_ref().map(|l| l.name) == label)
}

/// Work that ranking an argument did ahead of its turn (see `rank_value`). It is kept in
/// `body.memos.ahead` by the span it was done for, until checking reaches it. It lives no longer
/// than the generic call, join or operator that ranked it (see `Checker::ranked`), nor than the
/// diagnostics and locals it made.
pub(super) enum Ahead {
    /// A method's checked receiver, or a `match`'s scrutinee.
    Receiver(Checked),
    /// An `if`'s condition, checked as a `bool` operand.
    Cond(Checked),
    /// An `if let`'s value, as `let_value` gives it.
    Let(Checked, LetValue),
    /// A block's scope, and its statements before its value.
    Block(FxHashMap<Symbol, Binding>, BlockSoFar),
    /// A multi-clause `if` condition's checked clauses, header scopes, and first error proof.
    Clauses(
        Option<Vec<tir::CondClause>>,
        Vec<FxHashMap<Symbol, Binding>>,
        Option<Reported>,
    ),
    /// A branch with a pattern, an `if let`'s first block or a `match` arm: what the pattern
    /// bound, the arm's checked guard, the scope that holds the pattern's names and the
    /// branch's statements, and its statements before its value (none for an arm whose body
    /// is not a block).
    Bound(
        LetPattern,
        Option<Checked>,
        FxHashMap<Symbol, Binding>,
        BlockSoFar,
    ),
}

/// The span covering `clauses`, from the first clause's start to the last clause's end.
pub(super) fn cond_clauses_span(clauses: &[ast::CondClause]) -> Span {
    let first = clauses
        .first()
        .expect("a condition should have at least one clause");
    let start = match first {
        ast::CondClause::Cond(expr) => expr.span.start(),
        ast::CondClause::Let { let_kw, .. } => let_kw.start(),
    };
    let end = clauses
        .last()
        .expect("a condition should have at least one clause")
        .expr()
        .span
        .end();
    Span::new(start, end)
}

/// How much a value needs the context of its call, from least to most (see `rank_value`). The
/// rank orders the values of a call. A `Concrete` value binds first. A `Literal` value takes the
/// type that the others fix. A `Waits` value takes what the call's context gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rank {
    /// Its type comes from itself.
    Concrete,
    /// Its type comes from the defaults of its integer literals, or from the arguments of a
    /// generic call that rank so. It takes the type of the others when they fix one.
    ///
    /// A generic call ranks as the arguments do that give it its type: the arguments at the
    /// places of a type parameter of its own that its declared return type names (see
    /// `Places::carried`). The `1` of `k2(1, 2)` for `fn k2<T, U>(a: T, b: U) -> U` does not give
    /// the call its type. A generic call that is not open and has no such place is `Concrete`: its
    /// arguments do not give it its type. A call of a callee that is not generic is `Concrete` too
    /// (`len_of([1])` is `i64`; `bx.get(1)` is the `T` of the receiver).
    Literal,
    /// Its type cannot come from itself: it needs the context of its call.
    Waits,
}

/// What `rank_value` finds about a value.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate fact that ranking reads of a value"
)]
pub(super) struct Ranked {
    pub(super) rank: Rank,
    /// Whether the value can make an optional by itself, which a literal beside it does not. A
    /// bare `None` can, and so can a safe call (`receiver?.method(...)`). So can a call of a
    /// generic callee whose declared return type is an optional. So can a call whose declared
    /// return type is a bare type parameter, when an argument of that type is `optional`. A
    /// block can when its tail can. An `if`, an `if let` with `else` or a `match` can when a
    /// value branch can. A context that is an optional then meets the type of the value whole,
    /// not its payload. The field is complete only for a `Literal` or `Waits` value, as ranking
    /// stops at a `Concrete` part. A `Concrete` value can carry `true` (`opt(x)` with a concrete
    /// `x`), and no reader reads it.
    pub(super) optional: bool,
    /// Whether the type of the value has an optional that a plain literal in its place would
    /// not have. It is set where `optional` is. An array literal keeps it from its elements:
    /// `[Some(2)]` holds an optional, but is not an optional element. So does a call that has an
    /// argument that holds one at a place whose declared type names a type parameter that the
    /// declared return type names too, by a path with no optional on it (see `Places::plain`):
    /// `id([Some(2)])`, `wrap(Some(2))` for `-> [T]`, and `Bx(v: Some(2))`. Not `k2(Some(1), [2])`
    /// for `fn k2<T, U>(a: T, b: U) -> U`, and not `h(1, Some(2))` for `fn h<T>(a: T, b: T?) -> T`:
    /// there the optional fills the `?` of the place. So does a call that waits for its type, when
    /// its declared type holds an optional: `mkl()` for `fn mkl<X>() -> [X?]`, and a variant
    /// through an alias that builds one: `BE.B(v: None)` and `BE.E` for `type BE<X> = Bx<X?>`. Not
    /// a call of literals, as `kp(5)` for `fn kp<Y>(y: Y) -> Pr<i64?, Y>`: its argument binds `Y`,
    /// and the optional of its declared type is not at a place that an outer call binds. The guide
    /// of a late call reads it (see `late_optional`), and joins do not.
    pub(super) holds_optional: bool,
    /// Whether the value is an optional that has an optional payload, which the value makes by
    /// itself: `Some(Some(2))`, `opt(Some(2))` for `fn opt<T>(x: T) -> T?`, and `Some(if c {
    /// Some(2) } else { None })`. Not `Some(2)`, `None`, an array or a literal. A safe call keeps
    /// it from its call, as it flattens only the optional that it adds: `m?.o(Some(2))` for
    /// `fn o<T>(self, x: T) -> T?` is nested. An optional at a place `T?` of a call that returns
    /// `T` makes the call an optional only when it is nested (see `Makes::Through`). It is set
    /// from the facts of the parts, as `optional` is.
    nested: bool,
    /// Whether the value never ends and gives no type: `todo`, a call of `panic`, a `loop` that
    /// no `break` leaves, a block that ends in a jump, or a branch of these only. Every reader but
    /// `combine_branches` reads `rank` alone, so such a value is `Concrete` for them.
    never: bool,
}

impl Ranked {
    const CONCRETE: Self = Self {
        rank: Rank::Concrete,
        optional: false,
        holds_optional: false,
        nested: false,
        never: false,
    };
    const LITERAL: Self = Self {
        rank: Rank::Literal,
        optional: false,
        holds_optional: false,
        nested: false,
        never: false,
    };
    /// A value that never ends (see `never`). It ranks `Concrete`, as it always did.
    const NEVER: Self = Self {
        never: true,
        ..Self::CONCRETE
    };
    const WAITS: Self = Self {
        rank: Rank::Waits,
        optional: false,
        holds_optional: false,
        nested: false,
        never: false,
    };

    /// `self`, but `Literal` when it waits. An array fill, an arithmetic operator and a `-` never
    /// wait for a context: with none they take their default type, as a literal does. So an
    /// argument of such a value is not a rank-2 argument, which the call could not infer a type
    /// for. Under a written context the value is still checked after the context binds.
    fn or_literal_if_waiting(self) -> Self {
        if self.rank == Rank::Waits {
            Self {
                rank: Rank::Literal,
                ..self
            }
        } else {
            self
        }
    }
}

/// The rank of a value made of `parts`, each a value that its type comes from. The rank is
/// `Waits` when every part waits, `Literal` when no part is `Concrete` and one is `Literal`,
/// else `Concrete`. It is `optional`, `holds_optional` or `nested` when a part is. The parts of
/// an operator make one value. It stops at the first `Concrete` part. The parts after it are not
/// ranked.
fn combine(parts: impl IntoIterator<Item = Ranked>) -> Ranked {
    let mut found = Ranked::WAITS;
    for part in parts {
        match part.rank {
            Rank::Concrete => return Ranked::CONCRETE,
            Rank::Literal => found.rank = Rank::Literal,
            Rank::Waits => {}
        }
        found.optional |= part.optional;
        found.holds_optional |= part.holds_optional;
        found.nested |= part.nested;
    }
    found
}

/// `combine` of the values of `branches`: each is `None` when its branch ends in an exit, else
/// the rank of its value. A value that never ends gives no type, so it counts as an exit. The
/// result never ends when no branch has a value. The iterator stays lazy: ranking a branch has
/// effects (see `tail_rank`).
fn combine_branches(branches: impl IntoIterator<Item = Option<Ranked>>) -> Ranked {
    let mut any = false;
    let values = branches.into_iter().flatten().filter(|part| !part.never);
    let found = combine(values.inspect(|_| any = true));
    if any { found } else { Ranked::NEVER }
}

/// Whether `checked`, an argument, was rejected by its parameter's type (see `mark`).
pub(super) fn mismatched(checked: &Checked) -> bool {
    matches!(checked, Err(Poisoned { mismatch: true, .. }))
}

impl Checker<'_> {
    /// `bindings.known(ty)`, with each associated type of a known type replaced by the type its
    /// conformance chose. `None` while `ty` names a parameter that is unbound, and too when a base
    /// has no conformance, which its bound check reports: the argument then waits.
    fn known(&self, bindings: &Bindings, ty: Type) -> Option<Type> {
        bindings
            .known(ty)
            .and_then(|ty| self.normalize(self.table.resolve(ty)))
    }

    /// `known` for `ty`, a parameter type of the call or a part of one: only a call whose
    /// parameter types write an associated type has any to replace.
    fn known_in(&self, call: &Inference<'_>, ty: Type) -> Option<Type> {
        match call.early {
            Some(Early { assoc: true, .. }) => self.known(&call.bindings, ty),
            _ => call.bindings.known(ty),
        }
    }

    /// `bindings.printed(ty)`, with the associated types of known types replaced.
    pub(super) fn printed(&self, bindings: &Bindings, ty: Type) -> Type {
        let printed = self.table.resolve(bindings.printed(ty));
        self.normalize(printed).unwrap_or(printed)
    }

    /// The arguments of a call of the generic `sig`, which decide its type parameters. The caller
    /// has matched the arguments to the parameters by count and label. `written` gives every type
    /// parameter that the receiver does not give; each of the others is an `Any` variable made
    /// at the call.
    ///
    /// 1. Each argument at a parameter that names a decided parameter is a member of that
    ///    parameter's join (`JoinForm::Call`). A value that is a join of its own waits (see
    ///    `takes_member`).
    /// 2. Each join decides its parameter from its members alone.
    /// 3. The arguments that wait meet the decided types (see `late_argument`), and the others
    ///    meet their parameter types.
    /// 4. The result meets `expected` at the top only (see `close_call`), and each bound is an
    ///    obligation (see `bound_obligations`).
    ///
    /// Returns the arguments in source order, the type arguments and the call's type. Returns
    /// `Error`, reported, when a parameter is left open or a join fails.
    pub(super) fn generic_call(
        &mut self,
        span: Span,
        sig: &GenericSig<'_>,
        written: (&[ast::TypeExpr], Span),
        args: &[ast::Arg],
        expected: Expectation,
    ) -> Result<(Vec<Checked>, TypeArgs, Option<Type>), Poisoned> {
        self.generic_call_mut(span, sig, written, args, expected, &mut MutParts::default())
    }

    /// `generic_call`, which gives the parts of the `mut` arguments to `parts`.
    pub(super) fn generic_call_mut(
        &mut self,
        span: Span,
        sig: &GenericSig<'_>,
        written: (&[ast::TypeExpr], Span),
        args: &[ast::Arg],
        expected: Expectation,
        parts: &mut MutParts,
    ) -> Result<(Vec<Checked>, TypeArgs, Option<Type>), Poisoned> {
        debug_assert!(
            !sig.declared.is_empty(),
            "generic call should have at least one declared type parameter"
        );
        self.ranked(|c| c.infer_call(span, sig, written, args, expected, parts))
    }

    /// The result type `ret` of a failed call of a callee with `declared` type parameters, when
    /// the call fixes it without its arguments. `owner` binds the first parameters. `named` is
    /// the type arguments that the call writes, and binds the next ones.
    ///
    /// `None` when `ret` names a parameter that only the arguments bind, and for a callee with
    /// no result type.
    ///
    /// `None` also when `bounds` holds a bound of the callee's own parameters, and a bound fails
    /// for `named`. `None` too when such a bound exists and `named` is empty: the arguments would
    /// bind it. The corrected call is `Error` in both cases. This reports nothing. A call that
    /// inference checked passes no `bounds`.
    fn fixed_result(
        &mut self,
        ret: Option<Type>,
        declared: usize,
        owner: &[Type],
        bounds: &[Bounds],
        named: &[Type],
    ) -> Option<Type> {
        let ret = ret?;
        let bounded = bounds.iter().any(|b| !b.list.is_empty());
        if !bounded && (declared == 0 || !ret.has_param()) {
            return Some(ret);
        }
        let mut bindings = Bindings::new(declared, owner);
        // A `REJECTED` written type argument binds nothing.
        for (slot, &ty) in bindings.found[owner.len()..].iter_mut().zip(named) {
            *slot = (ty != *REJECTED).then_some(ty);
        }
        if bounded && (named.is_empty() || !self.meets_bounds(bounds, owner.len(), &bindings)) {
            return None;
        }
        if ret.has_param() {
            self.known(&bindings, ret)
        } else {
            Some(ret)
        }
    }

    /// The type `ty` that a generic construction that checked builds. `None` when it names an
    /// associated type that has no choice. `held` is the result of the alias checks of the
    /// construction, which run first: when they failed, their token is the one of the type.
    /// Else the conformance of a bound reports the type, and gives no token.
    pub(super) fn built_type(
        &mut self,
        ty: Option<Type>,
        held: Result<(), Reported>,
        at: Span,
    ) -> Result<Type, Poisoned> {
        let Some(ty) = ty else {
            let reported = held.err().unwrap_or_else(|| self.proof(at)); // proof: declaration
            return Err(Poisoned::untyped(reported));
        };
        Ok(ty)
    }

    /// The poison of a failed call to a callee with `declared` type parameters and the result
    /// `ret`. `owner` holds the receiver's type arguments. `bounds` holds the bounds of the
    /// callee's own parameters. `written` holds the type arguments that the call writes.
    /// `solved` is what inference found, and `reported` proves the failure.
    ///
    /// When only the receiver failed (`parted` is false), the receiver is typed and reads as its
    /// type, so `solved` stands. Otherwise the call has a failed part, and no argument settles a
    /// parameter: the result is typed only when the receiver or a written type argument binds it.
    pub(super) fn failed_call(
        &mut self,
        (solved, parted, reported): (Option<Type>, bool, Reported),
        (ret, declared, owner, bounds): (Option<Type>, usize, &[Type], &[Bounds]),
        written: &[Type],
    ) -> Poisoned {
        match solved {
            Some(solved) if !parted => Poisoned::typed(solved, reported),
            _ => Poisoned::new(
                self.fixed_result(ret, declared, owner, bounds, written),
                reported,
            ),
        }
    }

    /// The poison of a call at `site` that fails on its count or shape. `reported` proves that
    /// failure. `declared` holds the callee's type parameters, `owner` the receiver's type
    /// arguments, `ret` the result type, and `bounds` the bounds of the callee's own parameters.
    ///
    /// When `site` writes type arguments for the callee's own parameters, `type_args` checks
    /// them here. The caller reports the count or shape error first. When the list fails, the
    /// result is untyped.
    pub(super) fn failed_counted_call(
        &mut self,
        (ret, declared, owner, bounds): (Option<Type>, &[Symbol], &[Type], &[Bounds]),
        site: Site<'_>,
        reported: Reported,
    ) -> Poisoned {
        let own = declared.get(owner.len()..).unwrap_or_default();
        // A list on a callee with no parameter of its own is reported elsewhere.
        let named = if site.written.is_empty() || own.is_empty() {
            TypeArgs::NONE
        } else {
            let Ok(named) = self.type_args(site.name, own, site.written, site.angles) else {
                return Poisoned::untyped(reported);
            };
            named
        };
        self.failed_call(
            (None, true, reported),
            (ret, declared.len(), owner, bounds),
            named.get(),
        )
    }

    /// `generic_call`, before what ranking kept is dropped. The closed form follows. Each own type
    /// parameter that the call does not write and that no `mut` argument binds is an `Any`
    /// variable of the call. The arguments at the places of such a parameter are the members
    /// of its join (`JoinForm::Call`). The join decides the parameter from them alone, before
    /// the context. The other arguments meet their parameter's type. Each bound of a decided
    /// parameter is an obligation, which runs once its type holds no open variable. The result
    /// converts to `expected` at the top only (see `close_call`).
    #[expect(
        clippy::too_many_lines,
        reason = "the steps share the call's bindings and slots; a split passes each one"
    )]
    fn infer_call(
        &mut self,
        span: Span,
        sig: &GenericSig<'_>,
        (written, angles): (&[ast::TypeExpr], Span),
        args: &[ast::Arg],
        expected: Expectation,
        parts: &mut MutParts,
    ) -> Result<(Vec<Checked>, TypeArgs, Option<Type>), Poisoned> {
        let owned = sig.owner.len();
        // A check of the call again keeps its own open form, or none.
        self.table.forget_open(span);
        let mut call = Inference {
            at: span,
            bindings: Bindings::new(sig.declared.len(), sig.owner),
            slots: args.iter().map(|_| None).collect(),
            failed: None,
            origin: Origins::new(sig.declared.len()),
            early: Early::of(sig),
            mut_shapes: Vec::new(),
            declarer: sig.declarer,
            args,
            arg: None,
        };
        // How many type arguments the call writes. They bind the result of a call that fails.
        let mut named = 0;
        if !written.is_empty() {
            let list = match self.type_args(sig.name, &sig.declared[owned..], written, angles) {
                Ok(list) => list,
                Err(reported) => {
                    self.stray(args);
                    // A list that failed binds nothing: only the receiver binds the result.
                    return Err(self.failed_call(
                        (None, true, reported),
                        (sig.ret, sig.declared.len(), sig.owner, &[]),
                        &[],
                    ));
                }
            };
            named = list.get().len();
            // `type_args` rejects each type that `report_fresh` would.
            for (i, &ty) in list.get().iter().enumerate() {
                call.bindings.found[owned + i] = Some(ty);
                call.origin.set(owned + i, written.get(i).map(|ty| ty.span));
            }
            let bound: Vec<usize> = (owned..sig.declared.len()).collect();
            self.check_early(&mut call, &bound, span, true);
        }
        // An argument at a `mut` parameter is a place. It binds the parameters that its
        // parameter names first, so that the other arguments convert to them.
        let is_mut = |i: usize| sig.mut_site.is_some_and(|site| site.muts[i]);
        if let Some(site) = sig.mut_site {
            for (i, arg) in args.iter().enumerate().filter(|&(i, _)| is_mut(i)) {
                call.arg = Some(i);
                let slot = if marked(arg) {
                    Some(self.infer_mut_arg(&mut call, arg, i, (sig.params[i], site), parts))
                } else {
                    // No `mut`: E0166 is the report, and the place still binds, so that the
                    // other arguments are no cascade.
                    self.unmarked_place(arg, i, parts, Some((&mut call, sig.params[i])))
                };
                call.arg = None;
                call.slots[i] = slot;
            }
        }
        if !call.mut_shapes.is_empty() {
            self.mut_against_context(&mut call, sig, named, expected);
        }
        // The arguments that the `mut` loop checked as places, which join nothing.
        let placed: Vec<bool> = call.slots.iter().map(Option::is_some).collect();
        // The parameters that the arguments decide, each a variable made at the call.
        let mut decided: Vec<(usize, Type)> = (owned..sig.declared.len())
            .filter(|&i| call.bindings.found[i].is_none())
            .map(|i| (i, self.table.fresh(Kind::Any, span)))
            .collect();
        for &(i, var) in &decided {
            call.bindings.found[i] = Some(var);
        }
        // The index of the call, made once: for each argument, the parameters that its parameter
        // type names, and for each parameter, the arguments whose type names it. A join then looks
        // only at its own members.
        let index = CallIndex::new(sig, &decided);
        let mut dependents_of = vec![Vec::new(); sig.declared.len()];
        for (i, params) in index.everywhere.iter().enumerate() {
            for &t in params {
                dependents_of[t].push(i);
            }
        }
        let mut deferred_tied = vec![false; args.len()];
        let mut late_wrapped = vec![false; args.len()];
        let joins = |i: usize| index.decided_at(i).next().is_some();
        let mut in_ret = vec![false; sig.declared.len()];
        if let Some(ret) = sig.ret {
            for t in params_named(ret, Reach::Everywhere) {
                in_ret[t] = true;
            }
        }
        let mut never_members = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if call.slots[i].is_some() {
                continue;
            }
            let mut checked = match sig.params[i] {
                None => mark(self.operand(&arg.value, Expectation::Poisoned)),
                Some(_)
                    if joins(i)
                        && let Some(member) = self.takes_member(&arg.value) =>
                {
                    // Close local `Int` roots after an argument whose parameters appear nowhere
                    // else in the call or its return type (rule J).
                    let isolated = index
                        .decided_at(i)
                        .all(|t| index.members[t].len() == 1 && !in_ret[t]);
                    let arg_close = isolated.then(|| self.table.enter_close());
                    let e = &arg.value;
                    let checked = read_jump(self.expr(e, member));
                    // A member that never finishes waits for its join (see `never_members` below).
                    // Its part that never finishes is found now, before a later literal's.
                    let checked = if type_of(&checked) == Some(Type::NEVER) {
                        never_members.push((i, self.never_at(e.span)));
                        checked
                    } else {
                        let checked = self.refuse_unwanted(e, checked, member, false);
                        let checked = mark(self.settled(e, checked, member));
                        self.refuse_valueless(read_jump(checked))
                    };
                    if let Some(mark) = arg_close {
                        self.table.close_held(mark);
                    }
                    checked
                }
                // A join of its own meets what the members decide (see `late_argument`).
                Some(_) if joins(i) => continue,
                // An unresolved associated type waits for the late loop to hold or check it.
                Some(param) if param.has_assoc() && self.known_in(&call, param).is_none() => {
                    continue;
                }
                Some(param) => self.known_argument(&call, i, &arg.value, param),
            };
            // A call at a place that names two or more decided parameters is closed only (Q28).
            if let Ok(e) = &mut checked
                && index.decided_at(i).nth(1).is_some()
            {
                self.forget_open_at_closed_place(e);
            }
            call.slots[i] = Some(checked);
        }
        let mut failed = None;
        // The part of a required type at the place of each parameter in the result. One walk
        // finds them, at the first join that needs them: a walk of the whole result for each
        // parameter, as in `required_join`, makes a call quadratic in its parameters.
        let mut want_parts: Option<FxHashMap<Symbol, Type>> = None;
        // The one member of a parameter's join, when it has one, which a mismatch of the result
        // names (see `close_call`): its parameter, its span, its type, and its parameter type.
        let mut lone = Vec::new();
        // The members whose parameter type also writes an associated type: the join leaves it
        // open, and it meets the argument once the parameters are decided.
        let mut tied = Vec::new();
        // The parameters whose join reported for its members that never finish, or holds one that
        // was reported.
        let mut quiet = Vec::new();
        // The parameters whose join reported its own mistake, with no poisoned member: a member
        // that never finishes is still E0043 there, as on `main`.
        let mut loud = Vec::new();
        // The members that never finish and got the report of their join's `never` type.
        let mut first_never = Vec::new();
        // Whether a member broke a bound before its join (`broken_member`).
        let mut bound_broke = false;
        // The parameters that are open for an outer join, each with its name and the arguments of
        // its members (see `OpenEntry`).
        let mut openable = Vec::new();
        // The held report of each join of an open parameter that had no candidate.
        let mut conflict: Option<(Held, Reported)> = None;
        // The arguments that fit their place with no type for any parameter: each was reported.
        let mut misfits = vec![false; args.len()];
        // The parameters with a bound whose members all leave a part open, as `[]` and `[None]`
        // do: the context gives each its type, so a bound of it reports at the call, as on `main`.
        let mut by_context = vec![false; sig.declared.len()];
        let join_order = index.join_order(&decided);
        // The place of each decided parameter in `join_order`: a later one has a larger place.
        let mut joins_at = vec![0; sig.declared.len()];
        for (n, &(t, _)) in join_order.iter().enumerate() {
            joins_at[t] = n;
        }
        // The call's type arguments, made once. The join of each parameter brings up to date only
        // the entries that it reads. `scratch` is a copy whose entries a member changes before
        // its place is filled.
        let mut with: Vec<Type> = (call.bindings.found.iter())
            .map(|&ty| self.table.resolve(listed(ty)))
            .collect();
        let mut scratch = with.clone();
        let ret_named = sig
            .ret
            .map_or_else(Vec::new, |ret| params_named(ret, Reach::Everywhere));
        let ret_outside = result_names(sig);
        // The members that are split (see `Place::Split`), and the part of each at each decided
        // parameter that its place names. The first join of a member tries the split once.
        let mut split = vec![false; args.len()];
        let mut split_tried = vec![false; args.len()];
        let mut parts: FxHashMap<(usize, usize), Type> = FxHashMap::default();
        // For each split member, the parameters whose join did not unify its part with their
        // variable. A member that is not split meets that variable in its place at each later
        // join. So a split member takes such a join as a member that is not split, and then is
        // split again.
        let mut pending: Vec<Vec<usize>> = vec![Vec::new(); args.len()];
        // Whether a split member was open at a join: then it unified each part with the variable
        // of its parameter, as the place of a member that is not split does.
        let mut linked_all = vec![false; args.len()];
        // An open member gave the variable of a later parameter a type. A member that is not
        // split meets that type in its trial at each later join, and can be a misfit there. So no
        // member is split after that.
        let mut bound_early = false;
        let mut arg_open_assoc: Vec<Option<Vec<Type>>> = vec![None; args.len()];
        let mut masked_params: Vec<Option<Type>> = vec![None; args.len()];
        let mut masked_tied: Vec<bool> = vec![false; args.len()];
        let mut pre_masked: Vec<bool> = vec![false; args.len()];
        let mut pre_with: Option<Vec<Type>> = None;
        for i in 0..args.len() {
            if !placed[i]
                && let Some(param) = sig.params[i]
                && joins(i)
                && let Some(value) = call.slots[i].as_mut()
            {
                let is_nested = self.nested_join(&args[i].value);
                arg_open_assoc[i] = self.open_assoc_leaves(value, is_nested);
                if let Some(leaves) = &arg_open_assoc[i]
                    && !param.has_assoc()
                    && index.everywhere[i].iter().all(|&k| {
                        index.decided[k]
                            || (with[k] != NO_BINDING
                                && !with[k].holds_infer()
                                && (!with[k].has_param()
                                    || matches!(with[k].kind(), TypeKind::Param(..))))
                    })
                {
                    let pw = pre_with.get_or_insert_with(|| {
                        (0u32..)
                            .zip(sig.declared)
                            .enumerate()
                            .map(|(k, (idx, &name))| {
                                if index.decided[k] || with[k].has_param() {
                                    Type::intern(TypeKind::Param(name, idx))
                                } else {
                                    with[k]
                                }
                            })
                            .collect()
                    });
                    pre_masked[i] = true;
                    let pre = param.subst(pw);
                    let masked = self.mask_place_for_open_assoc(pre, leaves);
                    if masked != pre {
                        masked_params[i] = Some(masked);
                        masked_tied[i] = true;
                    }
                }
            }
        }
        let mut one_part_unsettled = vec![false; args.len()];
        for (n, &(t, var)) in join_order.iter().enumerate() {
            let name = sig.declared[t];
            // The join before this one left its `Param` in `with`. Its variable goes back, so that
            // each entry of the result type is a type that resolves as the entry would. Only
            // `required_join` reads the result type, and it resolves what it reads. The heading
            // reads it only for a report.
            if let Some(&(before, its_var)) = n.checked_sub(1).and_then(|n| join_order.get(n)) {
                with[before] = its_var;
            }
            // A split member reads no entry of `with`.
            let reads = (index.members[t].iter())
                .filter(|&&i| !split[i] || !pending[i].is_empty() || bound_early)
                .flat_map(|&i| &index.everywhere[i])
                .chain(&index.bound_named[t]);
            for &k in reads {
                with[k] = self.table.resolve(listed(call.bindings.found[k]));
            }
            // The mark of `T`'s place: a type that the call decided before can hold a parameter of
            // the caller named `T`, which is not the place.
            let param_t = Type::intern(TypeKind::Param(name, MARK_INDEX));
            with[t] = param_t;
            let found = &call.bindings.found;
            // A split member goes back to the place that it has when it is not split: a join
            // that fails reports each member as on `main`.
            let unsplit = |c: &mut Self, scratch: &mut [Type], i: usize, at: &mut Place| {
                let (Place::Split { argument, .. }, Some(param)) = (*at, sig.params[i]) else {
                    return;
                };
                for &k in &index.everywhere[i] {
                    let now = if k == t {
                        param_t
                    } else {
                        c.table.resolve(listed(found[k]))
                    };
                    scratch[k] = match now.kind() {
                        TypeKind::Infer(_) if index.decided[k] && joins_at[k] > n => {
                            c.table.fresh(Kind::Any, argument)
                        }
                        _ => now,
                    };
                }
                let mut place = masked_params[i].unwrap_or(param).subst(scratch);
                if !pre_masked[i]
                    && let Some(leaves) = &arg_open_assoc[i]
                {
                    place = c.mask_place_for_open_assoc(place, leaves);
                }
                *at = Place::Part { place, argument };
            };
            let mut members = Vec::new();
            // The members that have a value, each with its place filled with `var`, its type and
            // its span, for the bounds of `T` (see `broken_member`).
            let mut valued = Vec::new();
            // The members whose part at `T` is still open decide nothing of it. Each takes the
            // type that the others decide, or that the context gives.
            let mut open = Vec::new();
            // The members that fit their place for no type of `T`: the span of each, its type,
            // its parameter type and the origin of that type.
            let mut misfit_at = Vec::new();
            let tied_from = tied.len();
            let mut slots = call.slots.iter_mut();
            let mut next = 0;
            for &i in &index.members[t] {
                let slot = slots.nth(i - next).expect("a member should have a slot");
                next = i + 1;
                let (Some(value), Some(param)) = (slot.as_mut(), sig.params[i]) else {
                    continue;
                };
                if placed[i] {
                    continue;
                }
                let argument = args[i].value.span;
                if misfits[i] {
                    continue;
                }
                // An argument that does not fit its place, whatever type each parameter takes, is
                // a mistake of its shape: it gets the directed report, as on main, and joins
                // nothing. A nested join is tested by the join, leaf by leaf, and so is a call
                // that waits with a held conflict. A nested join whose leaves decide nothing of
                // `T` gives the join no type: it is tested here and waits as a member that is open.
                let joins = self.nested_join(&args[i].value)
                    && self.leaves_decide(value, param.subst(&with), name);
                let eff_param = masked_params[i].unwrap_or(param);
                if !(joins || split[i] && pending[i].is_empty() && !bound_early)
                    && let Ok(e) = value.as_mut()
                    && !self.holds_conflict(e)
                    && e.ty != Type::NEVER
                {
                    let ty = e.ty;
                    for &k in &index.everywhere[i] {
                        scratch[k] = if with[k] == NO_BINDING {
                            self.table.fresh(Kind::Any, argument)
                        } else {
                            match with[k].kind() {
                                TypeKind::Infer(_) | TypeKind::Param(..) if k >= owned => {
                                    self.table.fresh(Kind::Any, argument)
                                }
                                _ => with[k],
                            }
                        };
                    }
                    let mut place = eff_param.subst(&scratch);
                    if param.has_assoc() {
                        let is_nested = self.nested_join(&args[i].value);
                        place = self.normalize_place_for_value(place, value, is_nested);
                    }
                    let masked = match &arg_open_assoc[i] {
                        Some(leaves) if !pre_masked[i] => {
                            let masked = self.mask_place_for_open_assoc(place, leaves);
                            if masked != place {
                                masked_tied[i] = true;
                            }
                            masked
                        }
                        _ => place,
                    };
                    let test_place = if param.has_assoc() {
                        assoc_open(masked)
                    } else {
                        masked
                    };
                    // A member at a place that names two or more decided parameters is split at
                    // its first join, when it converts there only by unification. Its type then
                    // keeps each part that it unified with the place: a fresh variable of each
                    // parameter that is open, as later joins take it.
                    let wide = !param.has_assoc()
                        && !std::mem::replace(&mut split_tried[i], true)
                        && index.decided_at(i).nth(1).is_some();
                    let mark = self.candidate_snapshot();
                    let steps = match value {
                        Ok(e) if wide && self.table.open_call(e).is_none() => self
                            .converts_at_top(e, test_place)
                            .then(|| self.conversion(e.ty, test_place).map(|steps| steps.len())),
                        _ => None,
                    };
                    let fits = match steps {
                        Some(steps) => steps.is_some(),
                        None => self.converts(value, test_place, false).is_some(),
                    };
                    if steps == Some(Some(0)) {
                        self.keep_candidate(mark);
                        split[i] = true;
                        for &k in index.everywhere[i].iter().filter(|&&k| index.decided[k]) {
                            parts.insert((i, k), scratch[k]);
                        }
                    } else {
                        self.rollback_candidate(mark);
                    }
                    if !fits {
                        misfits[i] = true;
                        // A `unit` that fits for no type is no value (E0043), as for a callee
                        // that is not generic.
                        if ty == Type::UNIT {
                            let cause = self.no_value_cause(
                                &args[i].value,
                                value.as_ref().ok(),
                                (ty, None),
                                false,
                            );
                            let reported = self.no_value(argument, cause);
                            failed.get_or_insert(reported);
                            continue;
                        }
                        // A nested join that decides nothing of `T` reports each leaf that does
                        // not fit, as under a written type (`let x: [[i64?]] = [1]`).
                        let origin = call.declarer.origin(i);
                        // `T` is a hole there: the leaves are checked against what no type of
                        // `T` changes, and the report shows `T` as `_`.
                        with[t] = *HOLE;
                        let shown_place = self.resolve_want(param, &with);
                        with[t] = param_t;
                        if self.nested_join(&args[i].value)
                            && let Some(reported) = self.report_misfit_leaves(
                                value
                                    .as_mut()
                                    .ok()
                                    .expect("tested value should remain Ok on misfit"),
                                shown_place,
                                origin,
                            )
                        {
                            *value = Err(Poisoned::untyped(reported));
                            failed.get_or_insert(reported);
                            continue;
                        }
                        // The report waits for the other members, which can give `T` its type.
                        misfit_at.push((argument, ty, param, origin));
                        continue;
                    }
                }
                if masked_tied[i] {
                    tied.push(i);
                }
                // A split member at its first join was split above, and has nothing pending.
                if split[i] && pending[i].is_empty() && !bound_early {
                    let part = *parts
                        .get(&(i, t))
                        .expect("a split member should have its part");
                    if self.decides_nothing(part, var, var) {
                        open.push((var, part, argument, i, true));
                    } else {
                        valued.push((var, part, argument));
                        let at = Place::Split { part, argument };
                        let label = argument;
                        members.push((i, JoinMember { value, at, label }));
                    }
                    continue;
                }
                with[t] = var;
                let filled = param.subst(&with);
                with[t] = param_t;
                // A nested join decides by its leaves, which the join walks, and a call that waits
                // with a held conflict by its open form.
                if let Some(ty) = type_of(value)
                    && ty != Type::NEVER
                    && !joins
                    && !value.as_mut().is_ok_and(|e| self.holds_conflict(e))
                    && self.decides_nothing(ty, filled, var)
                {
                    open.push((filled, ty, argument, i, false));
                    continue;
                }
                if let Ok(e) = value.as_ref()
                    && e.ty != Type::NEVER
                {
                    let ty = e.ty;
                    let masked = if let Some(eff) = masked_params[i] {
                        with[t] = var;
                        let masked = eff.subst(&with);
                        with[t] = param_t;
                        masked
                    } else if let Some(leaves) = &arg_open_assoc[i]
                        && !pre_masked[i]
                    {
                        self.mask_place_for_open_assoc(filled, leaves)
                    } else {
                        filled
                    };
                    // An associated type in the place takes the member's part there.
                    valued.push((assoc_open(masked), ty, argument));
                }
                // Each member has its own part at a parameter whose join comes later: a conflict
                // there belongs to the join of that parameter, not to the join of `T`.
                for &k in &index.everywhere[i] {
                    scratch[k] = match with[k].kind() {
                        TypeKind::Infer(_) if index.decided[k] && joins_at[k] > n => {
                            self.table.fresh(Kind::Any, argument)
                        }
                        _ => with[k],
                    };
                }
                let mut place = eff_param.subst(&scratch);
                let mut needs_tied = place.has_assoc() || masked_params[i].is_some();
                if place.has_assoc() {
                    let is_nested = self.nested_join(&args[i].value);
                    place = self.normalize_place_for_value(place, value, is_nested);
                }
                if !pre_masked[i]
                    && let Some(leaves) = &arg_open_assoc[i]
                {
                    let masked = self.mask_place_for_open_assoc(place, leaves);
                    if masked != place {
                        place = masked;
                        needs_tied = true;
                    }
                }
                let place = if needs_tied {
                    tied.push(i);
                    assoc_open(place)
                } else {
                    place
                };
                let at = if place == with[t] {
                    Place::Whole
                } else {
                    Place::Part { place, argument }
                };
                members.push((
                    i,
                    JoinMember {
                        value,
                        at,
                        label: argument,
                    },
                ));
            }
            // Only a bound reads it. The resolve walks each member's whole type, which can name
            // each parameter of the call.
            let bounded = (sig.bounds.get(t - sig.owner.len())).is_some_and(|b| !b.list.is_empty());
            // A nested join, as `[n]`, has an open type of its own until the join: its leaves
            // tell whether it decides `t`.
            by_context[t] = bounded
                && (!open.is_empty() || !members.is_empty())
                && (members.iter_mut()).all(|(i, m)| {
                    let ty = if self.nested_join(&args[*i].value) {
                        let at = m.at;
                        let member = JoinMember {
                            value: &mut *m.value,
                            at,
                            label: m.label,
                        };
                        self.join_type(&mut [member], Some(name), None)
                    } else {
                        type_of(m.value)
                    };
                    ty.is_some_and(|ty| self.table.resolve(ty).holds_infer())
                });
            if let [(i, member)] = members.as_slice()
                && open.is_empty()
                && let Some(ty) = type_of(member.value)
            {
                lone.push((t, member.label, ty, sig.params[*i]));
                if matches!(member.at, Place::Whole) {
                    self.note_lone_arg(span, sig.ret, (t, member.label, ty));
                }
            }
            // A lone member that leaves `T` open takes the place of the call's result.
            if members.is_empty()
                && let [(filled, ty, argument, _, false)] = open[..]
                && filled == var
            {
                self.note_lone_arg(span, sig.ret, (t, argument, ty));
            }
            // Unifies the parts of the split member `i` with the variables of the parameters in
            // `ks`. A place that is not split does this at its next join.
            let link = |c: &mut Self, i: usize, ks: &[usize]| -> (bool, Option<Reported>) {
                let mut linked = true;
                let mut occurs = None;
                for &k in ks {
                    let part = *parts
                        .get(&(i, k))
                        .expect("a split member should have its part");
                    let now = c.table.resolve(listed(found[k]));
                    if !c.unify(now, part) {
                        linked = false;
                        if occurs.is_none() {
                            occurs = c.report_occurs_conflict(args[i].value.span, now, part);
                        }
                    }
                }
                (linked, occurs)
            };
            // The closed call checks a bound of `T` before its join (Q22): E0154 at a member that
            // breaks it poisons the call, and the join adds no conflict. A bound of each parameter
            // is checked, as on `main`, also after another parameter broke its own.
            let broke = (failed.is_none() || bound_broke)
                .then(|| self.broken_member(sig, (t, var), &mut with, &valued))
                .flatten();
            with[t] = param_t;
            // A misfit is reported after the bound check. After a broken bound, the rejected `T`
            // meets each type, as on `main`: only a misfit with no open part is still wrong there.
            if broke.is_some() {
                with[t] = var;
                let mut kept = Vec::new();
                for misfit in misfit_at {
                    let (at, ty, param, _) = misfit;
                    let want = self.resolve_want(param, &with);
                    if !(self.table.default_open(self.table.resolve(ty))).holds_infer()
                        || self.blamed_part(at, want).is_some()
                    {
                        kept.push(misfit);
                    }
                }
                misfit_at = kept;
                with[t] = param_t;
            }
            if !misfit_at.is_empty() {
                for (i, m) in &mut members {
                    unsplit(self, &mut scratch, *i, &mut m.at);
                }
                let mut whole: Vec<JoinMember<'_>> = (members.iter_mut())
                    .map(|(_, m)| JoinMember {
                        value: &mut *m.value,
                        at: m.at,
                        label: m.label,
                    })
                    .collect();
                let reported = self.report_misfits(
                    &misfit_at,
                    (name, t, var, broke.is_some()),
                    &mut with,
                    &mut whole,
                );
                with[t] = param_t;
                if let Some(reported) = reported {
                    failed.get_or_insert(reported);
                }
            }
            if let Some(reported) = broke {
                self.table.poison(var);
                failed = Some(reported);
                quiet.push(t);
                bound_broke = true;
                let open_members = open.iter().map(|&(.., i, _)| i);
                for i in members.iter().map(|&(i, _)| i).chain(open_members) {
                    if split[i] {
                        pending[i].push(t);
                    }
                }
                continue;
            }
            let of: Vec<usize> = members.iter().map(|&(i, _)| i).collect();
            let mut members: Vec<JoinMember<'_>> = members.into_iter().map(|(_, m)| m).collect();
            // The result type with `T` in it, when `T` has a place there that no associated type
            // ties: the open form takes `T` from it.
            let ret_t = (sig.ret).filter(|_| tied.len() == tied_from && ret_outside[t]);
            if let Some(first) = members.first().map(|member| member.label) {
                let returns = |c: &mut Self| {
                    let ret = (sig.ret).filter(|&ret| ret != with[t] && ret_outside[t])?;
                    let mut now = with.clone();
                    for &k in &ret_named {
                        now[k] = c.table.resolve(listed(found[k]));
                    }
                    now[t] = with[t];
                    Some(ret.subst(&now))
                };
                let heading = Heading {
                    head: sig.name.span,
                    whole: span,
                    returns: None,
                };
                // A poisoned member was reported: the others that never finish add no report. A
                // member that never finishes, and failed only inside, is no such member: a valid
                // jump makes it `never`, as `{ if c { break }; return 1 }`.
                let held = (members.iter()).find_map(|m| {
                    let poisoned = m.value.as_ref().err()?;
                    (poisoned.ty != Some(Type::NEVER)).then(|| poisoned.reported())
                });
                let form = JoinForm::Call { param: name };
                // A call that failed already reports nothing more against `want`.
                let mut joined =
                    |c: &mut Self, members: &mut [JoinMember<'_>]| match (expected, ret_t) {
                        (Expectation::Required(want, _), Some(ret)) if failed.is_none() => {
                            // A closed form that takes the part of `want` converts, as
                            // `required_join` finds by a walk of the whole result. The
                            // declared result has each parameter at the place of `with`.
                            let parts = want_parts.get_or_insert_with(|| c.result_parts(ret, want));
                            if let Some(&part) = parts.get(&name)
                                && c.closed_takes(members, name, part)
                            {
                                return Expectation::Member;
                            }
                            let at = (t, var, sig.bounds.get(t - owned));
                            c.required_join(members, at, (ret, &with), want)
                        }
                        _ => Expectation::Member,
                    };
                let mut expected_here = joined(self, &mut members);
                if members.iter().any(|m| matches!(m.at, Place::Split { .. })) {
                    let required = match expected_here {
                        Expectation::Required(ty, _) => Some(ty),
                        _ => None,
                    };
                    if self.join_type(&mut members, Some(name), required).is_none() {
                        for (m, &i) in members.iter_mut().zip(&of) {
                            unsplit(self, &mut scratch, i, &mut m.at);
                        }
                        expected_here = joined(self, &mut members);
                    }
                }
                let before: Vec<Option<Type>> = members.iter().map(JoinMember::ty).collect();
                // Under `Member`, a join with no candidate waits for the outer join, which can
                // open the call (review sol 4). Its report is held until then.
                let waits = expected == Expectation::Member
                    && ret_t.is_some()
                    && open.is_empty()
                    && failed.is_none()
                    && of.len() == dependents_of[t].len()
                    && !of
                        .iter()
                        .any(|&i| sig.params[i].is_some_and(Type::has_assoc));
                let super::join::JoinOutcome {
                    result,
                    waiting,
                    one_part,
                    deferred,
                } = self.join_form_holding(
                    form,
                    (heading, returns),
                    &mut members,
                    (expected_here, None),
                    waits,
                );
                if one_part {
                    for &i in &of {
                        one_part_unsettled[i] = true;
                    }
                } else if matches!(result, Ok(ty) if ty != Type::NEVER) {
                    for (m, &i) in members.iter().zip(&of) {
                        if !matches!(m.at, Place::Split { .. }) {
                            one_part_unsettled[i] = false;
                        }
                    }
                }
                if let (Some(waiting), Err(poisoned)) = (waiting, &result) {
                    match &mut conflict {
                        Some((all, _)) => all.absorb(waiting),
                        None => conflict = Some((waiting, poisoned.reported())),
                    }
                    for &i in of.iter().filter(|&&i| split[i]) {
                        pending[i].push(t);
                    }
                    openable.push((t, name, of));
                    continue;
                }
                // A join that settled no member unified no part of a split member.
                if one_part || !matches!(result, Ok(ty) if ty != Type::NEVER) {
                    for &i in of.iter().filter(|&&i| split[i]) {
                        pending[i].push(t);
                    }
                }
                match result {
                    Ok(Type::NEVER) if let Some(reported) = held => {
                        self.table.poison(var);
                        failed.get_or_insert(reported);
                        quiet.push(t);
                    }
                    // `never` binds no type parameter: each member never finishes.
                    // The first member gets the report, and each other member E0043, as on `main`.
                    Ok(Type::NEVER) => {
                        quiet.push(t);
                        loud.push(t);
                        if !first_never.contains(&of[0]) {
                            first_never.push(of[0]);
                            let at = (never_members.iter())
                                .find(|&&(i, _)| i == of[0])
                                .map_or(first, |&(_, at)| at);
                            let ty = self.type_name(Type::NEVER);
                            let reported = self.error(DiagnosticKind::TypeArgument { ty, at });
                            failed.get_or_insert(reported);
                        }
                    }
                    Ok(ty) => {
                        if !self.unify(var, ty) {
                            // The join of an earlier parameter bound it through a shared argument.
                            if let Some(reported) = self.report_occurs_conflict(first, var, ty) {
                                self.table.poison(var);
                                quiet.push(t);
                                failed.get_or_insert(reported);
                            } else {
                                failed.get_or_insert_with(|| self.proof(first)); // proof: quiet reader
                            }
                        }
                        // A nested join knows only now whether its value is a valueless `if`.
                        for (m, &i) in members.iter_mut().zip(&of) {
                            if self.nested_join(&args[i].value)
                                && let Some(reported) = self.refuse_settled_valueless(m.value)
                            {
                                failed.get_or_insert(reported);
                            }
                        }
                        // A member that went back to its place unified each part there.
                        if !one_part {
                            for (m, &i) in members.iter().zip(&of).filter(|&(_, &i)| split[i]) {
                                let ks = std::mem::take(&mut pending[i]);
                                if matches!(m.at, Place::Split { .. })
                                    && let (_, Some(reported)) = link(self, i, &ks)
                                {
                                    failed.get_or_insert(reported);
                                }
                            }
                        }
                        // shortcut: a parameter whose closed join wraps a member is closed only,
                        // so that no member takes two wraps; keep each member's own type in the
                        // entry to open it too.
                        let wrapped = (members.iter().zip(&before)).any(|(m, &own)| {
                            own.is_some_and(|own| {
                                let want = target(m.at, Some(name), ty);
                                self.table.resolve(own) != self.table.resolve(want)
                            })
                        });
                        if !one_part
                            && !deferred
                            && expected == Expectation::Member
                            && ret_t.is_some()
                            && open.is_empty()
                            && !wrapped
                        {
                            openable.push((t, name, of));
                        }
                    }
                    Err(poisoned) => {
                        self.table.poison(var);
                        failed.get_or_insert_with(|| poisoned.reported());
                        quiet.push(t);
                        if held.is_none() {
                            loud.push(t);
                        }
                    }
                }
            }
            // A split member that took this join as one that is not split unified each part.
            // Unify shallower wrapper parameter slots first so `T` precedes `T?` / `T | E`.
            open.sort_by_key(|&(filled, ..)| self.wrapper_depth(filled));
            for (filled, ty, at, i, split_here) in open {
                let pending = std::mem::take(&mut pending[i]);
                // The first time, a split member links each part, which can bind a later one.
                let all = split_here && !std::mem::replace(&mut linked_all[i], true);
                let (linked, link_occurs) = match (split_here, all) {
                    (false, _) => (true, None),
                    (true, false) => link(self, i, &pending),
                    (true, true) => {
                        let decided = (index.everywhere[i].iter()).filter(|&&k| index.decided[k]);
                        link(self, i, &decided.copied().collect::<Vec<_>>())
                    }
                };
                let is_nested = !split_here && self.nested_join(&args[i].value);
                let mut nested_reported = None;
                let mut unified = if is_nested {
                    if let Some(Ok(expr)) = call.slots[i].as_mut() {
                        let target = self.table.resolve(filled);
                        let mark = self.candidate_snapshot();
                        if self.converts_at(expr, target).is_some() {
                            self.rollback_candidate(mark);
                            if let Err(reported) = self.settle_at(expr, target) {
                                failed.get_or_insert(reported);
                            }
                            true
                        } else {
                            self.rollback_candidate(mark);
                            let occurs_mark = self.candidate_snapshot();
                            let nested_leaf = self.find_nested_occurs(expr, target);
                            self.rollback_candidate(occurs_mark);
                            let origin = call.declarer.origin(i);
                            nested_reported = nested_leaf
                                .and_then(|(leaf_at, want, got)| {
                                    self.report_occurs_conflict(leaf_at, want, got)
                                })
                                .or_else(|| self.report_misfit_leaves(expr, target, origin))
                                .or_else(|| {
                                    let shown_target = self.table.default_open(target);
                                    let found = self.shown_against(expr.ty, shown_target);
                                    let d = self.mismatch(at, None, shown_target, found, origin);
                                    Some(self.diagnostics.error(d))
                                });
                            false
                        }
                    } else {
                        self.unify(filled, ty)
                    }
                } else {
                    self.unify(filled, ty)
                };
                if !unified
                    && !split_here
                    && !is_nested
                    && let Some(inner) = self.one_layer(self.table.resolve(filled))
                {
                    let mark = self.table.snapshot();
                    if self.unify(inner, ty) {
                        unified = true;
                        let slot = call.slots[i]
                            .take()
                            .expect("an open member should have its slot");
                        let target = self.table.resolve(filled);
                        let lifted = slot.and_then(|expr| self.lift(expr, target));
                        if let Err(poisoned) = &lifted {
                            failed.get_or_insert_with(|| poisoned.reported());
                        }
                        call.slots[i] = Some(lifted);
                    } else {
                        self.table.rollback(mark);
                    }
                }
                if !(linked && unified) {
                    let occurs = link_occurs.or(nested_reported).or_else(|| {
                        (!unified)
                            .then(|| self.report_occurs_conflict(at, filled, ty))
                            .flatten()
                    });
                    if let Some(reported) = occurs {
                        self.table.poison(var);
                        quiet.push(t);
                        failed.get_or_insert(reported);
                    } else {
                        failed.get_or_insert_with(|| self.proof(at)); // proof: quiet reader
                    }
                }
                if !split_here || all {
                    bound_early |= (index.everywhere[i].iter()).any(|&k| {
                        index.decided[k]
                            && joins_at[k] > n
                            && !matches!(
                                self.table.resolve(listed(call.bindings.found[k])).kind(),
                                TypeKind::Infer(_)
                            )
                    });
                }
            }
        }
        for &(i, var) in &decided {
            call.bindings.found[i] = Some(self.table.resolve(var));
        }
        // A member that never finishes beside one that has a value is E0043, as a value.
        let mut hushed = vec![false; sig.declared.len()];
        for &t in quiet.iter().filter(|t| !loud.contains(t)) {
            hushed[t] = true;
        }
        for (i, at) in never_members {
            if !first_never.contains(&i) && !index.outside[i].iter().any(|&t| hushed[t]) {
                let reported = self.no_value(at, NoValueCause::Never);
                failed.get_or_insert(reported);
                call.slots[i] = Some(Err(Poisoned::untyped(reported)));
            }
        }
        for (i, &unsettled) in one_part_unsettled.iter().enumerate() {
            if unsettled {
                tied.push(i);
            }
        }
        if failed.or(call.failed).is_none() && !tied.is_empty() {
            tied.sort_unstable();
            tied.dedup();
            let listed = listed_all(&call);
            for i in tied {
                let (Some(ty), Some(param)) =
                    (call.slots[i].as_ref().and_then(type_of), sig.params[i])
                else {
                    continue;
                };
                let want = self
                    .known_in(&call, param)
                    .or_else(|| self.subst_open(param, &listed));
                let Some(want) = want.and_then(|ty| self.normalize_for_deferred(ty)) else {
                    continue;
                };
                let Some(mut ty) = self.normalize_for_deferred(ty) else {
                    continue;
                };
                let mut pending = self.table.open_assocs_to_watch(want, ty);
                let mut watch = pending.take_next(&self.table);
                let settles_now = one_part_unsettled[i]
                    && watch.is_some()
                    && call.slots[i].as_mut().is_some_and(|slot| {
                        let mark = self.candidate_snapshot();
                        let ok = self.converts(slot, want, false).is_some();
                        self.rollback_candidate(mark);
                        ok
                    });
                if !settles_now
                    && watch.is_some()
                    && self.nested_join(&args[i].value)
                    && self.table.is_open_any(ty)
                {
                    // An enclosing parameter join left this nested join unsettled because its
                    // branches disagreed outside that parameter: run its own join before deferring.
                    let at = args[i].value.span;
                    let (form, head) = self
                        .own_join(&args[i].value)
                        .unwrap_or((JoinForm::Array, at));
                    let heading = Heading {
                        head,
                        whole: at,
                        returns: None,
                    };
                    let slot = call.slots[i]
                        .as_mut()
                        .expect("a tied member should have its value");
                    let mut member = [JoinMember {
                        value: slot,
                        at: Place::Whole,
                        label: at,
                    }];
                    match self.join_form(form, heading, &mut member, Expectation::None, None) {
                        Ok(settled) => {
                            let Some(settled) = self.normalize_for_deferred(settled) else {
                                continue;
                            };
                            ty = settled;
                            pending = self.table.open_assocs_to_watch(want, ty);
                            watch = pending.take_next(&self.table);
                        }
                        Err(poisoned) => {
                            failed.get_or_insert_with(|| poisoned.reported());
                            continue;
                        }
                    }
                }
                if !settles_now && let Some(watch) = watch {
                    if !self.table.pair_reported_open(want, ty) {
                        self.defer_tied_arg(
                            watch,
                            TiedArgCheck {
                                at: args[i].value.span,
                                tys: [want, ty],
                                origin: call.declarer.origin(i),
                                wrapped: false,
                                pending,
                            },
                        );
                        deferred_tied[i] = true;
                    }
                    continue;
                }
                if self.nested_join(&args[i].value) || one_part_unsettled[i] {
                    let at = args[i].value.span;
                    let origin = call.declarer.origin(i);
                    if !settles_now && self.nested_join(&args[i].value) {
                        let slot = call.slots[i]
                            .as_mut()
                            .expect("a tied member should have its slot");
                        if (arg_open_assoc[i].is_some()
                            || self.table.holds_open_any(ty)
                                && self.open_assoc_leaves(slot, true).is_some())
                            && let Ok(expr) = slot
                        {
                            match self.settle_nested_open_assoc(expr, want, origin, at) {
                                Ok(deferred) => deferred_tied[i] |= deferred,
                                Err(reported) => {
                                    failed.get_or_insert(reported);
                                }
                            }
                            continue;
                        }
                    }
                    // `[x; n]` is the one nested join with no form of its own: its value is
                    // an element.
                    let (form, head) = self
                        .own_join(&args[i].value)
                        .unwrap_or((JoinForm::Array, at));
                    let heading = Heading {
                        head,
                        whole: at,
                        returns: None,
                    };
                    let slot = call.slots[i]
                        .as_mut()
                        .expect("a tied member should have its value");
                    let mut member = [JoinMember {
                        value: slot,
                        at: Place::Whole,
                        label: at,
                    }];
                    match self.join_form(
                        form,
                        heading,
                        &mut member,
                        Expectation::Required(want, origin),
                        None,
                    ) {
                        Ok(_) if self.bare_variable(want) => {
                            let slot = call.slots[i]
                                .take()
                                .expect("a tied member should have its slot");
                            let (closed, _) = self.close(
                                &args[i].value,
                                slot,
                                Expectation::Required(want, origin),
                            );
                            if let Err(poisoned) = &closed {
                                failed.get_or_insert_with(|| poisoned.reported());
                            }
                            call.slots[i] = Some(closed);
                        }
                        Ok(_) => {}
                        Err(poisoned) => {
                            failed.get_or_insert_with(|| poisoned.reported());
                        }
                    }
                    continue;
                }
                if !self.unify(want, ty) {
                    let origin = call.declarer.origin(i);
                    let shown_want = self.table.default_open(want);
                    let found = self.shown_against(ty, shown_want);
                    let d = self.mismatch(args[i].value.span, None, shown_want, found, origin);
                    failed.get_or_insert_with(|| self.diagnostics.error(d));
                }
            }
        }
        // An argument that is still to check takes the whole context as its guide: the widest type
        // that it can meet.
        let late = call.slots.iter().any(Option::is_none);
        let mut met = if failed.is_none() && late {
            self.meet_context(&call, sig, &decided, (expected, true))
        } else {
            None
        };
        for &(i, var) in &decided {
            call.bindings.found[i] = Some(self.table.resolve(var));
        }
        let guided_with = if (expected == Expectation::Member
            || expected.ty().is_some_and(Type::holds_infer)
            || self.open_let_call(&call, sig, expected))
            && failed.is_none()
            && let Some((guide, mode)) = self.pick_guide(call.at)
        {
            self.guided_call_bindings(&call, sig, guide, mode)
                .map(|with| (with, mode))
        } else {
            None
        };
        // An argument that is a join of its own, or whose parameter type is an associated type of
        // a decided parameter. One whose type comes from its literals goes first: it decides what
        // one that waits for its context meets.
        let mut order: Vec<(bool, usize)> = (0..args.len())
            .filter(|&i| call.slots[i].is_none())
            .map(|i| (self.sibling_waits(&args[i].value), i))
            .collect();
        order.sort_unstable();
        let outer_waits = self.outer_waits(&call, sig, expected);
        let mut held_ranges: Vec<std::ops::Range<usize>> = Vec::new();
        let mut late_joins: Vec<(usize, Type)> = Vec::new();
        for (waits, i) in order {
            let arg = &args[i];
            let param =
                sig.params[i].expect("an argument with no parameter type should be checked");
            let guided_arg = guided_with.as_ref().and_then(|(with, mode)| {
                let ty = param.subst(with);
                let arg_mode = if self.body.hints.flags.safe_call != Some(call.at)
                    && sig.ret == Some(param)
                    && let TypeKind::Param(_, t) = param.kind()
                    && call.bindings.found[t as usize]
                        .is_none_or(|bound| self.table.is_open_any(self.table.resolve(bound)))
                {
                    *mode
                } else {
                    mode.inside_container()
                };
                (!ty.holds_hole()).then_some((arg.value.span, ty, arg_mode))
            });
            // A method call that waits for its context to pick a method, at a bare parameter that
            // nothing decides: the call cannot infer that parameter, as on `main`. In a member or
            // open-`let` call whose result names the parameter, the join or later uses give it
            // (`id(b.opt(true)) == o`). That holds unless several methods answer the method call.
            // A block gives its value's context to that value.
            let value = block_value(&arg.value);
            if waits
                && failed.is_none()
                && guided_arg.is_none()
                && matches!(value.kind, ast::ExprKind::MethodCall { .. })
                && let TypeKind::Param(_, t) = param.kind()
                && let Ok(found) = decided.binary_search_by_key(&(t as usize), |&(k, _)| k)
                && let (t, var) = decided[found]
                && (!outer_waits
                    || !sig.ret.is_some_and(|ret| names_outside_assoc(ret, t))
                    || self.block_picks_by_context(&arg.value))
                && let open = self.table.resolve(var)
                && matches!(open.kind(), TypeKind::Infer(_))
                && self.table.default_open(open) == open
            {
                failed = Some(self.cannot_infer(sig, t));
                self.table.poison(var);
                quiet.push(t);
                hushed[t] = true;
                call.slots[i] = Some(mark(self.operand(&arg.value, Expectation::Poisoned)));
                continue;
            }
            // A poisoned member poisoned the parameter, or a poisoned context the call: the
            // argument reports its own mistakes only. A part at a parameter that no failure
            // reached still meets that parameter, as on `main`.
            if expected == Expectation::Poisoned
                || index.decided_at(i).all(|t| hushed[t]) && index.decided_at(i).any(|t| hushed[t])
            {
                call.slots[i] = Some(mark(self.operand(&arg.value, Expectation::Poisoned)));
                continue;
            }
            if joins(i) {
                let mut arg_late_member = false;
                let checked = self.with_pick_guide(guided_arg, |c| {
                    c.late_argument(
                        &call,
                        i,
                        &arg.value,
                        (param, expected),
                        (
                            &mut deferred_tied[i],
                            &mut late_wrapped[i],
                            &mut arg_late_member,
                        ),
                    )
                });
                if arg_late_member && self.nested_join(&arg.value) {
                    late_joins.push((i, param));
                }
                // A poisoned argument decides nothing, and its report is the call's. A parameter
                // that it leaves open is poisoned, so a later argument there reports only its own
                // mistakes, as on `main`.
                if let Err(poisoned) = &checked {
                    failed.get_or_insert_with(|| poisoned.reported());
                    for t in index.decided_at(i) {
                        let Ok(found) = decided.binary_search_by_key(&t, |&(k, _)| k) else {
                            continue;
                        };
                        let var = decided[found].1;
                        let open = self.table.resolve(var);
                        if matches!(open.kind(), TypeKind::Infer(_))
                            && self.table.default_open(open) == open
                        {
                            self.table.poison(var);
                            quiet.push(t);
                            hushed[t] = true;
                        } else if open.holds_infer() {
                            self.table.poison_any(open);
                        }
                    }
                }
                call.slots[i] = Some(checked);
                continue;
            }
            call.slots[i] = Some(match self.known_in(&call, param) {
                Some(_) => self.known_argument(&call, i, &arg.value, param),
                // An associated type of a parameter that nothing decides: the call reports
                // that parameter (see `close_call`).
                None if let want = param.subst(&listed_all(&call))
                    && self.table.resolve(want).holds_infer() =>
                {
                    if !self.table.reported_open(want)
                        && (outer_waits || !self.table.holds_non_local_any(want))
                    {
                        // The join, an open local, or an open integer decides the parameter.
                        // Hold the argument now so `settle_held` checks it once the type settles.
                        let at = arg.value.span;
                        let range_start = self.table.held_len();
                        let held_id = self.table.fresh_held_id();
                        self.push_break_node(BreakStashKind::Held { id: held_id });
                        let value = self.value(&arg.value, Expectation::Member);
                        self.pop_break_node();
                        if value.is_err() {
                            self.record_dropped_held(at);
                        }
                        let exits = value.as_ref().is_ok_and(tir::Expr::exits);
                        let has_move = value.as_ref().is_ok_and(tir::Expr::has_move);
                        self.table.hold_with_id(held_id, at, want, value);
                        held_ranges.push(range_start..self.table.held_len());
                        Ok(tir::Expr::placeholder(want, at, exits, has_move))
                    } else {
                        mark(self.operand(&arg.value, Expectation::Poisoned))
                    }
                }
                // An associated type with no choice: the conformance reported it.
                None => {
                    failed.get_or_insert_with(|| self.proof(span)); // proof: declaration
                    mark(self.operand(&arg.value, Expectation::Poisoned))
                }
            });
        }
        if failed.is_none() && met.is_none() {
            met = self.meet_context(&call, sig, &decided, (expected, false));
        }
        let mut failed = failed.or(call.failed);
        if failed.is_none() {
            let mut closed_by_target = vec![false; sig.declared.len()];
            for &(i, param) in &late_joins {
                let target = self.table.resolve(param.subst(&listed_all(&call)));
                let target = self.normalize_open(target).unwrap_or(target);
                let at = args[i].value.span;
                let (form, head) = self
                    .own_join(&args[i].value)
                    .unwrap_or((JoinForm::Array, at));
                let heading = Heading {
                    head,
                    whole: at,
                    returns: None,
                };
                let slot = call.slots[i]
                    .as_mut()
                    .expect("a late-join argument of a non-failed call should be checked");
                let mut member = [JoinMember {
                    value: slot,
                    at: Place::Whole,
                    label: at,
                }];
                let mark = self.candidate_snapshot();
                let needs_target = self
                    .join_type(&mut member, None, None)
                    .is_some_and(|own| !self.unify(target, own));
                self.rollback_candidate(mark);
                let join_expected = if needs_target {
                    Expectation::Required(target, call.declarer.origin(i))
                } else {
                    Expectation::None
                };
                match self.join_form(form, heading, &mut member, join_expected, None) {
                    Ok(settled) => {
                        let mut close_target = needs_target;
                        if !self.unify(target, settled) {
                            let origin = call.declarer.origin(i);
                            let slot = call.slots[i].take().expect(
                                "a late-join argument of a non-failed call should be checked",
                            );
                            let (closed, _) = self.close(
                                &args[i].value,
                                slot,
                                Expectation::Required(target, origin),
                            );
                            let err = closed.as_ref().err().map(Poisoned::reported);
                            call.slots[i] = Some(closed);
                            if let Some(reported) = err {
                                failed = Some(reported);
                                break;
                            }
                            late_wrapped[i] = true;
                            close_target = true;
                        }
                        if close_target {
                            for t in index.decided_at(i) {
                                closed_by_target[t] = true;
                            }
                            openable.retain(|&(k, _, _)| !closed_by_target[k]);
                        } else if expected == Expectation::Member
                            && !late_wrapped[i]
                            && let Some(ret) = sig.ret
                        {
                            for t in index.decided_at(i) {
                                if !closed_by_target[t]
                                    && names_outside_assoc(ret, t)
                                    && !openable.iter().any(|&(k, _, _)| k == t)
                                {
                                    openable.push((t, sig.declared[t], index.members[t].clone()));
                                }
                            }
                        }
                    }
                    Err(poisoned) => {
                        failed = Some(poisoned.reported());
                        break;
                    }
                }
            }
        }
        // A broken parameter that nothing decided poisons the call, as on `main`: the arguments
        // and the context are checked first, so a call that decides each parameter does not look
        // at the names.
        let mut unbound = vec![false; sig.declared.len()];
        let mut leaves_open = false;
        for &(t, var) in &decided {
            let ty = self.table.resolve(var);
            leaves_open |= ty.holds_infer();
            unbound[t] =
                matches!(ty.kind(), TypeKind::Infer(_)) && self.table.default_open(ty) == ty;
        }
        let broken = poison_broken_params(&mut call.bindings, sig.declared, leaves_open, &unbound);
        if broken {
            // `unbound` holds an open variable, so only a poisoned parameter is `NO_BINDING`.
            let poisoned = |t: usize| unbound[t] && call.bindings.found[t] == Some(NO_BINDING);
            for &(_, var) in decided.iter().filter(|&&(t, _)| poisoned(t)) {
                self.table.poison(var);
            }
            decided.retain(|&(t, _)| !poisoned(t));
        }
        // A broken parameter fails the call, but another one that nothing decides is still E0050.
        if failed.is_none() {
            match self.close_call(
                &mut call,
                sig,
                (&index, &decided, &lone),
                (expected, met),
                named,
            ) {
                Ok(()) => {}
                // A mismatch, or a misfit that the code using the value reports.
                Err(poisoned) if poisoned.mismatch || poisoned.found.is_some() => {
                    self.drop_failed_held(&held_ranges);
                    self.mut_final(&mut call, sig, args, None);
                    return Err(poisoned);
                }
                Err(poisoned) => failed = Some(poisoned.reported()),
            }
        } else if bound_broke && !broken && expected != Expectation::Poisoned {
            self.report_left_open(&mut call, sig, &decided, &quiet);
        } else if !broken && expected != Expectation::Poisoned {
            let in_result = outer_waits.then(|| {
                let in_result = result_names(sig);
                self.poison_failed_outer_waits(&call, sig, &in_result, named);
                in_result
            });
            // The call failed and settles no type. On `main`, a call that waits is checked after
            // the other arguments, in order: each before the first failed argument reports the
            // parameter that it leaves open, unless an argument that does not wait failed.
            let bad: Vec<usize> = (0..args.len())
                .filter(|&i| misfits[i] || matches!(call.slots[i], Some(Err(_))))
                .collect();
            // A member argument is checked with no rank first, so its rank walks it again: that
            // walk checks its scrutinee once more. It must not report, bind, or leak open locals.
            let wait = self.speculate(|c| bad.iter().all(|&i| c.sibling_waits(&args[i].value)));
            if let Some(&before) = bad.first()
                && wait
            {
                for &(t, var) in decided.iter().filter(|&&(t, _)| !hushed[t]) {
                    if in_result.as_ref().is_some_and(|flags| flags[t]) {
                        continue;
                    }
                    let ty = self.table.resolve(var);
                    if self.table.holds_non_local(ty) && !self.table.reported_open_non_local(ty) {
                        let _ = self.report_waiting_calls(&call, sig, (t, ty, before));
                    }
                }
            }
        }
        if broken {
            failed.get_or_insert_with(|| self.proof(span)); // proof: declaration
        }
        // A parameter whose join or member reported has no bound left to check.
        // A bound that names such a parameter has no check left either: that failure is the report.
        let bounded: Vec<(usize, Type)> = (decided.iter().copied())
            .filter(|&(t, _)| !hushed[t])
            .filter(|&(t, _)| !index.bound_named[t].iter().any(|&q| hushed[q]))
            .collect();
        let first_obligation = self.table_state.obligations.len();
        if let Some(reported) = self.bound_obligations(
            &call,
            (sig, &index, &by_context, &hushed),
            &bounded,
            (span, failed),
        ) {
            failed = Some(reported);
        }
        if failed.is_some() && !sig.checks.is_empty() {
            let active: Vec<_> = (sig.checks.iter().copied())
                .filter(|check| {
                    let of = match *check {
                        UseCheck::Applied(ty) | UseCheck::Conforms { ty, .. } => ty,
                    };
                    !params_named(of, Reach::Everywhere)
                        .into_iter()
                        .any(|k| hushed.get(k).copied().unwrap_or(false))
                })
                .collect();
            if !active.is_empty() {
                let closed = TypeArgs::intern(
                    &(call.bindings.found.iter())
                        .map(|&ty| self.table.default_open(listed(ty)))
                        .collect::<Vec<_>>(),
                );
                if let Err(reported) = self.use_checks_with(&active, closed, span, None) {
                    failed = Some(reported);
                }
            }
        }
        let list = TypeArgs::intern(
            &(call.bindings.found.iter())
                .map(|&ty| self.table.resolve(listed(ty)))
                .collect::<Vec<_>>(),
        );
        self.mut_final(&mut call, sig, args, failed.is_none().then_some(list));
        if let Some(reported) = failed {
            self.drop_failed_held(&held_ranges);
            // A held conflict is an error of this call too.
            if let Some((held, _)) = conflict {
                self.diagnostics.restore(held);
            }
            // See `Checker::failed_call`. A written type argument that its bound rejects is
            // `REJECTED` there, and binds no parameter.
            let named: Vec<Type> = call.bindings.found[owned..owned + named]
                .iter()
                .map(|ty| ty.unwrap_or(*REJECTED))
                .collect();
            let poison = self.failed_call(
                (None, true, reported),
                (sig.ret, sig.declared.len(), sig.owner, &[]),
                &named,
            );
            return Err(poison);
        }
        let mut exact_dep = vec![false; args.len()];
        let mut dep_blocked: Vec<Option<bool>> = vec![None; args.len()];
        if !openable.is_empty() && !call.has_failed_slot() {
            openable.retain(|(t, _, of)| {
                debug_assert!(
                    of.windows(2).all(|w| w[0] < w[1]),
                    "openable member list should stay strictly increasing"
                );
                debug_assert!(
                    dependents_of[*t].windows(2).all(|w| w[0] < w[1]),
                    "dependent member list should stay strictly increasing"
                );
                let mut cursor = 0;
                let mut marked_exact = Vec::new();
                let keep = dependents_of[*t].iter().all(|&i| {
                    if deferred_tied[i] {
                        return false;
                    }
                    if sorted_member_contains(of, &mut cursor, i) {
                        return true;
                    }
                    if late_wrapped[i] {
                        return false;
                    }
                    let expr = call.slots[i]
                        .as_mut()
                        .expect("a clean call should populate every slot")
                        .as_mut()
                        .ok()
                        .expect("a clean call should have no failed slot");
                    let ty = self.table.resolve(expr.ty);
                    let blocked = if let Some(cached) = dep_blocked[i] {
                        cached
                    } else {
                        let found = self.holds_open_or_wrap(expr);
                        dep_blocked[i] = Some(found);
                        found
                    };
                    if !ty.holds_infer() && !ends_in_optional(ty) && !blocked {
                        return true;
                    }
                    if let tir::ExprKind::Wrap(inner) = &mut expr.kind {
                        let inner_ty = self.table.resolve(inner.ty);
                        if self.is_explicit_some(&args[i].value)
                            && !self.table.holds_open_any(ty)
                            && !ends_in_optional(inner_ty)
                            && !self.holds_open_or_wrap(inner)
                        {
                            return true;
                        }
                    }
                    if !ty.holds_infer() {
                        marked_exact.push(i);
                        return true;
                    }
                    false
                });
                if keep {
                    for i in marked_exact {
                        exact_dep[i] = true;
                    }
                }
                keep
            });
            openable.retain(|(_, _, of)| !of.iter().any(|&i| exact_dep[i]));
        } else {
            openable.clear();
        }
        if !openable.is_empty() {
            let ret = sig.ret.expect(
                "openable parameters should only be recorded when the callee returns a type",
            );
            let mut types = list.get().to_vec();
            for &(t, name, _) in &openable {
                types[t] = Type::intern(TypeKind::Param(name, MARK_INDEX));
            }
            let mut seen_member = vec![false; args.len()];
            let mut members = Vec::new();
            for &(t, _, _) in &openable {
                for &i in &dependents_of[t] {
                    if !std::mem::replace(&mut seen_member[i], true) {
                        let param = sig.params[i]
                            .expect("a dependent member should have a resolved parameter type");
                        members.push((args[i].value.span, param, exact_dep[i]));
                    }
                }
            }
            let mut opened = vec![false; sig.declared.len()];
            for &(t, ..) in &openable {
                opened[t] = true;
            }
            let open = |t: usize| opened[t];
            // An associated type in an argument or binding may name an open parameter too.
            let names_open = |bound: &Bound| {
                bound
                    .all_types()
                    .any(|arg| arg.has_assoc() || names_marked(arg, open, true))
            };
            let bounds = (sig.bounds.iter().enumerate())
                .flat_map(|(i, b)| b.list.iter().map(move |bound| (owned + i, bound.clone())))
                .filter(|(t, bound)| open(*t) || names_open(bound))
                .map(|(t, bound)| (t, bound, bound_site(&call, &index.members[t], span)))
                .collect::<Vec<_>>();
            let again: FxHashSet<_> = (bounds.iter())
                .map(|(_, b, _)| (b.at, b.interface))
                .collect();
            for obligation in &mut self.table_state.obligations[first_obligation..] {
                if let DeferredCheck::Bound(ob) = obligation
                    && again.contains(&(ob.bound.at, ob.bound.interface))
                {
                    ob.call = Some(span);
                }
            }
            let entry = OpenEntry {
                ret,
                marked: ret.subst(&types),
                params: openable.iter().map(|&(t, name, _)| (name, t)).collect(),
                types,
                bounds,
                checks: Rc::from([]),
                members,
                conflict,
            };
            self.table.add_open(span, entry);
        }
        self.instantiates |= !span.in_prelude();
        let checked = call
            .slots
            .into_iter()
            .map(|slot| slot.expect("every argument should be checked once the joins are done"))
            .collect();
        let ret = sig.ret.and_then(|ret| {
            if ret.has_assoc() && !list.get().iter().any(|&ty| self.table.reported_open(ty)) {
                self.subst_open(ret, list.get())
            } else {
                self.subst(ret, list.get())
            }
        });
        Ok((checked, list, ret))
    }

    /// The expectation of the join of the type parameter `t` (its variable `var`, its `bounds`) of
    /// a call under the required type `want`. `ret` is the call's result type, which names `t`,
    /// and `with` the call's type arguments with `t` as its `Param`.
    ///
    /// Closed first (Q26): `Member` when the members alone give `t` a type with which the result
    /// converts to `want`. Else `t` is open at the part of `want` at its place in `ret`. Each
    /// member that does not take that part gets the directed report (S26b). When the members
    /// differ from the part only by its wraps, the closed form reports at the call (Q24).
    fn required_join(
        &mut self,
        members: &mut [JoinMember<'_>],
        (t, var, bounds): (usize, Type, Option<&Bounds>),
        (ret, with): (Type, &[Type]),
        want: Type,
    ) -> Expectation {
        #[cfg(test)]
        super::join::REQUIRED_JOINS.set(super::join::REQUIRED_JOINS.get() + 1);
        let TypeKind::Param(name, _) = with[t].kind() else {
            return Expectation::Member;
        };
        let want = self.table.resolve(want);
        // A result that is not optional meets the payload of an optional `want`, and the call's
        // value is wrapped (see `meet_context`).
        let shown = self.table.resolve(ret.subst(with));
        // A member whose type holds no optional, and has a head that is known, cannot make an
        // optional. So the result wraps once at the top (Q24), and its report names the payload,
        // as on `main`. A member that holds an optional, as `Result<u8?, bool>`, gets the whole
        // `want` in its report, as on `main`.
        let one_inner = self.one_layer(want);
        let wraps_top = one_inner.is_some()
            && !members.is_empty()
            && (members.iter()).all(|m| self.closed_plain(m, name));
        let exact = exact_part_at(shown, name, want);
        let wrapped = one_inner.and_then(|inner| exact_part_at(shown, name, inner));
        let (primary, fallback) = if wraps_top {
            (wrapped, exact)
        } else {
            (exact, wrapped)
        };
        let Some(first_part) = primary.or(fallback) else {
            return Expectation::Member;
        };
        let closed = self.join_type(members, Some(name), None);
        if let Some(ty) = closed {
            let mut with_ty = with.to_vec();
            with_ty[t] = ty;
            let mark = self.candidate_snapshot();
            // Each member converts to `ty`, which binds what the join left open in it: with
            // `None` first, `pair(None, s)` joins as `T?` and `s` makes it `string?`.
            let converts = self.unify(var, ty)
                && (members.iter_mut()).all(|m| {
                    let target = target(m.at, Some(name), ty);
                    self.member_converts(m, target, false).is_some()
                })
                && {
                    // A number unifies with `want`, else it is `i64`, as in `close_call`.
                    let ret = self.table.resolve(ret.subst(&with_ty));
                    self.conversion(ret, want).is_some() || {
                        let ret = self.table.default_open(ret);
                        self.conversion(ret, want).is_some()
                    }
                };
            self.rollback_candidate(mark);
            if converts {
                return Expectation::Member;
            }
        }
        let mut with_part = with.to_vec();
        let shape = (t, ret, want, one_inner);
        let part = if self.part_fits(members, shape, &mut with_part, first_part) {
            first_part
        } else if let Some(alt) = primary.and(fallback).filter(|&alt| alt != first_part)
            && self.part_fits(members, shape, &mut with_part, alt)
        {
            alt
        } else {
            return Expectation::Member;
        };
        let mark = self.candidate_snapshot();
        let holds_bounds = bounds.is_none_or(|bounds| {
            (bounds.list.iter()).all(|bound| {
                let applied = self.apply_bound(bound, &with_part);
                // A bound that names another open parameter, as `K<U>`, is not known to fail.
                let open = applied
                    .all_types()
                    .any(|arg| arg.has_param() || arg.holds_infer());
                part.holds_infer() || open || self.conforms_applied(part, &applied)
            })
        });
        let substituted = ret.subst(&with_part);
        let opens = holds_bounds
            && self.join_type(members, Some(name), Some(part)).is_some()
            && (self.unify(substituted, want)
                || (!matches!(ret.kind(), TypeKind::Param(..))
                    && one_inner.is_some_and(|inner| self.unify(substituted, inner))));
        self.rollback_candidate(mark);
        // A part that breaks a bound of `t` is no type of `t`. When the closed members agree, the
        // closed form reports the call as a whole, as on `main`. When they do not, each member
        // gets the directed report (S26b).
        let closed_members = (members.iter())
            .all(|m| type_of(m.value).is_some_and(|ty| !self.table.resolve(ty).holds_infer()));
        if !holds_bounds && closed_members && closed.is_some() {
            return Expectation::Member;
        }
        // Neither form takes `want`. Members that differ from the part only by its wraps take too
        // many (Q24): the call reports as a whole. Else each member that does not take the part
        // gets the directed report.
        let wraps_only = self.wraps_only(members, name, part);
        let first = if closed.is_none() {
            self.first_binder(members, name, part)
        } else {
            None
        };
        // The directed report of a member names no origin, as on main (owner ruling 2).
        if let Some(first) = first {
            Expectation::Required(first, Origin::None)
        } else if opens || !wraps_only {
            Expectation::Required(part, Origin::None)
        } else {
            Expectation::Member
        }
    }

    /// A part of the result that no join decides, as the `T` of a receiver, that does not fit
    /// `want` makes the shape wrong: the closed form reports the call as a whole. The other joins
    /// of the call are open here. An entry of an earlier join is its variable, which resolves to
    /// its type. Leaves `with_part[t]` set to `part`.
    fn part_fits(
        &mut self,
        members: &[JoinMember<'_>],
        (t, ret, want, one_inner): (usize, Type, Type, Option<Type>),
        with_part: &mut [Type],
        part: Type,
    ) -> bool {
        with_part[t] = part;
        let snapshot = self.table.snapshot();
        let fits = members.first().is_none_or(|m| {
            let shape: Vec<Type> = (with_part.iter())
                .map(|&ty| match self.table.resolve(ty) {
                    ty if matches!(ty.kind(), TypeKind::Param(..)) => {
                        self.table.fresh(Kind::Any, m.label)
                    }
                    ty => ty,
                })
                .collect();
            let shaped = self.table.resolve(ret.subst(&shape));
            self.unify(shaped, want) || one_inner.is_some_and(|inner| self.unify(shaped, inner))
        });
        self.table.rollback(snapshot);
        fits
    }

    /// Whether the member `m` of the parameter `name` gives it a type with a known head and no
    /// optional or result. A member at a part of the parameter gives that part: an array `[X]` at
    /// `[T]` gives the `X` that its elements join to.
    fn closed_plain(&self, m: &JoinMember<'_>, name: Symbol) -> bool {
        type_of(m.value).is_some_and(|ty| {
            let ty = self.table.resolve(ty);
            let ty = match m.at {
                Place::Part { place, .. } => part_at(
                    &self.table,
                    self.result_id(),
                    self.table.resolve(place),
                    name,
                    ty,
                )
                .unwrap_or(ty),
                Place::Whole | Place::Split { .. } => ty,
            };
            let holds_result = self.result_id().is_some_and(|id| ty.holds_enum(id));
            !matches!(ty.kind(), TypeKind::Infer(_)) && !ty.holds_optional() && !holds_result
        })
    }

    /// Whether `r_err` from a declared `Result` return type can match `w_err`.
    fn err_can_match(&mut self, r_err: Type, w_err: Type) -> bool {
        if r_err.has_param() || r_err.has_assoc() || w_err.has_assoc() {
            return true;
        }
        let snapshot = self.table.snapshot();
        let matches = self.unify(r_err, w_err);
        self.table.rollback(snapshot);
        matches
    }

    /// The part of `want` at the place of each parameter in the declared result `ret`, as
    /// `required_join` finds it: a result that is not optional meets the payload of an optional
    /// `want` too. Two `Result` types with incompatible errors peel the outer layer of `want`.
    fn result_parts(&mut self, ret: Type, want: Type) -> FxHashMap<Symbol, Type> {
        let want = self.table.resolve(want);
        let mut parts = FxHashMap::default();
        let incompatible_result = if let TypeKind::Enum(r, r_args) = ret.kind()
            && let TypeKind::Enum(w, w_args) = want.kind()
            && r == w
            && self.is_result(r)
            && let (&[_, r_err], &[_, w_err]) = (r_args.get(), w_args.get())
        {
            !self.err_can_match(r_err, w_err)
        } else {
            false
        };
        if !incompatible_result {
            parts_at(ret, want, &mut parts);
        }
        if let Some(inner) = self.one_layer(want) {
            let same = if let TypeKind::Enum(r, _) = ret.kind()
                && let TypeKind::Enum(w, _) = want.kind()
            {
                r == w && !incompatible_result
            } else {
                matches!(ret.kind(), TypeKind::Optional(_))
                    && matches!(want.kind(), TypeKind::Optional(_))
            };
            if !same {
                parts_at(ret, inner, &mut parts);
            }
        }
        parts
    }

    /// Whether the closed form of the join of `members` (the members of the parameter `name`) is
    /// `part`. Each member converts to it first, as in `required_join`. The members bind the
    /// closed form first: `part` must not bind what they leave open, as the `?x` of `?x?`.
    fn closed_takes(&mut self, members: &mut [JoinMember<'_>], name: Symbol, part: Type) -> bool {
        let Some(ty) = self.join_type(members, Some(name), None) else {
            return false;
        };
        let mark = self.candidate_snapshot();
        let takes = (members.iter_mut()).all(|m| {
            let target = target(m.at, Some(name), ty);
            self.member_converts(m, target, false).is_some()
        }) && self.unify(ty, part);
        self.rollback_candidate(mark);
        takes
    }

    /// Whether `members` differ from `part` only by its wraps: each takes `part` without its
    /// wrapper layers at the place of the parameter `name`.
    fn wraps_only(&mut self, members: &[JoinMember<'_>], name: Symbol, part: Type) -> bool {
        let mut bare = part;
        while let Some(inner) = self.one_layer(bare) {
            bare = inner;
        }
        let snapshot = self.table.snapshot();
        let wraps_only = bare != part
            && (members.iter()).all(|m| {
                m.ty()
                    .is_none_or(|ty| self.unify(ty, target(m.at, Some(name), bare)))
            });
        self.table.rollback(snapshot);
        wraps_only
    }

    /// The type of the first of `members`, which do not agree, when it binds the parameter
    /// `name` as on `main`: it is a closed whole argument that does not take `part`, and a later
    /// closed member takes it. Each later member that differs then gets the directed report. A
    /// literal has no type of its own, so it does not count.
    fn first_binder(
        &mut self,
        members: &[JoinMember<'_>],
        name: Symbol,
        part: Type,
    ) -> Option<Type> {
        let (m, rest) = members.split_first()?;
        let ty = self.table.resolve(type_of(m.value)?);
        let takes = |this: &mut Self, m: &JoinMember<'_>| {
            m.ty().is_some_and(|got| {
                let snapshot = this.table.snapshot();
                let takes = this.unify(got, target(m.at, Some(name), part));
                this.table.rollback(snapshot);
                takes
            })
        };
        let binds = matches!(m.at, Place::Whole)
            && !ty.holds_infer()
            && !takes(self, m)
            && rest.iter().any(|m| {
                let closed =
                    type_of(m.value).is_some_and(|got| !self.table.resolve(got).holds_infer());
                closed && takes(self, m)
            });
        binds.then_some(ty)
    }

    fn resolve_want(&self, param: Type, with: &[Type]) -> Type {
        let defaulted = self
            .table
            .default_open(self.table.resolve(param.subst(with)));
        if defaulted.has_assoc() {
            self.normalize_open(defaulted).unwrap_or(defaulted)
        } else {
            defaulted
        }
    }

    fn normalize_place_for_value(&self, place: Type, value: &mut Checked, is_nested: bool) -> Type {
        match value {
            Ok(expr) => self.normalize_place_for_expr(place, expr, is_nested),
            Err(poisoned) => poisoned.ty.map_or_else(
                || self.normalize_open(place).unwrap_or(place),
                |ty| self.normalize_place_against(place, ty),
            ),
        }
    }

    /// The reports of the arguments in `misfits`, which fit their place for no type of the
    /// parameter `t` (`name`, its variable `var`). Each is its own mistake, as on `main`. The
    /// other members of `t` are `members`. When one of them has a type of its own, the place
    /// shows the type that they give `t`. A literal has no type of its own. When the place is
    /// then known, a label names the argument that gives it. An open part can be left, where the
    /// place clashes with the argument. Then the report names an array place as "an array". Else
    /// it shows each open part as `_`, as on `main`. A bound of `t` that broke (`rejected`) leaves
    /// `t` open in the place that blames a part. It changes `with[t]`, which the caller puts back.
    /// `None` when `misfits` is empty.
    fn report_misfits(
        &mut self,
        misfits: &[(Span, Type, Type, Origin)],
        (name, t, var, rejected): (Symbol, usize, Type, bool),
        with: &mut [Type],
        members: &mut [JoinMember<'_>],
    ) -> Option<Reported> {
        let binder = self.binder_origin(name, members, &vec![false; members.len()]);
        let joined = binder.and_then(|_| self.join_type(members, Some(name), None));
        // A literal gives `T` the type that a blamed argument's place shows, as on `main`.
        let known = joined.or_else(|| self.join_type(members, Some(name), None));
        let mut first = None;
        for &(at, ty, param, origin) in misfits {
            with[t] = var;
            let open_want = self.resolve_want(param, with);
            with[t] = known.unwrap_or(var);
            let known_want = self.resolve_want(param, with);
            with[t] = joined.unwrap_or(var);
            let want = self.resolve_want(param, with);
            let got = self.shown_against(ty, want);
            // A generic call that gives its one argument's type, as `id(true)`, takes a known
            // place on to that argument: the report is at `true`, with no label, as on `main`.
            let mut inner = at;
            while !want.holds_infer()
                && let Some((arg, _)) = self.lone_arg(inner)
            {
                inner = arg;
            }
            // A part of the place that is known and clashes with the type that one argument of the
            // call gives alone: the report is at that argument, as on `main`. A literal gives `T`
            // its type there only for an open call, and a rejected `T` meets each type.
            let blamed_want = if rejected {
                open_want
            } else if (self.table.default_open(self.table.resolve(ty))).holds_infer() {
                known_want
            } else {
                want
            };
            if inner == at
                && let Some((arg, part, ty)) = self.blamed_part(at, blamed_want)
            {
                let reported = self.mismatch(arg, None, part, ty, Origin::None);
                first.get_or_insert_with(|| self.diagnostics.error(reported));
                continue;
            }
            let (at, binder) = if inner == at {
                (at, binder)
            } else {
                (inner, Some(Origin::None))
            };
            let d = if let Some(shape) = clashing_shape(want, got) {
                DiagnosticKind::Mismatch {
                    want: shape,
                    got: self.type_name(got),
                    at,
                    origin: None,
                    fix: None,
                    optional_unwrap: crate::diagnostic::OptionalUnwrap::None,
                    layers: false,
                    same_iterator_name: false,
                }
                .into()
            } else {
                let origin = if want.holds_infer() {
                    origin
                } else {
                    binder.unwrap_or(origin)
                };
                // A literal that gives `T` its type fills the place that the report shows.
                if want.holds_infer() && known.is_some() {
                    let got = self.shown_against(ty, known_want);
                    self.mismatch(at, None, known_want, got, origin)
                } else {
                    self.mismatch(at, None, want, got, origin)
                }
            };
            let reported = self.diagnostics.error(d);
            first.get_or_insert(reported);
        }
        first
    }

    /// Notes `arg` for the generic call at `call` that returns `ret` (see `SpanMemos::lone_args`).
    /// `arg` is the parameter, span and type of an argument that alone decides its bare type
    /// parameter.
    fn note_lone_arg(&mut self, call: Span, ret: Option<Type>, arg: (usize, Span, Type)) {
        if let Some(ret) = ret {
            let (_, args) =
                (self.body.memos.lone_args.entry(call)).or_insert_with(|| (ret, Vec::new()));
            let (t, at, ty) = arg;
            #[cfg(test)]
            LONE_STEPS.set(LONE_STEPS.get() + 1 + (t + 1).saturating_sub(args.len()));
            if args.len() <= t {
                args.resize(t + 1, None);
            }
            args[t] = Some((at, ty));
        }
    }

    /// The span and type of the one argument of the generic call at `call` whose bare type
    /// parameter is the call's result type (see `SpanMemos::lone_args`).
    pub(super) fn lone_arg(&self, call: Span) -> Option<(Span, Type)> {
        let (ret, args) = self.body.memos.lone_args.get(&call)?;
        let TypeKind::Param(_, k) = ret.kind() else {
            return None;
        };
        args.get(k as usize).copied().flatten()
    }

    /// The argument of the generic call at `call` that a known part of `want` clashes with, as
    /// `main` blames it. `want` is the call's place. The argument alone decides a type parameter.
    /// Each known part of `want` at that parameter is one type, and the argument's type does not
    /// convert to it. It gives the argument's span, that part and the argument's type. The result
    /// can wrap once at its top. Each pair of types is walked once, so a type with repeated parts
    /// is walked in linear time.
    fn blamed_part(&mut self, call: Span, want: Type) -> Option<(Span, Type, Type)> {
        let (ret, args) = self.body.memos.lone_args.get(&call)?.clone();
        let want = match (ret.kind(), want.kind()) {
            (TypeKind::Optional(_), _) => want,
            (_, TypeKind::Optional(payload)) => payload,
            _ => want,
        };
        let args: Vec<_> = (args.iter())
            .map(|arg| arg.map(|(at, ty)| (at, self.table.resolve(ty))))
            .collect();
        let mut seen = FxHashSet::default();
        let mut pairs = vec![(ret, want)];
        // The known part of `want` at each parameter of `args`, or `None` after two that differ.
        // An open argument takes the first part, left to right, as its context.
        let mut parts: Vec<Option<Option<Type>>> = vec![Some(None); args.len()];
        while let Some((ret, want)) = pairs.pop() {
            if !seen.insert((ret, want)) {
                continue;
            }
            let list = |pairs: &mut Vec<_>, ret: TypeArgs, want: TypeArgs| {
                pairs.extend(
                    ret.get()
                        .iter()
                        .copied()
                        .zip(want.get().iter().copied())
                        .rev(),
                );
            };
            match (ret.kind(), want.kind()) {
                (TypeKind::Param(_, k), _) if !want.holds_infer() => {
                    let n = k as usize;
                    if let Some(Some((_, ty))) = args.get(n) {
                        let open = ty.holds_infer();
                        parts[n] = match parts[n] {
                            Some(None) => Some(Some(want)),
                            Some(Some(part)) if part != want && !open => None,
                            same => same,
                        };
                    }
                }
                (TypeKind::Optional(r), TypeKind::Optional(w))
                | (TypeKind::Array(r), TypeKind::Array(w)) => pairs.push((r, w)),
                (TypeKind::Struct(a, r), TypeKind::Struct(b, w)) if a == b => {
                    list(&mut pairs, r, w);
                }
                (TypeKind::Enum(a, r), TypeKind::Enum(b, w)) if a == b => list(&mut pairs, r, w),
                (TypeKind::Function(rp, rr, rm), TypeKind::Function(wp, wr, wm)) if rm == wm => {
                    list(&mut pairs, rp, wp);
                    pairs.push((rr, wr));
                }
                _ => {}
            }
        }
        for (arg, part) in args.iter().zip(parts) {
            let (Some((at, ty)), Some(Some(part))) = (*arg, part) else {
                continue;
            };
            let ty = self.shown_against(ty, part);
            if !ty.holds_infer() && !super::expr::fits(part, ty) && !self.converts_to_any(ty, part)
            {
                return Some((at, part, ty));
            }
        }
        None
    }

    /// The type `got` of an argument as its report against `want` shows it: each open part that
    /// meets a known part of `want` takes it, as the argument would when it is checked against
    /// `want` (`meet_parts`). It binds nothing.
    pub(super) fn shown_against(&mut self, got: Type, want: Type) -> Type {
        let snapshot = self.table.snapshot();
        self.meet_parts(got, want);
        let met = self.table.resolve(got);
        self.table.rollback(snapshot);
        self.table.default_open(fill_holes(met, want))
    }

    /// Binds each open part of `got` that meets a known part of `want`, as the argument takes it
    /// when it is checked against `want`. An optional meets a place that is not optional through
    /// its payload: `X?` against `[i64]` takes `X = [i64]`. A value that is not optional meets an
    /// optional place through the place's payload. The report then shows the known part of `got`,
    /// not `_`. The caller rolls the bindings back.
    fn meet_parts(&mut self, got: Type, want: Type) {
        crate::conformance::ensure_stack(|| {
            let got = self.table.resolve(got);
            match (got.kind(), want.kind()) {
                // A type parameter in `want` can be the callee's own, which no argument takes.
                (TypeKind::Infer(_), _) if !want.holds_infer() && !want.has_param() => {
                    // A part that does not meet stays open. Inside the caller's snapshot, the
                    // checks that wait for the part stay queued, and its rollback drops them.
                    let _queued = self.table.unify(got, want);
                }
                (TypeKind::Optional(g), TypeKind::Optional(w))
                | (TypeKind::Array(g), TypeKind::Array(w)) => self.meet_parts(g, w),
                (TypeKind::Optional(g), _) => self.meet_parts(g, want),
                (_, TypeKind::Optional(w)) => self.meet_parts(got, w),
                (TypeKind::Struct(a, ga), TypeKind::Struct(b, wa)) if a == b => {
                    self.meet_args(ga, wa);
                }
                (TypeKind::Enum(a, ga), TypeKind::Enum(b, wa)) if a == b => {
                    self.meet_args(ga, wa);
                }
                (TypeKind::Function(gp, gr, gm), TypeKind::Function(wp, wr, wm)) if gm == wm => {
                    self.meet_args(gp, wp);
                    self.meet_parts(gr, wr);
                }
                _ => {}
            }
        });
    }

    /// `meet_parts` for each pair of type arguments.
    fn meet_args(&mut self, got: TypeArgs, want: TypeArgs) {
        for (&g, &w) in got.get().iter().zip(want.get()) {
            self.meet_parts(g, w);
        }
    }

    /// Whether a member of type `ty`, at a place that is `filled` with the variable `var` of its
    /// type parameter, decides nothing of it: it meets `filled`, and `var` stays an open `Any`.
    fn decides_nothing(&mut self, ty: Type, filled: Type, var: Type) -> bool {
        let is_open = |table: &super::infer::Table| {
            let ty = table.resolve(var);
            matches!(ty.kind(), TypeKind::Infer(_)) && table.default_open(ty) == ty
        };
        let snapshot = self.table.snapshot();
        if self.unify(filled, ty) {
            let open = is_open(&self.table);
            self.table.rollback(snapshot);
            return open;
        }
        self.table.rollback(snapshot);
        let snapshot = self.table.snapshot();
        let open = self.conversion(ty, filled).is_some() && is_open(&self.table);
        self.table.rollback(snapshot);
        open
    }

    /// An argument at a place of a decided parameter that is a join of its own (see
    /// `takes_member`): it meets the type that the members decided, each open `Int` as `i64`. A
    /// parameter that they left open takes the argument's own type, except under a method call,
    /// which meets the open type. In a call that `expected` makes a member, the method call is a
    /// member too.
    #[expect(
        clippy::too_many_lines,
        reason = "dispatches late closure arguments, array literals, and member calls in one place"
    )]
    fn late_argument(
        &mut self,
        call: &Inference<'_>,
        i: usize,
        e: &ast::Expr,
        (param, expected): (Type, Expectation),
        (deferred, late_wrapped, late_member): (&mut bool, &mut bool, &mut bool),
    ) -> Checked {
        let with: Vec<Type> = (call.bindings.found.iter())
            .map(|&ty| ty.unwrap_or(NO_BINDING))
            .collect();
        let filled = self.table.resolve(param.subst(&with));
        let filled = self.normalize_open(filled).unwrap_or(filled);
        let closed = self.table.default_open(filled);
        let guided_open = filled.holds_infer() && self.pick_guide(e.span).is_some();
        if !closed.holds_infer()
            && !guided_open
            && super::assoc::open_assoc_to_watch(&self.table, filled).is_none()
        {
            let target = self.table.default_non_local(filled);
            if target != filled {
                let _ = self.unify(filled, target);
            }
            return self.known_argument(call, i, e, param);
        }
        if matches!(e.kind, ast::ExprKind::Closure(_))
            && matches!(payload(filled).kind(), TypeKind::Function(..))
        {
            let origin = call.declarer.origin(i);
            return mark(self.operand(e, Expectation::Required(filled, origin)));
        }
        if self
            .contextual_need(e)
            .is_some_and(|n| n != super::closure::ContextualNeed::Fn)
            && (matches!(filled.kind(), TypeKind::Optional(_))
                || matches!(payload(filled).kind(), TypeKind::Enum(..)))
        {
            let origin = call.declarer.origin(i);
            return mark(self.operand(e, Expectation::Required(filled, origin)));
        }
        // A method call is no join: the parts that are still open stay open in its context. An
        // associated type of an open parameter is no context: the argument decides the parameter.
        // The members may decide a part of the context. That part reaches each call inside a
        // call or an array argument, which keeps its open parts open as a member does.
        let shaped = |e: &ast::Expr| {
            matches!(
                &e.kind,
                ast::ExprKind::Call { .. } | ast::ExprKind::ArrayLit(_)
            )
        };
        let method = matches!(e.kind, ast::ExprKind::MethodCall { .. });
        let informed = (shaped(e) || method)
            && (with.iter().enumerate()).any(|(k, &ty)| {
                names_outside_assoc(param, k)
                    && !matches!(self.table.resolve(ty).kind(), TypeKind::Infer(_))
            });
        // In a call that is a member or an open-`let` value, a nested call or array literal is a
        // member too. The same holds for a method call at each depth. A parameter that it cannot
        // infer stays open, and the outer join or later uses give it
        // (`id(first(b.make(true))) == o`). So is a block whose value is one
        // (`id({ b.opt(true) }) == o`). A method call that several methods answer waits for its
        // context to pick one. An informed place keeps its check.
        let value = block_value(e);
        let open_let = expected == Expectation::None && self.open_let_value(call.at);
        let member = (expected == Expectation::Member || open_let)
            && !informed
            && !filled.has_assoc()
            && (shaped(value)
                || matches!(value.kind, ast::ExprKind::MethodCall { .. })
                    && !self.block_picks_by_context(e));
        if (informed || method) && !member && !filled.has_assoc() {
            return self.with_expr_flags(
                |f| {
                    if !matches!(param.kind(), TypeKind::Param(..)) {
                        f.late_argument = Some(e.span);
                    }
                },
                |c| c.known_argument(call, i, e, param),
            );
        }
        // An array literal takes the open context as its type, so that each element meets its part
        // with its own wraps (`[[None], [1]]` at `[[T?]]`). A parameter `T` or `[T]` gives the
        // elements nothing: they join, as with no context, so that a `[]` waits for its siblings
        // (`[[], 1]`). A part that a failure reached gives it none: the elements report their
        // own mistakes only.
        // `dbg(x)` gives `x` its context, so the literal inside it is checked the same way.
        let bare = |ty: Type| matches!(ty.kind(), TypeKind::Param(..));
        let mut shown = e;
        while let ast::ExprKind::Call { callee, args, .. } = &shown.kind
            && callee.name.as_str() == "dbg"
            && let [arg] = args.as_slice()
        {
            shown = &arg.value;
        }
        if matches!(&shown.kind, ast::ExprKind::ArrayLit(elements) if !elements.is_empty())
            && !bare(param)
            && !matches!(param.kind(), TypeKind::Array(inner) if bare(inner))
            && !filled.has_assoc()
            && !(with.iter().enumerate())
                .any(|(k, &ty)| names_outside_assoc(param, k) && self.table.reported_open(ty))
        {
            let origin = call.declarer.origin(i);
            let checked = mark(self.operand(e, Expectation::Required(filled, origin)));
            return self.refuse_valueless(read_jump(checked));
        }
        *late_member = member;
        let context = if member {
            Expectation::Member
        } else {
            Expectation::None
        };
        let checked = mark(self.operand(e, context));
        let checked = self.refuse_valueless(read_jump(checked));
        match type_of(&checked) {
            Some(ty) => {
                match self.meets_late(filled, ty, (e.span, call.declarer.origin(i)), deferred) {
                    None => {
                        let origin = call.declarer.origin(i);
                        let resolved = self.table.default_open(self.table.resolve(filled));
                        let want = self.normalize_open(resolved).unwrap_or(resolved);
                        let got = self.shown_against(ty, want);
                        let d = self.mismatch(e.span, None, want, got, origin);
                        Err(mismatch_poison(self.diagnostics.error(d)))
                    }
                    Some(LateMatch::Whole) => checked,
                    // A value that met an optional as its payload takes the wrap.
                    Some(LateMatch::Payload) => {
                        let want = self.table.resolve(filled);
                        let want = self.normalize_open(want).unwrap_or(want);
                        *late_wrapped = true;
                        match checked {
                            Ok(value) => self.lift(value, want),
                            checked => checked,
                        }
                    }
                }
            }
            None => checked,
        }
    }

    /// The type arguments of the open form of `call` at `candidate`: each open parameter takes the
    /// part of `candidate` at its place in the result type. `None` when the result does not meet
    /// `candidate` then (two places that give two parts), or a bound of an open parameter fails.
    /// It binds what the result meets: the caller holds a snapshot. With the types, it gives each
    /// bound whose subject still holds an open variable, which settling must keep as an obligation.
    pub(super) fn open_types(
        &mut self,
        call: OpenCall,
        e_ty: Type,
        at: Span,
        candidate: Type,
    ) -> Option<(Vec<Type>, Vec<OpenWait>)> {
        let entry = self.table.open_entry(call);
        let (ret, mut with) = (entry.ret, entry.types.clone());
        let candidate = self.table.resolve(candidate);
        let closed_ty = self.table.resolve(e_ty);
        for &(name, t) in &entry.params {
            let part = exact_part_at(entry.marked, name, candidate)?;
            if part.holds_assoc_wild() {
                let closed = exact_part_at(entry.marked, name, closed_ty)?;
                with[t] = super::infer::Table::fill_assoc_wild(part, closed)?;
            } else {
                with[t] = part;
            }
        }
        debug_assert!(
            !with.iter().any(|ty| ty.holds_assoc_wild()),
            "ASSOC_WILD should never enter open_types"
        );
        let bounds = entry.bounds.clone();
        let checks = entry.checks.clone();
        let built_ret = if ret.has_assoc() {
            self.subst_open(ret, &with)?
        } else {
            self.subst(ret, &with)?
        };
        if !self.unify(built_ret, candidate) {
            return None;
        }
        let with: Vec<Type> = with
            .into_iter()
            .map(|t| self.normalize_concrete(self.table.resolve(t)))
            .collect();
        let mut waits = Vec::new();
        for (t, bound, at) in bounds {
            let part = with[t];
            let applied = self.apply_bound(&bound, &with);
            if part.holds_infer() || self.applied_bound_has_local_arg(&applied) {
                waits.push(OpenWait {
                    on: part,
                    bound: applied,
                    at,
                    implied: None,
                });
                continue;
            }
            if !self.conforms_applied(part, &applied) {
                return None;
            }
        }
        if !self.check_use_checks_for_open(&checks, &with, at, &mut waits) {
            return None;
        }
        Some((with, waits))
    }

    fn check_use_checks_for_open(
        &mut self,
        checks: &[UseCheck],
        with: &[Type],
        checks_at: Span,
        waits: &mut Vec<OpenWait>,
    ) -> bool {
        for check in checks {
            let (of, kind) = match *check {
                UseCheck::Applied(ty) => (ty, None),
                UseCheck::Conforms {
                    ty,
                    interface,
                    at,
                    base,
                } => (ty, Some((interface, at, base))),
            };
            let Some(ty) = (if of.has_assoc() {
                self.subst_open(of, with)
            } else {
                self.subst(of, with)
            }) else {
                return false;
            };
            let ty = self.resolved(ty);
            if let Some((interface, bound_at, base)) = kind {
                let bound = Bound::plain(interface, TypeArgs::NONE, bound_at);
                if !self.check_open_wait(ty, &bound, &[], checks_at, Some(base), waits) {
                    return false;
                }
                continue;
            }
            if !self.for_each_applied_bound(
                ty,
                AppliedScope::NominalOrAny,
                &mut |this, _, on, bound, bound_with| {
                    this.check_open_wait(on, bound, bound_with, checks_at, None, waits)
                },
            ) {
                return false;
            }
            if self.may_have_move_only()
                && let Some((owner, args)) = nominal(ty)
                && !matches!(owner, Nominal::Any(_))
            {
                let (params_len, bounds) = match owner {
                    Nominal::Struct(id) => {
                        (&self.structs[id.0].type_params, &self.structs[id.0].bounds)
                    }
                    Nominal::Enum(id) => (&self.enums[id.0].type_params, &self.enums[id.0].bounds),
                    Nominal::Any(_) => unreachable!("filtered out above"),
                };
                let default_bounds = Bounds::default();
                for k in 0..params_len.len() {
                    let bound = bounds.get(k).unwrap_or(&default_bounds);
                    if !bound.no_copy
                        && !bound.poisoned_no_copy
                        && let Some(&arg) = args.get().get(k)
                    {
                        let arg = self.resolve_open_wait_type(arg);
                        if !arg.holds_infer() && self.is_move_only(arg) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    fn resolve_open_wait_type(&self, ty: Type) -> Type {
        #[cfg(test)]
        OPEN_WAIT_STEPS.set(OPEN_WAIT_STEPS.get() + 1);
        self.resolved(ty)
    }

    fn check_open_wait(
        &mut self,
        on: Type,
        bound: &Bound,
        bound_with: &[Type],
        at: Span,
        implied: Option<Span>,
        waits: &mut Vec<OpenWait>,
    ) -> bool {
        let on = self.resolve_open_wait_type(on);
        let applied = self.apply_bound(bound, bound_with);
        if on.holds_infer() || self.applied_bound_has_local_arg(&applied) {
            waits.push(OpenWait {
                on,
                bound: applied,
                at,
                implied,
            });
            return true;
        }
        self.conforms_applied(on, &applied)
    }

    /// The wraps that the open form of `call`, the call node `e`, takes at `candidate`, or `None`.
    /// Each member converts to its parameter's type with the open parameters filled, and takes at
    /// most one wrap; the result itself takes none. It binds what it unifies: `join` calls it
    /// under a snapshot.
    pub(super) fn open_at(
        &mut self,
        call: OpenCall,
        e: &mut tir::Expr,
        candidate: Type,
    ) -> Option<usize> {
        self.open_at_ty(call, e, candidate).map(|(wraps, _)| wraps)
    }

    pub(super) fn open_at_ty(
        &mut self,
        call: OpenCall,
        e: &mut tir::Expr,
        candidate: Type,
    ) -> Option<(usize, Type)> {
        let (with, waits) = self.open_types(call, e.ty, e.span, candidate)?;
        // A later member can close a bound that waits: the join tests it with the candidate.
        for wait in waits {
            self.body.hints.candidate_bounds.push((wait.on, wait.bound));
        }
        let ret = self.table.open_entry(call).ret;
        let ret_ty = if candidate.holds_assoc_wild() {
            let built = if ret.has_assoc() {
                self.subst_open(ret, &with)?
            } else {
                self.subst(ret, &with)?
            };
            self.table.resolve(built)
        } else {
            candidate
        };
        let members = self.table.open_entry(call).members.clone();
        let mut wraps = 0;
        let mut args = ArgumentsAt::of(e);
        for (at, param, exact_only) in members {
            let arg = args.as_mut()?.get(at)?;
            let param = if param.has_assoc() {
                self.subst_open(param, &with)?
            } else {
                param.subst(&with)
            };
            if exact_only {
                if self.table.resolve(arg.ty) != self.table.resolve(param) {
                    return None;
                }
            } else {
                wraps += self.converts_at(arg, param)?;
            }
        }
        Some((wraps, ret_ty))
    }

    /// Drops the held conflict of `call`, at `e`, when one of `candidates` opens it. Each test runs
    /// under a snapshot, which it rolls back.
    pub(super) fn drop_held_if_opened(
        &mut self,
        call: OpenCall,
        e: &mut tir::Expr,
        candidates: &[Type],
    ) {
        if self.table.open_entry(call).conflict.is_none() {
            return;
        }
        let opens = candidates.iter().any(|&candidate| {
            let mark = self.candidate_snapshot();
            let opens = self.open_at(call, e, candidate).is_some()
                && self.candidate_bounds_hold(mark.bounds);
            self.rollback_candidate(mark);
            opens
        });
        if opens {
            self.table.open_entry_mut(call).conflict = None;
        }
    }

    /// Reports the held conflict of `call` once (see `OpenEntry`), and gives its proof. A rollback
    /// does not hold it again: a check of the call again makes a new entry.
    pub(super) fn report_held(&mut self, call: OpenCall) -> Option<Reported> {
        let (held, reported) = self.table.open_entry_mut(call).conflict.take()?;
        self.diagnostics.restore(held);
        Some(reported)
    }

    /// Reports each held conflict that no join settled or reported, so that none is lost: the
    /// net at the end of a function.
    pub(super) fn report_held_conflicts(&mut self) {
        for call in self.table.unsettled_opens() {
            let _reported = self.report_held(call);
        }
    }

    /// Registers deferred `BoundObligation`s for each `OpenWait` returned by `open_types`.
    pub(super) fn record_open_waits(&mut self, waits: Vec<OpenWait>) {
        for wait in waits {
            #[cfg(test)]
            super::interface::BOUND_OBLIGATION_STEPS
                .set(super::interface::BOUND_OBLIGATION_STEPS.get() + 1);
            let on = self.table.resolve(wait.on);
            let (wait_on, arg_cursor) = self.bound_watch_or_closed(on, &wait.bound);
            self.record_bound_obligation(
                BoundObligation {
                    at: wait.at,
                    bound: wait.bound,
                    on,
                    arg_cursor: std::cell::Cell::new(arg_cursor),
                    call: None,
                    need_method: None,
                    implied: wait.implied,
                },
                wait_on,
            );
        }
    }

    /// Drops held arguments owned by a failed call and poisons their open variables.
    fn drop_failed_held(&mut self, ranges: &[std::ops::Range<usize>]) {
        for held in self.table.drop_held_ranges(ranges) {
            self.record_dropped_held(held.at);
            if let Ok(e) = &held.value {
                self.table.poison_any(e.ty);
            }
        }
    }

    /// Settles the open form of `call`, the call node `e`, at `candidate`, which `open_at` took:
    /// each member gets its `Wrap` and `ToAny`, and the node its type and its type arguments.
    pub(super) fn settle_open(
        &mut self,
        call: OpenCall,
        e: &mut tir::Expr,
        candidate: Type,
    ) -> Result<(), Reported> {
        #[cfg(test)]
        super::reached("settle_open");
        let Some((with, waits)) = self.open_types(call, e.ty, e.span, candidate) else {
            return Err(self.proof(e.span)); // proof: quiet reader
        };
        self.table.settle(e.span);
        // The open form can give a bound a type with an open variable. That bound is checked once
        // the variable has its type, as `bound_obligations` does for the closed form.
        self.record_open_waits(waits);
        let entry = self.table.open_entry(call);
        let (ret, members) = (entry.ret, entry.members.clone());
        let mut outcome = Ok(());
        let mut args = ArgumentsAt::of(e);
        // Arguments of an open call require values, even inside a dropped join.
        self.with_expr_flags(
            |f| f.dropped_join = false,
            |c| {
                for (at, param, exact_only) in members {
                    if exact_only {
                        continue;
                    }
                    if let Some(arg) = args.as_mut().and_then(|args| args.get(at)) {
                        let param = if param.has_assoc() {
                            c.subst_open(param, &with)
                                .unwrap_or_else(|| param.subst(&with))
                        } else {
                            param.subst(&with)
                        };
                        let done = c.settle_at(arg, param);
                        outcome = outcome.and(done);
                    }
                }
            },
        );
        let ty = if ret.has_assoc() {
            self.subst_open(ret, &with)
                .unwrap_or_else(|| ret.subst(&with))
        } else {
            ret.subst(&with)
        };
        e.ty = self.table.resolve(ty);
        if let tir::ExprKind::Call { types, .. } = &mut e.kind {
            let resolved: Vec<Type> = with.iter().map(|&ty| self.table.resolve(ty)).collect();
            *types = TypeArgs::intern(&resolved);
        }
        outcome
    }

    /// Whether each bound of an open form that the candidate of a join closes holds: the bounds
    /// in `candidate_bounds[from..]`, which it removes. A bound whose subject or arguments are
    /// still open holds here, as it is checked when its last open part closes. The bound of a
    /// closed form is an obligation, which reports on its own (E0154).
    pub(super) fn candidate_bounds_hold(&mut self, from: usize) -> bool {
        let bounds = self.body.hints.candidate_bounds.split_off(from);
        bounds
            .into_iter()
            .all(|(on, bound)| !self.bound_breaks_applied(on, &bound, 0))
    }

    /// Whether the bound `bound` on `on`, with the type arguments `with`, is known to fail: `on`
    /// and the bound's arguments hold no open variable, and `on` does not conform. It reports
    /// nothing.
    pub(super) fn bound_breaks(&mut self, on: Type, bound: &Bound, with: &[Type]) -> bool {
        let applied = self.apply_bound(bound, with);
        self.bound_breaks_applied(on, &applied, 0)
    }

    /// Watches `watch` for `id`, draining immediately if `watch` is closed outside an outer
    /// snapshot.
    pub(super) fn watch_obligation(&mut self, watch: Type, id: ObligationId) {
        let snapshot = self.table.snapshot();
        self.table.obligation(watch, id);
        self.keep_snapshot(snapshot);
    }

    /// Appends `check` to `obligations` and watches `watch` inside a kept snapshot.
    pub(super) fn queue_obligation(&mut self, watch: Type, check: DeferredCheck) {
        let id = ObligationId(self.table_state.obligations.len());
        self.table_state.obligations.push(check);
        self.watch_obligation(watch, id);
    }

    /// Normalizes a deferred pair and re-watches the next open associated type, or returns the
    /// settled pair.
    pub(super) fn settled_pair(
        &mut self,
        id: ObligationId,
        first: Type,
        second: Type,
    ) -> Option<(Type, Type)> {
        let a = self.normalize_for_deferred(first)?;
        let b = self.normalize_for_deferred(second)?;
        let mut pending = self.table.open_assocs_to_watch(a, b);
        if let Some(watch) = pending.take_next(&self.table) {
            if self.table.pair_reported_open(a, b) {
                return None;
            }
            self.table_state.obligations[id.0].update_pair(a, b, pending);
            self.watch_obligation(watch, id);
            return None;
        }
        Some((a, b))
    }

    /// Queues a deferred tied-argument check watching `watch`.
    pub(super) fn defer_tied_arg(&mut self, watch: Type, entry: TiedArgCheck) {
        self.queue_obligation(watch, DeferredCheck::TiedArg(entry));
    }

    /// Advances cached open `Assoc` watches for `id`, returning `true` when `id` stays deferred
    /// or was silenced by a reported open variable.
    pub(super) fn advance_deferred_watches(&mut self, id: ObligationId) -> bool {
        let next = self
            .table_state
            .obligations
            .get_mut(id.0)
            .and_then(DeferredCheck::pending_watches_mut)
            .and_then(|pending| pending.advance_after_settled(&self.table));
        let Some(watch) = next else {
            return false;
        };
        if self.table.reported_open(watch) {
            return true;
        }
        self.watch_obligation(watch, id);
        true
    }

    /// Re-checks a deferred tied or late argument once its watched open associated type settles.
    pub(super) fn report_tied_arg(&mut self, id: ObligationId) {
        #[cfg(test)]
        super::mut_args::DEFERRED_CHECK_STEPS.set(super::mut_args::DEFERRED_CHECK_STEPS.get() + 1);
        if self.advance_deferred_watches(id) {
            return;
        }
        let (at, entry_want, entry_arg_ty, origin, wrapped) =
            match self.table_state.obligations.get(id.0) {
                Some(DeferredCheck::TiedArg(entry)) => (
                    entry.at,
                    entry.tys[0],
                    entry.tys[1],
                    entry.origin,
                    entry.wrapped,
                ),
                Some(
                    DeferredCheck::Bound(_)
                    | DeferredCheck::Copy(_)
                    | DeferredCheck::Display(_)
                    | DeferredCheck::MutArg(_)
                    | DeferredCheck::BinaryOp(_)
                    | DeferredCheck::Compare(_)
                    | DeferredCheck::Equal(_)
                    | DeferredCheck::Join(_),
                )
                | None => return,
            };
        let Some((want, arg_ty)) = self.settled_pair(id, entry_want, entry_arg_ty) else {
            return;
        };
        if self.unify_use(want, arg_ty, at).is_ok() {
            return;
        }
        let shown_want = self
            .table
            .default_open(if wrapped { Type::optional(want) } else { want });
        let found = self.shown_against(arg_ty, shown_want);
        if arg_ty.holds_infer() {
            self.table.poison(arg_ty);
        }
        if want.holds_infer() {
            self.table.poison(want);
        }
        let d = self.mismatch(at, None, shown_want, found, origin);
        self.diagnostics.error(d);
    }

    /// Dispatches a deferred value check (`MutArg`, `TiedArg`, `BinaryOp`, `Compare`, `Equal`, or
    /// `Join`) for `FinalKahn`.
    pub(super) fn report_deferred_check(&mut self, id: ObligationId) {
        match self.table_state.obligations.get(id.0) {
            Some(DeferredCheck::MutArg(_)) => self.report_mut_arg(id),
            Some(DeferredCheck::TiedArg(_)) => self.report_tied_arg(id),
            Some(DeferredCheck::BinaryOp(_)) => self.report_binary_op(id),
            Some(DeferredCheck::Compare(_)) => self.report_compare(id),
            Some(DeferredCheck::Equal(_)) => self.report_equal(id),
            Some(DeferredCheck::Join(_)) => self.report_deferred_join(id),
            Some(DeferredCheck::Bound(_) | DeferredCheck::Copy(_) | DeferredCheck::Display(_))
            | None => {}
        }
    }

    /// Whether any value position of `e` is an openable call or an optional `Wrap`.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over every tir::ExprKind variant"
    )]
    fn holds_open_or_wrap(&self, e: &mut tir::Expr) -> bool {
        if self.table.open_at_span(e.span).is_some() {
            return true;
        }
        crate::conformance::ensure_stack(|| match &mut e.kind {
            tir::ExprKind::Wrap(_) => true,
            tir::ExprKind::If {
                then_block,
                else_block: Some(else_block),
                ..
            }
            | tir::ExprKind::IfSome {
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                then_block
                    .value
                    .as_deref_mut()
                    .is_some_and(|v| self.holds_open_or_wrap(v))
                    || else_block
                        .value
                        .as_deref_mut()
                        .is_some_and(|v| self.holds_open_or_wrap(v))
            }
            tir::ExprKind::Match { arms, .. } => {
                !arms.iter().any(|arm| arm.made)
                    && arms.iter_mut().any(|arm| {
                        arm.body
                            .value
                            .as_deref_mut()
                            .is_some_and(|v| self.holds_open_or_wrap(v))
                    })
            }
            tir::ExprKind::Block(block) => block
                .value
                .as_deref_mut()
                .is_some_and(|v| self.holds_open_or_wrap(v)),
            tir::ExprKind::Loop {
                body,
                crossed,
                stashed: false,
                ..
            } => {
                let mut found = false;
                super::parts::loop_break_values(body, *crossed, &mut |val| {
                    found |= self.holds_open_or_wrap(val);
                });
                found
            }
            tir::ExprKind::Dbg { operand: value, .. } | tir::ExprKind::ArrayFill { value, .. } => {
                self.holds_open_or_wrap(value)
            }
            tir::ExprKind::ArrayLit(elems) => {
                elems.iter_mut().any(|el| self.holds_open_or_wrap(el))
            }
            tir::ExprKind::If {
                else_block: None, ..
            }
            | tir::ExprKind::IfSome {
                else_block: None, ..
            }
            | tir::ExprKind::Loop { stashed: true, .. }
            | tir::ExprKind::Int(_)
            | tir::ExprKind::Float(_)
            | tir::ExprKind::Bool(_)
            | tir::ExprKind::Char(_)
            | tir::ExprKind::Str(_)
            | tir::ExprKind::ByteStr(_)
            | tir::ExprKind::None
            | tir::ExprKind::Unit
            | tir::ExprKind::Local(_)
            | tir::ExprKind::FuncRef { .. }
            | tir::ExprKind::Closure { .. }
            | tir::ExprKind::Call { .. }
            | tir::ExprKind::CallValue { .. }
            | tir::ExprKind::InterfaceCall { .. }
            | tir::ExprKind::Variant { .. }
            | tir::ExprKind::Struct { .. }
            | tir::ExprKind::StructField { .. }
            | tir::ExprKind::ToAny(_)
            | tir::ExprKind::DynCall { .. }
            | tir::ExprKind::Convert { .. }
            | tir::ExprKind::Print { .. }
            | tir::ExprKind::Panic(_)
            | tir::ExprKind::ReadLine
            | tir::ExprKind::MainFailed { .. }
            | tir::ExprKind::TypeName(_)
            | tir::ExprKind::Index { .. }
            | tir::ExprKind::Slice { .. }
            | tir::ExprKind::Len(_)
            | tir::ExprKind::Chars(_)
            | tir::ExprKind::Bytes(_)
            | tir::ExprKind::ToBytes { .. }
            | tir::ExprKind::FromBytes { .. }
            | tir::ExprKind::Words(_)
            | tir::ExprKind::Lines(_)
            | tir::ExprKind::File { .. }
            | tir::ExprKind::FromChars(_)
            | tir::ExprKind::Math { .. }
            | tir::ExprKind::Unary { .. }
            | tir::ExprKind::Move { .. }
            | tir::ExprKind::Pop { .. }
            | tir::ExprKind::Binary { .. }
            | tir::ExprKind::Interpolate { .. }
            | tir::ExprKind::Concat { .. }
            | tir::ExprKind::Compare { .. }
            | tir::ExprKind::Equal { .. }
            | tir::ExprKind::Break { .. }
            | tir::ExprKind::Continue { .. }
            | tir::ExprKind::Return(_)
            | tir::ExprKind::MutCall { .. }
            | tir::ExprKind::Is { .. }
            | tir::ExprKind::Assert { .. } => false,
        })
    }

    /// Whether `e` writes an explicit `Some(...)`, `Option.Some(...)`, or `Option<...>.Some(...)`.
    fn is_explicit_some(&mut self, e: &ast::Expr) -> bool {
        match &e.kind {
            ast::ExprKind::Call { callee, .. } => callee.name == Symbol::SOME,
            ast::ExprKind::MethodCall {
                receiver,
                method,
                safe: false,
                ..
            } => {
                method.name == Symbol::SOME
                    && (option_written(receiver).is_some()
                        || matches!(receiver.kind, ast::ExprKind::Name(n) if self.names_option(n)))
            }
            _ => false,
        }
    }

    /// Whether the type `ty` of a late argument meets `filled`. An associated type of an open
    /// parameter meets the argument once the argument decides that parameter. One that the
    /// decided type cannot give meets it too: the parameter's bound reports.
    fn meets_late(
        &mut self,
        filled: Type,
        ty: Type,
        (at, origin): (Span, Origin),
        deferred: &mut bool,
    ) -> Option<LateMatch> {
        // Unify before wrap: a value that does not meet an optional meets its payload, and the
        // wrap comes after (`late_argument`).
        let snapshot = self.table.snapshot();
        if self.meets_whole(filled, ty, (at, origin, false), deferred) {
            self.keep_snapshot(snapshot);
            return Some(LateMatch::Whole);
        }
        self.table.rollback(snapshot);
        let inner = self.one_layer(self.table.resolve(filled))?;
        let snapshot = self.table.snapshot();
        if self.meets_whole(inner, ty, (at, origin, true), deferred) {
            self.keep_snapshot(snapshot);
            return Some(LateMatch::Payload);
        }
        self.table.rollback(snapshot);
        None
    }

    /// `meets_late` for `filled` as a whole, with no wrap.
    fn meets_whole(
        &mut self,
        filled: Type,
        ty: Type,
        (at, origin, wrapped): (Span, Origin, bool),
        deferred: &mut bool,
    ) -> bool {
        if !filled.has_assoc() && !ty.has_assoc() {
            return self.unify(filled, ty);
        }
        let open_filled = assoc_open(filled);
        let open_ty = assoc_open(ty);
        if !self.unify(open_filled, open_ty) {
            return false;
        }
        let Some(filled) = self.normalize_for_deferred(filled) else {
            return true;
        };
        let Some(ty) = self.normalize_for_deferred(ty) else {
            return true;
        };
        let mut pending = self.table.open_assocs_to_watch(filled, ty);
        if let Some(watch) = pending.take_next(&self.table) {
            if !self.table.pair_reported_open(filled, ty) {
                self.defer_tied_arg(
                    watch,
                    TiedArgCheck {
                        at,
                        tys: [filled, ty],
                        origin,
                        wrapped,
                        pending,
                    },
                );
                *deferred = true;
            }
            return true;
        }
        self.unify(filled, ty)
    }

    /// The expectation that `e` takes as a member of a call's join, or `None` when it waits. It is
    /// `Expectation::Member`, or `Expectation::None` for a method call that is closed. Such a
    /// value has its own type, or a type that stays open where the join decides it: an integer
    /// literal, a `None`, a `[]`, a generic call or method call, a case of a generic enum
    /// (`Two.P(5, 7)`). An `if`, a `match` or a `loop` whose values join is a nested join: its
    /// branches or `break` values are members, and so is an array, whose elements are members.
    /// An operator and a `??` are members when their operands are. A value that waits meets what
    /// the members decide (see `late_argument`). A call or an array that has such an argument or
    /// element waits too. A block does when its value does.
    ///
    /// A method call with no argument is closed, unless it waits (`Rank::Waits`): then it is a
    /// member, as a call is. A method call that several methods answer is no member: only its
    /// context picks one. A method call that checks its receiver as a place is closed.
    /// Computes temporary parameter bindings for `call` by unifying `sig.ret` with `guide` under
    /// a rolled-back snapshot so late arguments receive a pick guide.
    fn guided_call_bindings(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        guide: Type,
        mode: super::PickMode,
    ) -> Option<Vec<Type>> {
        let ret = sig.ret?;
        let mark = self.candidate_snapshot();
        let mut with: Vec<Type> = call
            .bindings
            .found
            .iter()
            .map(|&ty| match ty {
                Some(ty) => self.table.resolve(ty),
                None => self.table.fresh(Kind::Any, call.at),
            })
            .collect();
        let Some(mut ret_open) = self.subst_open(ret, &with) else {
            self.rollback_candidate(mark);
            return None;
        };
        if self.body.hints.flags.safe_call == Some(call.at) {
            ret_open = super::as_optional(ret_open);
        }
        let try_unify = |c: &mut Self, target: Type| {
            let sub = c.candidate_snapshot();
            if c.unify(ret_open, target) {
                c.keep_candidate(sub);
                true
            } else {
                c.rollback_candidate(sub);
                false
            }
        };
        let mut matched = if self.body.hints.flags.safe_call != Some(call.at)
            && !self.late_optional(call)
            && let TypeKind::Optional(inner) = guide.kind()
        {
            try_unify(self, inner) || try_unify(self, guide)
        } else {
            try_unify(self, guide)
                || (matches!(guide.kind(), TypeKind::Optional(_))
                    && try_unify(self, payload(guide)))
        };
        if !matched && mode.allows_optional() {
            matched = try_unify(self, Type::optional(guide));
        }
        if matched {
            for slot in &mut with {
                let resolved = self.table.default_open(self.table.resolve(*slot));
                *slot = if resolved.holds_infer() {
                    NO_BINDING
                } else {
                    resolved
                };
            }
        }
        self.rollback_candidate(mark);
        matched.then_some(with)
    }

    fn takes_member(&mut self, e: &ast::Expr) -> Option<Expectation> {
        self.takes_member_mode(e, false)
    }

    /// Pure syntactic check of whether `e` can reach a method name in `self.ambiguous_methods`.
    #[deny(clippy::wildcard_enum_match_arm)]
    fn mentions_ambiguous_method(&mut self, e: &ast::Expr) -> bool {
        use ast::ExprKind as K;
        if self.ambiguous_methods.is_empty() {
            return false;
        }
        if let Some(&found) = self.table_state.mentions_ambiguous.get(&e.span) {
            return found;
        }
        let found = crate::conformance::ensure_stack(|| match &e.kind {
            K::MethodCall { method, args, .. } => {
                self.ambiguous_methods.contains(&method.name)
                    || args
                        .iter()
                        .any(|arg| self.mentions_ambiguous_method(&arg.value))
            }
            K::Call { args, .. } => args
                .iter()
                .any(|arg| self.mentions_ambiguous_method(&arg.value)),
            K::Block(block) => self.block_mentions_ambiguous_method(block),
            K::ArrayLit(els) => els.iter().any(|el| self.mentions_ambiguous_method(el)),
            K::ArrayFill { value, .. } => self.mentions_ambiguous_method(value),
            K::If {
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                self.block_mentions_ambiguous_method(then_block)
                    || self.block_mentions_ambiguous_method(else_block)
            }
            K::Is { scrutinee, .. } => self.mentions_ambiguous_method(scrutinee),
            K::Match { arms, .. } => arms
                .iter()
                .any(|arm| self.arm_mentions_ambiguous_method(arm)),
            K::Unary {
                op: ast::UnaryOp::Neg | ast::UnaryOp::BitNot,
                operand,
            }
            | K::Move { operand, .. } => self.mentions_ambiguous_method(operand),
            K::Binary {
                op:
                    ast::BinaryOp::Add
                    | ast::BinaryOp::Sub
                    | ast::BinaryOp::Mul
                    | ast::BinaryOp::Div
                    | ast::BinaryOp::Rem
                    | ast::BinaryOp::BitAnd
                    | ast::BinaryOp::BitOr
                    | ast::BinaryOp::BitXor,
                lhs,
                rhs,
                ..
            }
            | K::Coalesce { lhs, rhs, .. } => {
                self.mentions_ambiguous_method(lhs) || self.mentions_ambiguous_method(rhs)
            }
            K::Binary {
                op: ast::BinaryOp::Shl | ast::BinaryOp::Shr,
                lhs,
                ..
            } => self.mentions_ambiguous_method(lhs),
            K::Int { .. }
            | K::Float(_)
            | K::Bool(_)
            | K::Char(_)
            | K::Str(_)
            | K::Interpolate(_)
            | K::Name(_)
            | K::Applied { .. }
            | K::SelfValue
            | K::NoneLit
            | K::Field { .. }
            | K::Index { .. }
            | K::Range(_)
            | K::Compare { .. }
            | K::Binary {
                op: ast::BinaryOp::Eq | ast::BinaryOp::Ne | ast::BinaryOp::And | ast::BinaryOp::Or,
                ..
            }
            | K::Unary {
                op: ast::UnaryOp::Not,
                ..
            }
            | K::If {
                else_block: None, ..
            }
            | K::Loop { .. }
            | K::Return { .. }
            | K::Fail { .. }
            | K::Try { .. }
            | K::Break { .. }
            | K::Continue { .. }
            | K::Todo { .. }
            | K::Byte(_)
            | K::ByteStr(_)
            | K::Closure(_)
            | K::DotVariant { .. } => false,
        });
        self.table_state.mentions_ambiguous.insert(e.span, found);
        found
    }

    fn block_mentions_ambiguous_method(&mut self, block: &ast::Block) -> bool {
        tail(block).is_some_and(|t| !t.is_jump() && self.mentions_ambiguous_method(t))
    }

    fn arm_mentions_ambiguous_method(&mut self, arm: &ast::Arm) -> bool {
        if let ast::ExprKind::Block(block) = &arm.body.kind {
            self.block_mentions_ambiguous_method(block)
        } else {
            !arm.body.is_jump() && self.mentions_ambiguous_method(&arm.body)
        }
    }

    /// Whether `e` waits on a join-provided pick guide to resolve an ambiguous method call.
    pub(super) fn waits_for_pick(&mut self, e: &ast::Expr) -> bool {
        if !self.mentions_ambiguous_method(e) {
            return false;
        }
        self.takes_member_mode(e, true).is_none()
    }

    /// Wait tier of `e` for join-member ordering.
    pub(super) fn pick_wait(&mut self, e: &ast::Expr) -> PickWait {
        if !self.waits_for_pick(e) {
            return PickWait::Ready;
        }
        if self.is_pure_pick_wait(e) {
            PickWait::PureWaiting
        } else {
            PickWait::SelfSettling
        }
    }

    /// Runs `f` with the kept `Ahead::Block` or `Ahead::Bound` scope for `key` pushed onto
    /// `body.state.scopes`, restoring the scope afterward. Returns `None` when no kept scope
    /// exists.
    fn with_kept_scope<R>(&mut self, key: Span, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let &index = self.body.memos.ahead_at.get(&(key, true))?;
        let Some(Ahead::Block(scope, _) | Ahead::Bound(_, _, scope, _)) =
            &mut self.body.memos.ahead[index].1
        else {
            return None;
        };
        let scope = std::mem::take(scope);
        self.body.state.scopes.push(scope);
        let result = f(self);
        let scope = self
            .body
            .state
            .scopes
            .pop()
            .expect("the kept scope should be open while its value is inspected");
        if let Some(Ahead::Block(kept, _) | Ahead::Bound(_, _, kept, _)) =
            &mut self.body.memos.ahead[index].1
        {
            *kept = scope;
        }
        Some(result)
    }

    /// Wait tier of `block` for branch ordering, reusing or keeping its `Ahead` scope.
    pub(super) fn block_pick_wait(
        &mut self,
        block: &ast::Block,
        bind: impl FnOnce(&mut Self) -> Option<(LetPattern, Option<Checked>)>,
    ) -> PickWait {
        let Some(tail_e) = tail(block).filter(|t| !t.is_jump()) else {
            return PickWait::Ready;
        };
        if !self.mentions_ambiguous_method(tail_e) {
            return PickWait::Ready;
        }
        if self
            .walk_block_takes_member(block.span, Some(block), tail_e, true, bind)
            .is_some()
        {
            return PickWait::Ready;
        }
        let pure = self
            .with_kept_scope(block.span, |c| c.is_pure_pick_wait(tail_e))
            .unwrap_or_else(|| self.is_pure_pick_wait(tail_e));
        if pure {
            PickWait::PureWaiting
        } else {
            PickWait::SelfSettling
        }
    }

    /// Wait tier of `arm` of a `match`, reusing or keeping its `Ahead::Bound` scope.
    pub(super) fn arm_pick_wait(&mut self, form: &LetValue, arm: &ast::Arm) -> PickWait {
        let (block, tail_e) = if let ast::ExprKind::Block(block) = &arm.body.kind {
            let Some(t) = tail(block).filter(|t| !t.is_jump()) else {
                return PickWait::Ready;
            };
            (Some(block), t)
        } else if arm.body.is_jump() {
            return PickWait::Ready;
        } else {
            (None, &arm.body)
        };
        if !self.mentions_ambiguous_method(tail_e) {
            return PickWait::Ready;
        }
        let bind = |c: &mut Self| Some(c.bind_pattern(None, form, &arm.pattern, Some(arm)));
        if self
            .walk_block_takes_member(arm_key(arm), block, tail_e, true, bind)
            .is_some()
        {
            return PickWait::Ready;
        }
        let pure = self
            .with_kept_scope(arm_key(arm), |c| c.is_pure_pick_wait(tail_e))
            .unwrap_or_else(|| self.is_pure_pick_wait(tail_e));
        if pure {
            PickWait::PureWaiting
        } else {
            PickWait::SelfSettling
        }
    }

    /// Checks `clauses` once ahead of `if_expr`, or reuses kept `Ahead::Clauses`.
    /// Pushes their `Let` scopes while `f` inspects `then_block`, then restores those scopes
    /// into `Ahead::Clauses` before `else_block` runs.
    fn with_cond_clause_scopes<R>(
        &mut self,
        clauses: &[ast::CondClause],
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let key = (cond_clauses_span(clauses), true);
        let index = if let Some(&index) = self.body.memos.ahead_at.get(&key)
            && matches!(self.body.memos.ahead[index].1, Some(Ahead::Clauses(..)))
        {
            index
        } else {
            let ((checked, scopes, err), jumped, breaks) = self.with_expr_flags(
                |f| f.indexed = false,
                |c| c.check_ahead(|c| c.check_cond_clauses(clauses, false)),
            );
            self.keep(
                key,
                Some(Ahead::Clauses(checked, scopes, err)),
                jumped,
                breaks,
            )
        };
        let Some(Ahead::Clauses(_, header_scopes, _)) = &mut self.body.memos.ahead[index].1 else {
            unreachable!("the kept entry for `clauses` should be `Ahead::Clauses`");
        };
        let mut header_scopes = std::mem::take(header_scopes);
        let count = header_scopes.len();
        self.body.state.scopes.append(&mut header_scopes);
        let result = f(self);
        let restored: Vec<_> = self
            .body
            .state
            .scopes
            .drain(self.body.state.scopes.len() - count..)
            .collect();
        if let Some(Ahead::Clauses(_, kept_scopes, _)) = &mut self.body.memos.ahead[index].1 {
            *kept_scopes = restored;
        }
        result
    }

    /// Checks or reuses `Ahead::Let` for an `if let` value, returning its `LetValue` form.
    fn if_let_ahead_form(&mut self, pattern: &ast::Pattern, value: &ast::Expr) -> LetValue {
        if let Some(&index) = self.body.memos.ahead_at.get(&(value.span, false))
            && let Some(Ahead::Let(_, form)) = &self.body.memos.ahead[index].1
        {
            return form.clone();
        }
        let ((checked, form, ()), jumped, breaks) = self.with_expr_flags(
            |f| f.indexed = false,
            |c| {
                c.check_ahead(|c| {
                    let (checked, form, _) = c.let_value(Unwrap::IfLet, pattern, value);
                    (checked, form, ())
                })
            },
        );
        self.keep(
            (value.span, false),
            Some(Ahead::Let(checked, form.clone())),
            jumped,
            breaks,
        );
        form
    }

    /// Whether `block` has no tail or its tail cannot settle a sibling's pick guide.
    fn block_is_pick_neutral(&mut self, block: &ast::Block) -> bool {
        tail(block).is_none_or(|t| {
            self.with_kept_scope(block.span, |c| c.is_pick_neutral(t))
                .unwrap_or_else(|| self.is_pick_neutral(t))
        })
    }

    /// Whether `e` diverges or stays open without settling a sibling's pick guide.
    #[deny(clippy::wildcard_enum_match_arm)]
    fn is_pick_neutral(&mut self, e: &ast::Expr) -> bool {
        use ast::ExprKind as K;
        if let Some(&neutral) = self.table_state.pick_neutral.get(&e.span) {
            return neutral;
        }
        #[cfg(test)]
        MEMBER_WALKS.set(MEMBER_WALKS.get() + 1);
        let neutral = crate::conformance::ensure_stack(|| {
            let call_neutral = |c: &mut Self, args: &[ast::Arg]| {
                c.call_shape(e).is_some_and(|(shape, _)| {
                    shape.generic
                        && shape.shaped
                        && (shape.open || shape.places.carried != 0)
                        && args
                            .iter()
                            .enumerate()
                            .filter(|&(i, _)| has_place(shape.places.carried, i))
                            .all(|(_, arg)| c.is_pick_neutral(&arg.value))
                })
            };
            match &e.kind {
                K::Return { .. }
                | K::Break { .. }
                | K::Continue { .. }
                | K::Todo { .. }
                | K::NoneLit => true,
                K::Loop { breaks, .. } => !breaks,
                K::Call { callee, .. } if callee.name.as_str() == "panic" => true,
                K::ArrayLit(els) => els.iter().all(|el| self.is_pick_neutral(el)),
                K::ArrayFill { value, .. } => self.is_pick_neutral(value),
                K::Block(block) => self.block_is_pick_neutral(block),
                K::Move { operand, .. } => self.is_pick_neutral(operand),
                K::If {
                    then_block,
                    else_block: Some(else_block),
                    ..
                } => {
                    self.block_is_pick_neutral(then_block) && self.block_is_pick_neutral(else_block)
                }
                K::Is { scrutinee, .. } => self.is_pick_neutral(scrutinee),
                K::Match { arms, .. } => arms.iter().all(|arm| {
                    if let K::Block(block) = &arm.body.kind {
                        self.block_is_pick_neutral(block)
                    } else {
                        self.with_kept_scope(arm_key(arm), |c| c.is_pick_neutral(&arm.body))
                            .unwrap_or_else(|| self.is_pick_neutral(&arm.body))
                    }
                }),
                K::Coalesce { lhs, rhs, .. } => {
                    self.is_pick_neutral(lhs) && self.is_pick_neutral(rhs)
                }
                K::Call { types, args, .. } => types.is_empty() && call_neutral(self, args),
                K::MethodCall {
                    receiver,
                    method,
                    types,
                    args,
                    safe,
                    ..
                } => {
                    !self.can_pick_by_context(receiver, method, types, args, *safe)
                        && types.is_empty()
                        && call_neutral(self, args)
                }
                K::Int { .. }
                | K::Float(_)
                | K::Bool(_)
                | K::Char(_)
                | K::Str(_)
                | K::Interpolate(_)
                | K::Name(_)
                | K::Applied { .. }
                | K::SelfValue
                | K::Field { .. }
                | K::Index { .. }
                | K::Range(_)
                | K::Compare { .. }
                | K::Binary { .. }
                | K::Unary { .. }
                | K::If {
                    else_block: None, ..
                }
                | K::Byte(_)
                | K::ByteStr(_)
                | K::Fail { .. }
                | K::Try { .. }
                | K::Closure(_)
                | K::DotVariant { .. } => false,
            }
        });
        self.table_state.pick_neutral.insert(e.span, neutral);
        neutral
    }

    /// Whether a generic call or construction leaves a carried type parameter waiting only on
    /// pure-waiting arguments.
    fn call_is_pure_pick_wait(&mut self, e: &ast::Expr, args: &[ast::Arg]) -> bool {
        self.call_shape(e).is_some_and(|(shape, _)| {
            shape.places.param_args.iter().any(|&mask| {
                let mut has_pure = false;
                for (i, arg) in args.iter().enumerate() {
                    if !has_place(mask, i) || self.is_pick_neutral(&arg.value) {
                        continue;
                    }
                    if self.pick_wait(&arg.value) == PickWait::PureWaiting {
                        has_pure = true;
                    } else {
                        return false;
                    }
                }
                has_pure
            })
        })
    }

    /// Whether a waiting expression has no inner concrete sibling that can settle its type.
    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive match names every expression kind so new kinds choose wait rules"
    )]
    #[deny(clippy::wildcard_enum_match_arm)]
    fn is_pure_pick_wait(&mut self, e: &ast::Expr) -> bool {
        use ast::ExprKind as K;
        if let Some(&pure) = self.table_state.pure_pick_wait.get(&e.span) {
            return pure;
        }
        #[cfg(test)]
        MEMBER_WALKS.set(MEMBER_WALKS.get() + 1);
        let pure = crate::conformance::ensure_stack(|| match &e.kind {
            K::ArrayLit(els) => els
                .iter()
                .all(|el| self.is_pick_neutral(el) || self.pick_wait(el) == PickWait::PureWaiting),
            K::ArrayFill { value, .. } => self.pick_wait(value) == PickWait::PureWaiting,
            K::Block(block) => self.block_pick_wait(block, |_| None) == PickWait::PureWaiting,
            K::If {
                clauses,
                then_block,
                else_block: Some(else_block),
            } => match clauses.as_slice() {
                [ast::CondClause::Let { pattern, value, .. }] => {
                    let form = self.if_let_ahead_form(pattern, value);
                    let then_pure = self.block_is_pick_neutral(then_block)
                        || self.block_pick_wait(then_block, |c| {
                            Some(c.bind_pattern(Some(Unwrap::IfLet), &form, pattern, None))
                        }) == PickWait::PureWaiting;
                    then_pure
                        && (self.block_is_pick_neutral(else_block)
                            || self.block_pick_wait(else_block, |_| None) == PickWait::PureWaiting)
                }
                _ if clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. })) =>
                {
                    let then_pure = self.with_cond_clause_scopes(clauses, |c| {
                        c.block_is_pick_neutral(then_block)
                            || c.block_pick_wait(then_block, |_| None) == PickWait::PureWaiting
                    });
                    then_pure
                        && (self.block_is_pick_neutral(else_block)
                            || self.block_pick_wait(else_block, |_| None) == PickWait::PureWaiting)
                }
                _ => {
                    let branch_pure = |c: &mut Self, b: &ast::Block| {
                        c.block_is_pick_neutral(b)
                            || c.block_pick_wait(b, |_| None) == PickWait::PureWaiting
                    };
                    branch_pure(self, then_block) && branch_pure(self, else_block)
                }
            },
            K::Is { scrutinee, .. } => {
                self.is_pick_neutral(scrutinee)
                    || self.pick_wait(scrutinee) == PickWait::PureWaiting
            }
            K::Match {
                scrutinee, arms, ..
            } => {
                let form = self.scrutinee_let_value(scrutinee);
                arms.iter().all(|arm| {
                    let neutral = if let K::Block(block) = &arm.body.kind {
                        self.block_is_pick_neutral(block)
                    } else {
                        self.with_kept_scope(arm_key(arm), |c| c.is_pick_neutral(&arm.body))
                            .unwrap_or_else(|| self.is_pick_neutral(&arm.body))
                    };
                    neutral || self.arm_pick_wait(&form, arm) == PickWait::PureWaiting
                })
            }
            K::Unary {
                op: ast::UnaryOp::Neg | ast::UnaryOp::BitNot,
                operand,
            }
            | K::Move { operand, .. } => self.pick_wait(operand) == PickWait::PureWaiting,
            K::Binary {
                op:
                    ast::BinaryOp::Add
                    | ast::BinaryOp::Sub
                    | ast::BinaryOp::Mul
                    | ast::BinaryOp::Div
                    | ast::BinaryOp::Rem
                    | ast::BinaryOp::BitAnd
                    | ast::BinaryOp::BitOr
                    | ast::BinaryOp::BitXor,
                lhs,
                rhs,
                ..
            } => {
                self.pick_wait(lhs) == PickWait::PureWaiting
                    && self.pick_wait(rhs) == PickWait::PureWaiting
            }
            K::Binary {
                op: ast::BinaryOp::Shl | ast::BinaryOp::Shr,
                lhs,
                ..
            } => self.pick_wait(lhs) == PickWait::PureWaiting,
            K::Coalesce { lhs, rhs, .. } => {
                self.pick_wait(lhs) == PickWait::PureWaiting
                    || (self.is_pick_neutral(lhs) && self.pick_wait(rhs) == PickWait::PureWaiting)
            }
            K::Call { args, .. } => self.call_is_pure_pick_wait(e, args),
            K::MethodCall {
                receiver,
                method,
                types,
                args,
                safe,
                ..
            } => {
                if self.can_pick_by_context(receiver, method, types, args, *safe) {
                    return true;
                }
                self.call_is_pure_pick_wait(e, args)
            }
            K::Int { .. }
            | K::Float(_)
            | K::Bool(_)
            | K::Char(_)
            | K::Str(_)
            | K::Interpolate(_)
            | K::Name(_)
            | K::Applied { .. }
            | K::SelfValue
            | K::NoneLit
            | K::Field { .. }
            | K::Index { .. }
            | K::Range(_)
            | K::Compare { .. }
            | K::Binary {
                op: ast::BinaryOp::Eq | ast::BinaryOp::Ne | ast::BinaryOp::And | ast::BinaryOp::Or,
                ..
            }
            | K::Unary {
                op: ast::UnaryOp::Not,
                ..
            }
            | K::If {
                else_block: None, ..
            }
            | K::Loop { .. }
            | K::Return { .. }
            | K::Fail { .. }
            | K::Try { .. }
            | K::Break { .. }
            | K::Continue { .. }
            | K::Todo { .. }
            | K::Byte(_)
            | K::ByteStr(_)
            | K::Closure(_)
            | K::DotVariant { .. } => false,
        });
        self.table_state.pure_pick_wait.insert(e.span, pure);
        pure
    }

    fn takes_member_mode(&mut self, e: &ast::Expr, carried_only: bool) -> Option<Expectation> {
        if let Some(&found) = self.body.memos.members.get(&(e.span, carried_only)) {
            return found;
        }
        #[cfg(test)]
        MEMBER_WALKS.set(MEMBER_WALKS.get() + 1);
        let found = self.member_walk(e, carried_only);
        self.body
            .memos
            .members
            .insert((e.span, carried_only), found);
        found
    }

    /// Walks `tail` inside the kept scope for `key`, creating `Ahead::Block` or `Ahead::Bound`
    /// once when absent.
    fn walk_block_takes_member(
        &mut self,
        key: Span,
        block: Option<&ast::Block>,
        tail: &ast::Expr,
        carried_only: bool,
        bind: impl FnOnce(&mut Self) -> Option<(LetPattern, Option<Checked>)>,
    ) -> Option<Expectation> {
        if let Some(found) = self.with_kept_scope(key, |c| c.takes_member_mode(tail, carried_only))
        {
            return found;
        }
        self.body.state.scopes.push(FxHashMap::default());
        let mut so_far = BlockSoFar::default();
        let (bound, jumped, breaks) = self.with_expr_flags(
            |f| f.indexed = false,
            |c| {
                c.check_ahead(|c| {
                    let bound = bind(c);
                    if let Some(block) = block {
                        c.block_statements(
                            block,
                            Expectation::None,
                            &mut so_far,
                            block.stmts.len() - 1,
                        );
                    }
                    bound
                })
            },
        );
        let index = self.keep((key, true), None, jumped, breaks);
        let found = self.takes_member_mode(tail, carried_only);
        let scope = self
            .body
            .state
            .scopes
            .pop()
            .expect("the block's scope should be open while its value is walked");
        self.body.memos.ahead[index].1 = Some(match bound {
            Some((bound, guard)) => Ahead::Bound(bound, guard, scope, so_far),
            None => Ahead::Block(scope, so_far),
        });
        found
    }

    /// Checks or reuses `Ahead::Receiver` for a `match` scrutinee, preserving open variables and
    /// raw local types for pattern binding.
    fn scrutinee_let_value(&mut self, scrutinee: &ast::Expr) -> LetValue {
        let _ = self.value_ahead(scrutinee, Use::Scrutinee);
        let (ty, raw_ty) = self
            .body
            .memos
            .ahead_at
            .get(&(scrutinee.span, false))
            .and_then(|&index| match &self.body.memos.ahead[index].1 {
                Some(Ahead::Receiver(checked)) => {
                    let ty = type_of(checked).filter(|&ty| {
                        matchable(ty)
                            || (self.table.is_open_var(ty) && !self.table.is_open_float(ty))
                    });
                    let raw_ty = checked.as_ref().ok().and_then(|e| self.raw_expr_type(e));
                    Some((ty, raw_ty))
                }
                _ => None,
            })
            .unwrap_or((None, None));
        LetValue::Match {
            ty,
            raw_ty,
            open_at: None,
            operand: scrutinee.span,
            operand_postfix: super::expr::postfix(scrutinee),
        }
    }

    /// `takes_member_mode` for `e`, found by an exhaustive walk of it.
    /// Walks the same join and wrapper forms as
    /// `expr::{wrapped_arg, nested_join, without_value}` and
    /// `join::{settle_at_span_in, value_positions}`.
    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive match names every expression kind so new kinds choose wait rules"
    )]
    #[deny(clippy::wildcard_enum_match_arm)]
    fn member_walk(&mut self, e: &ast::Expr, carried_only: bool) -> Option<Expectation> {
        use ast::ExprKind as K;
        crate::conformance::ensure_stack(|| match &e.kind {
            // An array is a nested join, unless an element waits.
            K::ArrayLit(elements) => (elements.iter())
                .all(|el| self.takes_member_mode(el, carried_only).is_some())
                .then_some(Expectation::Member),
            K::ArrayFill { value, .. } => self
                .takes_member_mode(value, carried_only)
                .map(|_| Expectation::Member),
            K::Move { operand, .. } => self.takes_member_mode(operand, carried_only),
            K::Call { types, args, .. } => {
                if !carried_only {
                    return (args
                        .iter()
                        .all(|arg| self.takes_member_mode(&arg.value, false).is_some()))
                    .then_some(Expectation::Member);
                }
                if types.is_empty()
                    && let Some((shape, _)) = self.call_shape(e)
                    && shape.generic
                    && shape.shaped
                    && shape.places.carried != 0
                {
                    return args
                        .iter()
                        .enumerate()
                        .filter(|&(i, _)| has_place(shape.places.carried, i))
                        .all(|(_, arg)| self.takes_member_mode(&arg.value, true).is_some())
                        .then_some(Expectation::Member);
                }
                Some(Expectation::Member)
            }
            K::MethodCall {
                receiver,
                method,
                types,
                args,
                safe,
                ..
            } => {
                if self.skips_ranking(receiver, method.name, *safe) {
                    return Some(Expectation::None);
                }
                if self.can_pick_by_context(receiver, method, types, args, *safe) {
                    return None;
                }
                if !carried_only {
                    if args.is_empty() && !self.sibling_waits(e) {
                        return Some(Expectation::None);
                    }
                    return (args
                        .iter()
                        .all(|arg| self.takes_member_mode(&arg.value, false).is_some()))
                    .then_some(Expectation::Member);
                }
                if types.is_empty()
                    && let Some((shape, _)) = self.call_shape(e)
                    && shape.generic
                    && shape.shaped
                    && shape.places.carried != 0
                {
                    return args
                        .iter()
                        .enumerate()
                        .filter(|&(i, _)| has_place(shape.places.carried, i))
                        .all(|(_, arg)| self.takes_member_mode(&arg.value, true).is_some())
                        .then_some(Expectation::Member);
                }
                Some(Expectation::Member)
            }
            K::Block(block) => {
                let Some(value) = tail(block).filter(|t| !t.is_jump()) else {
                    return Some(Expectation::Member);
                };
                self.walk_block_takes_member(block.span, Some(block), value, carried_only, |_| None)
            }
            K::If {
                clauses,
                then_block,
                else_block: Some(else_block),
            } => match clauses.as_slice() {
                [ast::CondClause::Cond(cond)] => {
                    let has_tail = |b: &ast::Block| tail(b).is_some_and(|t| !t.is_jump());
                    if (has_tail(then_block) || has_tail(else_block))
                        && !self.body.memos.ahead_at.contains_key(&(cond.span, false))
                    {
                        let (checked, jumped, breaks) = self.with_expr_flags(
                            |f| f.indexed = false,
                            |c| {
                                c.check_ahead(|c| {
                                    c.operand(
                                        cond,
                                        Expectation::Required(Type::BOOL, Origin::Condition),
                                    )
                                    .0
                                })
                            },
                        );
                        self.keep(
                            (cond.span, false),
                            Some(Ahead::Cond(checked)),
                            jumped,
                            breaks,
                        );
                    }
                    let walk = |c: &mut Self, b: &ast::Block| {
                        tail(b)
                            .filter(|t| !t.is_jump())
                            .map_or(Some(Expectation::Member), |t| {
                                c.walk_block_takes_member(b.span, Some(b), t, carried_only, |_| {
                                    None
                                })
                            })
                    };
                    (walk(self, then_block).is_some() && walk(self, else_block).is_some())
                        .then_some(Expectation::Member)
                }
                [ast::CondClause::Let { pattern, value, .. }] => {
                    let form = self.if_let_ahead_form(pattern, value);
                    let then_ok = tail(then_block).filter(|t| !t.is_jump()).is_none_or(|t| {
                        self.walk_block_takes_member(
                            then_block.span,
                            Some(then_block),
                            t,
                            carried_only,
                            |c| Some(c.bind_pattern(Some(Unwrap::IfLet), &form, pattern, None)),
                        )
                        .is_some()
                    });
                    let else_ok = then_ok
                        && tail(else_block).filter(|t| !t.is_jump()).is_none_or(|t| {
                            self.walk_block_takes_member(
                                else_block.span,
                                Some(else_block),
                                t,
                                carried_only,
                                |_| None,
                            )
                            .is_some()
                        });
                    else_ok.then_some(Expectation::Member)
                }
                _ if clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. })) =>
                {
                    let then_ok = self.with_cond_clause_scopes(clauses, |c| {
                        tail(then_block).filter(|t| !t.is_jump()).is_none_or(|t| {
                            c.walk_block_takes_member(
                                then_block.span,
                                Some(then_block),
                                t,
                                carried_only,
                                |_| None,
                            )
                            .is_some()
                        })
                    });
                    let else_ok = then_ok
                        && tail(else_block).filter(|t| !t.is_jump()).is_none_or(|t| {
                            self.walk_block_takes_member(
                                else_block.span,
                                Some(else_block),
                                t,
                                carried_only,
                                |_| None,
                            )
                            .is_some()
                        });
                    else_ok.then_some(Expectation::Member)
                }
                _ => {
                    let walk = |c: &mut Self, b: &ast::Block| {
                        tail(b)
                            .filter(|t| !t.is_jump())
                            .map_or(Some(Expectation::Member), |t| {
                                c.walk_block_takes_member(b.span, Some(b), t, carried_only, |_| {
                                    None
                                })
                            })
                    };
                    (walk(self, then_block).is_some() && walk(self, else_block).is_some())
                        .then_some(Expectation::Member)
                }
            },
            K::Match {
                scrutinee, arms, ..
            } => {
                let form = self.scrutinee_let_value(scrutinee);
                let ok = arms.iter().all(|arm| {
                    let bind =
                        |c: &mut Self| Some(c.bind_pattern(None, &form, &arm.pattern, Some(arm)));
                    if let K::Block(block) = &arm.body.kind {
                        tail(block).filter(|t| !t.is_jump()).is_none_or(|t| {
                            self.walk_block_takes_member(
                                arm_key(arm),
                                Some(block),
                                t,
                                carried_only,
                                bind,
                            )
                            .is_some()
                        })
                    } else {
                        arm.body.is_jump()
                            || self
                                .walk_block_takes_member(
                                    arm_key(arm),
                                    None,
                                    &arm.body,
                                    carried_only,
                                    bind,
                                )
                                .is_some()
                    }
                });
                ok.then_some(Expectation::Member)
            }
            K::Unary {
                op: ast::UnaryOp::Neg | ast::UnaryOp::BitNot,
                operand,
            } => self
                .takes_member_mode(operand, carried_only)
                .map(|_| Expectation::Member),
            K::Binary {
                op:
                    ast::BinaryOp::Add
                    | ast::BinaryOp::Sub
                    | ast::BinaryOp::Mul
                    | ast::BinaryOp::Div
                    | ast::BinaryOp::Rem
                    | ast::BinaryOp::BitAnd
                    | ast::BinaryOp::BitOr
                    | ast::BinaryOp::BitXor,
                lhs,
                rhs,
                ..
            } => (self.takes_member_mode(lhs, carried_only).is_some()
                && self.takes_member_mode(rhs, carried_only).is_some())
            .then_some(Expectation::Member),
            K::Binary {
                op: ast::BinaryOp::Shl | ast::BinaryOp::Shr,
                lhs,
                ..
            } => self
                .takes_member_mode(lhs, carried_only)
                .map(|_| Expectation::Member),
            K::Coalesce { lhs, rhs, .. } => {
                let lhs_ok = if carried_only {
                    self.takes_member_mode(lhs, true).is_some()
                } else {
                    self.pick_wait(lhs) != PickWait::PureWaiting
                };
                (lhs_ok && self.takes_member_mode(rhs, carried_only).is_some())
                    .then_some(Expectation::Member)
            }
            K::Int { .. }
            | K::Float(_)
            | K::Bool(_)
            | K::Char(_)
            | K::Str(_)
            | K::Interpolate(_)
            | K::Name(_)
            | K::Applied { .. }
            | K::SelfValue
            | K::NoneLit
            | K::Field { .. }
            | K::Index { .. }
            | K::Range(_)
            | K::Compare { .. }
            | K::Is { .. }
            | K::Binary {
                op: ast::BinaryOp::Eq | ast::BinaryOp::Ne | ast::BinaryOp::And | ast::BinaryOp::Or,
                ..
            }
            | K::Unary {
                op: ast::UnaryOp::Not,
                ..
            }
            | K::If {
                else_block: None, ..
            }
            | K::Loop { .. }
            | K::Return { .. }
            | K::Break { .. }
            | K::Continue { .. }
            | K::Todo { .. }
            | K::Byte(_)
            | K::ByteStr(_) => Some(Expectation::Member),
            K::Closure(_) | K::Fail { .. } | K::Try { .. } | K::DotVariant { .. } => None,
        })
    }

    /// Closes open inner calls along the direct non-array spine of an argument at a place that
    /// names two or more decided parameters (ADR 0052 Q28).
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over tir::ExprKind variants"
    )]
    fn forget_open_at_closed_place(&mut self, e: &mut tir::Expr) {
        #[cfg(test)]
        FORGET_OPEN_STEPS.set(FORGET_OPEN_STEPS.get() + 1);
        if let Some(call) = self.table.open_call(e)
            && self.report_held(call).is_some()
        {
            self.table.poison(e.ty);
        }
        self.table.forget_open(e.span);
        crate::conformance::ensure_stack(|| match &mut e.kind {
            tir::ExprKind::Dbg { operand, .. } | tir::ExprKind::Wrap(operand) => {
                self.forget_open_at_closed_place(operand);
            }
            tir::ExprKind::Block(tir::Block {
                value: Some(value), ..
            }) => {
                self.forget_open_at_closed_place(value);
            }
            tir::ExprKind::If {
                then_block,
                else_block,
                ..
            }
            | tir::ExprKind::IfSome {
                then_block,
                else_block,
                ..
            } => {
                if let Some(value) = then_block.value.as_deref_mut() {
                    self.forget_open_at_closed_place(value);
                }
                if let Some(value) = else_block.as_mut().and_then(|b| b.value.as_deref_mut()) {
                    self.forget_open_at_closed_place(value);
                }
            }
            tir::ExprKind::Match { arms, .. } => {
                for arm in arms {
                    if let Some(value) = arm.body.value.as_deref_mut() {
                        self.forget_open_at_closed_place(value);
                    }
                }
            }
            tir::ExprKind::Loop {
                body,
                crossed,
                stashed: false,
                ..
            } => {
                super::parts::loop_break_values(body, *crossed, &mut |val| {
                    self.forget_open_at_closed_place(val);
                });
            }
            tir::ExprKind::Is { .. }
            | tir::ExprKind::Block(tir::Block { value: None, .. })
            | tir::ExprKind::Loop { stashed: true, .. }
            | tir::ExprKind::ArrayLit(_)
            | tir::ExprKind::ArrayFill { .. }
            | tir::ExprKind::Int(_)
            | tir::ExprKind::Float(_)
            | tir::ExprKind::Bool(_)
            | tir::ExprKind::Char(_)
            | tir::ExprKind::Str(_)
            | tir::ExprKind::ByteStr(_)
            | tir::ExprKind::None
            | tir::ExprKind::Unit
            | tir::ExprKind::Local(_)
            | tir::ExprKind::FuncRef { .. }
            | tir::ExprKind::Closure { .. }
            | tir::ExprKind::Call { .. }
            | tir::ExprKind::CallValue { .. }
            | tir::ExprKind::InterfaceCall { .. }
            | tir::ExprKind::Variant { .. }
            | tir::ExprKind::Struct { .. }
            | tir::ExprKind::StructField { .. }
            | tir::ExprKind::ToAny(_)
            | tir::ExprKind::DynCall { .. }
            | tir::ExprKind::Convert { .. }
            | tir::ExprKind::Print { .. }
            | tir::ExprKind::Panic(_)
            | tir::ExprKind::ReadLine
            | tir::ExprKind::MainFailed { .. }
            | tir::ExprKind::TypeName(_)
            | tir::ExprKind::Index { .. }
            | tir::ExprKind::Slice { .. }
            | tir::ExprKind::Len(_)
            | tir::ExprKind::Chars(_)
            | tir::ExprKind::Bytes(_)
            | tir::ExprKind::ToBytes { .. }
            | tir::ExprKind::FromBytes { .. }
            | tir::ExprKind::Words(_)
            | tir::ExprKind::Lines(_)
            | tir::ExprKind::File { .. }
            | tir::ExprKind::FromChars(_)
            | tir::ExprKind::Math { .. }
            | tir::ExprKind::Unary { .. }
            | tir::ExprKind::Move { .. }
            | tir::ExprKind::Pop { .. }
            | tir::ExprKind::Binary { .. }
            | tir::ExprKind::Interpolate { .. }
            | tir::ExprKind::Concat { .. }
            | tir::ExprKind::Compare { .. }
            | tir::ExprKind::Equal { .. }
            | tir::ExprKind::Break { .. }
            | tir::ExprKind::Continue { .. }
            | tir::ExprKind::Return(_)
            | tir::ExprKind::MutCall { .. }
            | tir::ExprKind::Assert { .. } => {}
        });
    }

    /// Whether an argument of `call` that is still to check can make an optional by itself, or
    /// holds one (see `Ranked`). Ranking stops at a `Concrete` value, so such a value can, unless
    /// it is an operator, whose value is never optional.
    fn late_optional(&mut self, call: &Inference<'_>) -> bool {
        (call.slots.iter().zip(call.args)).any(|(slot, arg)| {
            let e = &arg.value;
            let operator = matches!(
                e.kind,
                ast::ExprKind::Binary { .. } | ast::ExprKind::Unary { .. }
            );
            let ranked = slot.is_none().then(|| self.rank_value(e, &mut true));
            ranked.is_some_and(|r| {
                r.rank == Rank::Concrete && !operator || r.optional || r.holds_optional
            })
        })
    }

    /// An argument at a parameter of type `param`, which the call knows: it meets that type.
    fn known_argument(
        &mut self,
        call: &Inference<'_>,
        i: usize,
        e: &ast::Expr,
        param: Type,
    ) -> Checked {
        let Some(want) = self.known_in(call, param) else {
            return mark(self.operand(e, Expectation::Poisoned));
        };
        let want = self.table.resolve(want);
        // A mismatch shows the type as its declaration writes it. The text exists only for a type
        // that names no type parameter (see `resolve_field`), so `param` is that type.
        if let Some(text) = self.declared_text(call.declarer, i) {
            self.show(e.span, param, &text);
        }
        let origin = inferred_origin(call, param).unwrap_or_else(|| call.declarer.origin(i));
        let checked = mark(self.operand(e, Expectation::Required(want, origin)));
        self.refuse_valueless(read_jump(checked))
    }

    /// The report of the first member in `valued` whose part at the type parameter `t` is closed
    /// and breaks a bound of `t`. The bound's arguments are closed too. Each entry of `valued` is
    /// a member's place filled with `var`, its type and its span. A closed call checks it before
    /// its join (Q22), so that E0154, and no conflict, is the report, as `main` gives. It changes
    /// `with[t]`, which the caller puts back.
    fn broken_member(
        &mut self,
        sig: &GenericSig<'_>,
        (t, var): (usize, Type),
        with: &mut [Type],
        valued: &[(Type, Type, Span)],
    ) -> Option<Reported> {
        let bounds = sig.bounds.get(t - sig.owner.len())?;
        if bounds.list.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        for &(filled, ty, at) in valued {
            let snapshot = self.table.snapshot();
            let part = self.unify(filled, ty).then(|| {
                let part = self.table.resolve(var);
                // A bare literal resolves to `var`, which is an `Any` again after the rollback.
                let literal = matches!(part.kind(), TypeKind::Infer(_))
                    && self.table.default_open(part) != part;
                (part, literal)
            });
            self.table.rollback(snapshot);
            let part = part.or_else(|| {
                let inner = self.one_layer(self.table.shallow(filled))?;
                let snapshot = self.table.snapshot();
                let found = self.unify(inner, ty).then(|| {
                    let part = self.table.resolve(var);
                    (!part.holds_infer()).then_some((part, false))
                });
                self.table.rollback(snapshot);
                found.flatten()
            });
            if let Some((part, literal)) = part {
                let part = if literal {
                    self.table.fresh(Kind::Int, at)
                } else {
                    part
                };
                parts.push((part, at));
            }
        }
        // At most two distinct closed parts (`infer_call` already excludes `Type::NEVER` from
        // `valued`): more than two cannot form a non-`any` join.
        let mut closed = SmallTypes::Empty;
        let mut closed_many = false;
        for &(part, _) in &parts {
            if !part.holds_infer() && !closed.insert(part) {
                closed_many = true;
                break;
            }
        }
        let closed = (!closed_many).then(|| closed.as_slice());
        // Whether each bound names a parameter other than `t`, found once for all the parts.
        let names_other: Vec<bool> = (bounds.list.iter())
            .map(|bound| {
                bound
                    .all_types()
                    .flat_map(|arg| params_named(arg, Reach::Everywhere))
                    .any(|k| k != t)
            })
            .collect();
        let mut checked = SmallTypes::Empty;
        let mut seen_open: FxHashSet<Type> = FxHashSet::default();
        let mut budget = parts
            .len()
            .saturating_mul(SPECULATIVE_UNIFY_BUDGET_PER_PART);
        for &(part, at) in &parts {
            let defaulted = self.table.default_open(part);
            if defaulted.holds_infer() || checked.as_slice().contains(&defaulted) {
                continue;
            }
            if part.holds_infer()
                && self.open_part_meets_closed(part, closed, &mut seen_open, &mut budget)
            {
                continue;
            }
            with[t] = defaulted;
            for others in [false, true] {
                let mut broken = None;
                for (bound, &named) in bounds.list.iter().zip(&names_other) {
                    if named != others {
                        continue;
                    }
                    let applied = self.apply_bound(bound, with);
                    if applied.all_types().any(Type::holds_infer) {
                        continue;
                    }
                    #[cfg(test)]
                    super::infer::BROKEN_MEMBER_STEPS
                        .set(super::infer::BROKEN_MEMBER_STEPS.get() + 1);
                    if !self.conforms_applied(defaulted, &applied)
                        && let Err(reported) =
                            self.check_applied_bound(at, defaulted, &applied, None, None)
                    {
                        broken.get_or_insert(reported);
                    }
                }
                if broken.is_some() {
                    return broken;
                }
            }
            if !checked.insert(defaulted) {
                return None;
            }
        }
        None
    }

    /// Whether an open numeric `part` meets `closed`, or yields to the join. It also yields when
    /// `closed` is `None` or the speculative `budget` runs out. Checks exact unification or one
    /// optional layer on either side.
    fn open_part_meets_closed(
        &mut self,
        part: Type,
        closed: Option<&[Type]>,
        seen_open: &mut FxHashSet<Type>,
        budget: &mut usize,
    ) -> bool {
        if *budget == 0 {
            return true;
        }
        if self.table.is_open_var(part) {
            return closed.is_none_or(|items| !items.is_empty());
        }
        let Some(closed) = closed else {
            return true;
        };
        if seen_open.contains(&part) {
            return true;
        }
        let optional_part = if let TypeKind::Optional(inner) = part.kind() {
            Some(inner)
        } else {
            None
        };
        for &other in closed {
            let optional_other = if let TypeKind::Optional(inner) = other.kind() {
                Some((part, inner))
            } else {
                None
            };
            let pairs = [
                Some((part, other)),
                optional_other,
                optional_part.map(|inner| (inner, other)),
            ];
            for (a, b) in pairs.into_iter().flatten() {
                #[cfg(test)]
                super::infer::BROKEN_MEMBER_STEPS.set(super::infer::BROKEN_MEMBER_STEPS.get() + 1);
                match self.try_unify_speculative(a, b, budget) {
                    Some(true) => {
                        seen_open.insert(part);
                        return true;
                    }
                    None => return true,
                    Some(false) => {}
                }
            }
        }
        false
    }

    /// Checks each bound of a decided parameter of `call` whose type is closed, and gives the
    /// first failure, which poisons the call. Each other bound becomes an obligation on its
    /// variable, which runs once the variable's type holds no open variable (see
    /// `Checker::report_waiting`). A bound of a parameter in `by_context` reports at the call.
    #[expect(
        clippy::too_many_lines,
        reason = "checks plain-parameter copy rules and deferred interface bounds together"
    )]
    fn bound_obligations(
        &mut self,
        call: &Inference<'_>,
        (sig, index, by_context, hushed): (&GenericSig<'_>, &CallIndex, &[bool], &[bool]),
        decided: &[(usize, Type)],
        (span, failed): (Span, Option<Reported>),
    ) -> Option<Reported> {
        let owned = sig.owner.len();
        let mut broken = None;
        // A failed call decides nothing more: each open `Int` of it is `i64`, as on main.
        let close = |c: &Self, ty: Type| match failed {
            Some(_) => c.table.default_open(ty),
            None => c.table.resolve(ty),
        };
        let default_bounds = Bounds::default();
        // Check copy rules for every own type parameter with a binding (written, `mut`-bound, or
        // decided), so explicit type arguments and `mut` arguments cannot bypass `E0187`.
        if self.may_have_move_only() && !matches!(sig.declarer, Declarer::None) {
            let owner_name = sig.name.name.to_string();
            let allow_add = match sig.declarer {
                Declarer::Function(func_id) => {
                    let s = &self.signatures[func_id.0];
                    !s.span.in_prelude()
                        && s.conformance.is_none()
                        && !self.named_for_requirement.contains(&func_id)
                }
                Declarer::Fields(FieldOwner::Struct(_)) | Declarer::Variant(_, _) => {
                    !sig.name.span.in_prelude()
                }
                Declarer::None => {
                    unreachable!("`Declarer::None` should be filtered before copy obligations")
                }
            };
            for t in owned..sig.declared.len() {
                if hushed.get(t).copied().unwrap_or(false) {
                    continue;
                }
                let Some(var) = active_binding(call.bindings.found[t]) else {
                    continue;
                };
                let bounds = sig.bounds.get(t - owned).unwrap_or(&default_bounds);
                debug_assert!(
                    !bounds.poisoned_no_copy,
                    "call type parameters should allow `NoCopy` without poisoning"
                );
                if bounds.no_copy {
                    continue;
                }
                let at = call.origin.get(t).unwrap_or_else(|| {
                    if by_context.get(t).copied().unwrap_or(false) {
                        span
                    } else {
                        bound_site(call, &index.members[t], span)
                    }
                });
                let param = sig.declared[t];
                let help = self.plain_param_help(bounds, param, &owner_name, allow_add);
                let ty = close(self, var);
                if ty.holds_infer() {
                    self.record_copy_obligation(
                        CopyObligation {
                            at,
                            on: var,
                            kind: CopyObligationKind::PlainParam {
                                param,
                                owner: owner_name.clone(),
                                help,
                            },
                            call: None,
                        },
                        self.table.resolve(var),
                    );
                } else if let Err(reported) =
                    self.check_copy_param(at, ty, bounds, param, &owner_name, help)
                {
                    broken.get_or_insert(reported);
                }
            }
        }
        // The type arguments are the same for each parameter: they are made once.
        let mut with = None;
        let mut check_one = |this: &mut Self,
                             t: usize,
                             var: Type,
                             bound: &Bound,
                             with: &mut Option<(Vec<Type>, bool)>| {
            let at = call.origin.get(t).unwrap_or_else(|| {
                if by_context[t] {
                    span
                } else {
                    bound_site(call, &index.members[t], span)
                }
            });
            let ty = close(this, var);
            let (with, open) = with.get_or_insert_with(|| {
                let with: Vec<Type> = (call.bindings.found.iter())
                    .map(|&ty| close(this, listed(ty)))
                    .collect();
                let open = with.iter().any(|t| t.holds_infer());
                (with, open)
            });
            let applied = this.apply_bound(bound, with);
            // A bound on a closed type is checked at the call: a failed one poisons it.
            if !ty.holds_infer() && !*open {
                let result_ok = (with.get(1) == Some(&ty)).then(|| with[0]);
                if let Err(reported) =
                    this.check_applied_bound_with_ok(at, ty, &applied, None, None, result_ok, false)
                {
                    broken.get_or_insert(reported);
                }
                return;
            }
            let on = this.table.resolve(var);
            let (wait_on, arg_cursor) = this.bound_watch_or_closed(on, &applied);
            this.record_bound_obligation(
                BoundObligation {
                    at,
                    bound: applied,
                    on: var,
                    arg_cursor: std::cell::Cell::new(arg_cursor),
                    call: None,
                    need_method: None,
                    implied: None,
                },
                wait_on,
            );
        };
        for &(t, var) in decided {
            debug_assert!(
                t >= owned,
                "decided parameter should not belong to the enclosing owner"
            );
            debug_assert!(
                t < sig.declared.len(),
                "decided parameter index should stay within declared parameters"
            );
            let bounds = sig.bounds.get(t - owned).unwrap_or(&default_bounds);
            for bound in &bounds.list {
                check_one(self, t, var, bound, &mut with);
            }
        }
        // Early-bound parameters whose bound waited on a parameter decided later in `join`.
        if let Some(early) = &call.early
            && !early.waiting.is_empty()
        {
            let mut waits: Vec<_> = early.waiting.iter().collect();
            waits.sort_unstable_by_key(|&(&waits_for, _)| waits_for);
            for (&waits_for, list) in waits {
                if hushed.get(waits_for).copied().unwrap_or(false)
                    || call
                        .bindings
                        .found
                        .get(waits_for)
                        .copied()
                        .flatten()
                        .is_none_or(|t| t == *REJECTED)
                {
                    continue;
                }
                for &(t, j) in list {
                    if hushed.get(t).copied().unwrap_or(false)
                        || index
                            .bound_named
                            .get(t)
                            .is_some_and(|named| named.iter().any(|&q| hushed[q]))
                    {
                        continue;
                    }
                    let Some(var) = active_binding(call.bindings.found[t]) else {
                        continue;
                    };
                    let bound = &sig.bounds[t - owned].list[j];
                    if !bound
                        .all_types()
                        .all(|arg| self.known(&call.bindings, arg).is_some())
                    {
                        continue;
                    }
                    check_one(self, t, var, bound, &mut with);
                }
            }
        }
        broken
    }

    /// Meets `expected`, the call's context, after the members decided what they could. Under a
    /// required type the return type meets the whole type first (unify before wrap), also for a
    /// parameter that no argument decides. A unification that breaks a bound gives way to the wrap.
    /// As the guide of a late argument (`whole`) it meets the whole context first, which takes the
    /// most values, and checks no bound: the late arguments decide more, and the bounds are checked
    /// when the call is closed. Under a required optional, the late arguments are closed first
    /// (Q26). A late argument that can make an optional takes the `?` (`first(m.mkl())` for
    /// `-> [X?]`). When none can make an optional, the call meets the payload
    /// first, and its result wraps once at the top. An example is `fst(p.mkb())` under `i64?`,
    /// where `mkb` gives `Pr<i64, X>`. `None` when the call is a member of an outer join, which
    /// decides its variables, or has no context to meet; else whether it met it.
    fn meet_context(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        decided: &[(usize, Type)],
        (expected, whole): (Expectation, bool),
    ) -> Option<bool> {
        let want = match expected {
            Expectation::Required(want, _) if whole && !self.late_optional(call) => {
                (self.one_layer(want).unwrap_or(want), want)
            }
            Expectation::Required(want, _) => (want, want),
            Expectation::Member | Expectation::None | Expectation::Poisoned => return None,
        };
        let (first, want) = want;
        let ret = sig.ret?;
        if want.holds_hole() || decided.is_empty() {
            return None;
        }
        // The value of a safe call is optional: peel one outer `Result` layer before meeting it,
        // and reject a context that is not optional after that.
        let (wrap_safe, first, want) = if self.body.hints.flags.safe_call == Some(call.at) {
            if matches!(want.kind(), TypeKind::Optional(_)) {
                (false, first, want)
            } else if let Some(inner) = self.one_layer(want) {
                if matches!(inner.kind(), TypeKind::Optional(_)) {
                    (false, inner, inner)
                } else if self.table.is_open_var(inner) {
                    (true, inner, inner)
                } else {
                    return Some(false);
                }
            } else {
                return Some(false);
            }
        } else {
            (false, first, want)
        };
        let with: Vec<Type> = (call.bindings.found.iter())
            .map(|&ty| self.table.resolve(listed(ty)))
            .collect();
        let ret = self.subst_open(ret, &with)?;
        // Unify before wrap: under a required type, the result meets the whole type first, also
        // for a parameter that no argument decides, as the `T` of `none()`. A unification that
        // breaks a bound gives way to the wrap. As a guide (`whole`), the call is no conversion
        // point yet: its late arguments decide more, and a bound is checked when the call is
        // closed.
        let open_before: Vec<bool> = (decided.iter())
            .map(|&(_, var)| self.table.resolve(var).holds_infer())
            .collect();
        let use_span = self
            .active_write_target(call.at)
            .map_or(call.at, |wt| wt.value_span);
        if wrap_safe {
            return Some(
                self.unify_use(super::as_optional(ret), want, use_span)
                    .is_ok(),
            );
        }
        let mut meets = |want: Type| {
            let inner = self.one_layer(want);
            if whole || inner.is_none() {
                return self.unify_use(ret, want, use_span).is_ok()
                    || inner.is_some_and(|inner| self.unify_use(ret, inner, use_span).is_ok());
            }
            let snapshot = self.table.snapshot();
            if self.unify_use(ret, want, use_span).is_ok()
                && self.ready_bounds_hold(snapshot)
                && self.closed_bounds_hold(call, sig, decided, &open_before)
            {
                self.keep_snapshot(snapshot);
                return true;
            }
            self.table.rollback(snapshot);
            // The wrap, else the unification that breaks a bound: the bound reports (E0154).
            inner.is_some_and(|inner| self.unify_use(ret, inner, use_span).is_ok())
                || self.unify_use(ret, want, use_span).is_ok()
        };
        Some(meets(first) || first != want && meets(want))
    }

    /// Whether each bound of a parameter in `decided` holds, for each parameter that was open
    /// before (`open_before`) and that the result's unification closed. Such a bound is checked
    /// after the context is met (`bound_obligations`), so the unification tests it first.
    fn closed_bounds_hold(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        decided: &[(usize, Type)],
        open_before: &[bool],
    ) -> bool {
        let owned = sig.owner.len();
        let mut with = None;
        (decided.iter().zip(open_before)).all(|(&(t, var), &open)| {
            let bounds = sig.bounds.get(t - owned).map_or(&[][..], |b| &b.list[..]);
            if !open || bounds.is_empty() {
                return true;
            }
            let with: &Vec<Type> = with.get_or_insert_with(|| {
                (call.bindings.found.iter())
                    .map(|&ty| self.table.resolve(listed(ty)))
                    .collect()
            });
            (bounds.iter()).all(|bound| !self.bound_breaks(var, bound, with))
        })
    }

    /// Records each open parameter of `call` that the result names in `self.waits`.
    fn record_waits(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        decided: &[(usize, Type)],
        in_result: &[bool],
    ) {
        if sig.params.contains(&None) || sig.ret.is_none() {
            self.table_state.waits.remove(&super::wait_key(call.at));
            return;
        }
        let waits: Vec<(Type, OpenParam)> = (decided.iter())
            .filter(|&&(t, var)| {
                if !in_result[t] || !self.table.resolve(var).holds_infer() {
                    return false;
                }
                // An argument at a non-bare parameter (such as `Err("e")` at `Result<T, string>`)
                // that already recorded its own wait reports instead of this outer call.
                let mut roots = None;
                let inner_waits = !self.table_state.waits.is_empty()
                    && (call.slots.iter().zip(sig.params))
                        .filter(|(_, param)| {
                            param.is_some_and(|param| {
                                names_outside_assoc(param, t)
                                    && !matches!(param.kind(), TypeKind::Param(..))
                            })
                        })
                        .filter_map(|(slot, _)| slot.as_ref()?.as_ref().ok())
                        .map(|mut e| {
                            while let tir::ExprKind::Dbg { operand, .. } = &e.kind {
                                e = operand;
                            }
                            e
                        })
                        .any(|e| {
                            self.table_state
                                .waits
                                .get(&super::wait_key(e.span))
                                .is_some_and(|list| {
                                    let outer_roots =
                                        roots.get_or_insert_with(|| self.table.open_roots(var));
                                    list.iter().any(|&(inner_var, _)| {
                                        self.table
                                            .open_roots(inner_var)
                                            .iter()
                                            .any(|r| outer_roots.contains(r))
                                    })
                                })
                        });
                !inner_waits
            })
            .map(|&(t, var)| (var, OpenParam::of(sig, t)))
            .collect();
        if waits.is_empty() {
            self.table_state.waits.remove(&super::wait_key(call.at));
        } else {
            self.table_state
                .waits
                .insert(super::wait_key(call.at), waits);
            // A function call with a labeled argument failed (E0055). On `main` it is then
            // checked as alone, so it reports its own parameter at any place.
            if matches!(call.declarer, Declarer::Function(_))
                && call.args.iter().any(|arg| arg.label.is_some())
            {
                self.table_state.labeled_waits.insert(call.at);
            }
        }
    }

    /// Whether an untyped named `let` or a `unit`-function `return` waits for this call's result.
    fn open_let_call(
        &self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        expected: Expectation,
    ) -> bool {
        expected == Expectation::None
            && self.open_let_value(call.at)
            && !sig.params.contains(&None)
            && sig.ret.is_some()
    }

    /// Whether an outer join, an untyped named `let`, or a `unit`-function `return` waits for
    /// this call's result.
    fn outer_waits(
        &self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        expected: Expectation,
    ) -> bool {
        expected == Expectation::Member || self.open_let_call(call, sig, expected)
    }

    /// Poisons open `Any` roots on result-named parameters when a failed call waits for an outer
    /// `let` or join. Leaves `Kind::Int` obligations intact.
    fn poison_failed_outer_waits(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        in_result: &[bool],
        named: usize,
    ) {
        let own_start = sig.owner.len();
        let own_unfixed_in_ret = (own_start..sig.declared.len()).any(|t| {
            in_result[t]
                && (t >= own_start + named
                    || call.bindings.found[t].is_none_or(|ty| ty == *REJECTED))
        });
        let start = if own_unfixed_in_ret { 0 } else { own_start };
        let range = start..sig.declared.len();
        for (&is_result, &found) in in_result[range.clone()]
            .iter()
            .zip(&call.bindings.found[range])
        {
            if is_result
                && let Some(ty) = found
                && ty != NO_BINDING
                && ty != *REJECTED
            {
                let ty = self.table.resolve(ty);
                if ty.holds_infer() {
                    self.table.poison_any(ty);
                }
            }
        }
    }

    /// Closes the decided parameters of `call` at the top. When an outer join, named `let`, or
    /// `unit`-function `return` waits (`outer_waits`), result-named parameters stay open or poison
    /// on failure. Non-result parameters still check now. Else each open `Int` takes `i64`, and an
    /// open parameter is E0050. A result that misses a required type (`met`) stays for its caller,
    /// unless one member (`lone`) owns it (S26b).
    fn close_call(
        &mut self,
        call: &mut Inference<'_>,
        sig: &GenericSig<'_>,
        (index, decided, lone): (&CallIndex, &[(usize, Type)], &[Lone]),
        (expected, met): (Expectation, Option<bool>),
        named: usize,
    ) -> Result<(), Poisoned> {
        let broken_param = sig.params.contains(&None);
        let open_let_site = self.open_let_call(call, sig, expected);
        let has_failed_slot = call.has_failed_slot();
        let outer_waits = expected == Expectation::Member || open_let_site;
        if outer_waits {
            let in_result = result_names(sig);
            if has_failed_slot {
                self.poison_failed_outer_waits(call, sig, &in_result, named);
            } else {
                // A parameter that the result names and that is still open waits for the outer
                // call. That call reports it when it settles no type for it.
                self.record_waits(call, sig, decided, &in_result);
            }
            // The outer join reaches a parameter only through the result: one that the result
            // does not name gets its type from no context, so it is E0050 now. The value keeps
            // its type, which does not name the parameter.
            for &(t, var) in decided {
                let ty = self.table.resolve(var);
                if sig.ret.is_none() || in_result[t] || !ty.holds_infer() {
                    continue;
                }
                let closed = self.table.default_non_local(ty);
                if closed != ty {
                    let _ = self.unify(ty, closed);
                }
                let resolved = self.table.resolve(var);
                if self.table.holds_non_local(resolved) {
                    if self.table.reported_open_non_local(resolved) {
                        if open_let_site {
                            let reported = self.proof(call.at); // proof: quiet reader
                            return Err(Poisoned::untyped(reported));
                        }
                        break;
                    }
                    if broken_param || failed_at_param(call, index, t) {
                        self.table.poison_non_local(resolved);
                        continue;
                    }
                    let reported = self
                        .report_waiting_calls(call, sig, (t, ty, usize::MAX))
                        .unwrap_or_else(|| self.cannot_infer(sig, t));
                    // One E0050 for the call: its other parameters report nothing more.
                    for &(_, var) in decided {
                        self.table.poison_non_local(var);
                    }
                    if open_let_site {
                        return Err(Poisoned::untyped(reported));
                    }
                    break;
                }
            }
            return Ok(());
        }
        if let Some(poisoned) = self.required_mismatch(call, sig, lone, (expected, met)) {
            return Err(poisoned);
        }
        for &(_, var) in decided {
            let ty = self.table.resolve(var);
            let closed = self.table.default_non_local(ty);
            if closed != ty {
                let _ = self.unify(ty, closed);
            }
        }
        let mut kept_open = false;
        for &(t, var) in decided {
            let ty = self.table.resolve(var);
            call.bindings.found[t] = Some(ty);
            if ty.holds_infer() {
                if !self.table.holds_non_local(ty) {
                    kept_open = true;
                    continue;
                }
                // An inner call reported the parameter that this one holds (see the `Member` case).
                if self.table.reported_open_non_local(ty) {
                    let reported = self.proof(call.at); // proof: quiet reader
                    return Err(Poisoned::untyped(reported));
                }
                self.table.poison_non_local(ty);
                // A parameter's or the result type that is not found may be what would decide it.
                // So may an argument at a place of `t` that failed with no type: a `mut` argument
                // that is no place.
                if broken_param || sig.ret.is_none() || failed_at_param(call, index, t) {
                    let reported = self.proof(call.at); // proof: declaration
                    return Err(Poisoned::untyped(reported));
                }
                if expected == Expectation::Poisoned {
                    let reported = self.proof(call.at); // proof: quiet reader
                    return Err(Poisoned::untyped(reported));
                }
                // A misfit needs a known context, and a parameter that the result names and that
                // no member gave a part of: else the open part is the fault, as `None` for `B` is.
                if let Expectation::Required(want, _) = expected
                    && met == Some(false)
                    && matches!(ty.kind(), TypeKind::Infer(_))
                    && sig.ret.is_some_and(|ret| names_outside_assoc(ret, t))
                    && self.known_context(call, want)
                {
                    return Err(self.misfit(call, sig, t));
                }
                let reported = self
                    .report_waiting_calls(call, sig, (t, ty, usize::MAX))
                    .unwrap_or_else(|| self.cannot_infer(sig, t));
                return Err(Poisoned::untyped(reported));
            }
        }
        if kept_open {
            let in_result = result_names(sig);
            self.record_waits(call, sig, decided, &in_result);
        }
        Ok(())
    }

    /// E0050 at each waiting call among the first `before` arguments of `call` at places of the
    /// parameter `t`: an argument that is a generic call or construction whose type holds `ty`,
    /// which `call` leaves open. Each reports its own parameter, as on `main`, where such a call
    /// waits for the others and is then checked with no context. A call at a parameter type that
    /// is `t` alone, or one inside another value, does not wait there: `call` reports `t`. `None`
    /// when no such call reports.
    fn report_waiting_calls(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        (t, ty, before): (usize, Type, usize),
    ) -> Option<Reported> {
        let roots = self.table.non_local_open_roots(ty);
        let holds = |table: &super::infer::Table, ty: Type| {
            table.open_roots(ty).iter().any(|r| roots.contains(r))
        };
        let waiting: Vec<Span> = (call.slots.iter().zip(sig.params).take(before))
            .filter(|(_, param)| {
                param.is_some_and(|param| {
                    names_outside_assoc(param, t) && !matches!(param.kind(), TypeKind::Param(..))
                })
            })
            .filter_map(|(slot, _)| slot.as_ref()?.as_ref().ok())
            // `dbg(x)` gives `x` its context, so `x` waits in its place.
            .map(|mut e| {
                while let tir::ExprKind::Dbg { operand, .. } = &e.kind {
                    e = operand;
                }
                e
            })
            .filter(|e| {
                matches!(
                    e.kind,
                    tir::ExprKind::Call { .. }
                        | tir::ExprKind::Struct { .. }
                        | tir::ExprKind::Variant { .. }
                ) && holds(&self.table, e.ty)
            })
            .map(|e| e.span)
            .collect();
        let labeled = (call.args.iter().take(before))
            .map(|arg| arg.value.span)
            .filter(|span| self.table_state.labeled_waits.contains(span));
        let waiting: Vec<Span> = labeled.chain(waiting).collect();
        let mut first = None;
        for span in waiting {
            let key = super::wait_key(span);
            let Some(mut waits) = self.table_state.waits.remove(&key) else {
                continue;
            };
            if let Some(pos) = waits.iter().position(|&(var, _)| holds(&self.table, var)) {
                let (_, open) = waits.remove(pos);
                // Each waiting call reports, as on `main`; the first is the call's report.
                let reported = self.error(open.kind(true));
                first.get_or_insert(reported);
            }
            if !waits.is_empty() {
                self.table_state.waits.insert(key, waits);
            }
        }
        if first.is_some() {
            self.table.poison_non_local(ty);
        }
        first
    }

    /// After the call `call` failed: E0050 for the first parameter that no failure reached and that
    /// a waiting call in one of its members leaves open. The outer call settles no type now, so
    /// the waiting call gets none, as on `main`. A `None` or `[]` member waits for nothing.
    fn report_left_open(
        &mut self,
        call: &mut Inference<'_>,
        sig: &GenericSig<'_>,
        decided: &[(usize, Type)],
        quiet: &[usize],
    ) {
        if sig.params.contains(&None) || sig.ret.is_none() {
            return;
        }
        for &(t, var) in decided.iter().filter(|(t, _)| !quiet.contains(t)) {
            let ty = self.table.resolve(var);
            if !self.table.holds_non_local(ty) || self.table.reported_open_non_local(ty) {
                continue;
            }
            let waits = (call.slots.iter_mut().zip(sig.params))
                .filter(|(_, param)| param.is_some_and(|param| names_outside_assoc(param, t)))
                .filter_map(|(slot, _)| slot.as_mut()?.as_mut().ok())
                .any(|e| super::join::waiting_call(&self.table, e, ty));
            if waits {
                self.cannot_infer(sig, t);
                for &(_, var) in decided {
                    self.table.poison_non_local(var);
                }
                return;
            }
        }
    }

    /// The mismatch of a result that does not meet the required type of `expected`. It is
    /// reported at the one member of the result's parameter (S26b, see `lone_mismatch`). `None`
    /// when the result converts, or no such member exists.
    fn required_mismatch(
        &mut self,
        call: &Inference<'_>,
        sig: &GenericSig<'_>,
        lone: &[Lone],
        (expected, met): (Expectation, Option<bool>),
    ) -> Option<Poisoned> {
        let Expectation::Required(want, origin) = expected else {
            return None;
        };
        if met != Some(false) {
            return None;
        }
        let with: Vec<Type> = (call.bindings.found.iter())
            .map(|&ty| self.table.resolve(listed(ty)))
            .collect();
        // A result that converts to `want` at the top, as `Circle` to `any Shape`, fits.
        let ret = sig.ret.map(|ret| self.table.resolve(ret.subst(&with)));
        let snapshot = self.table.snapshot();
        let converts = ret.is_some_and(|ret| {
            let ret = self.table.default_open(ret);
            self.conversion(ret, want).is_some()
        });
        self.table.rollback(snapshot);
        if converts {
            return None;
        }
        let reported = self.lone_mismatch(sig, (lone, &with), want, origin)?;
        Some(Poisoned {
            mismatch: true,
            ..Poisoned::typed(want, reported)
        })
    }

    /// The `mut` places of `call` against `want`, the type of `expected`, before the other
    /// arguments. A place binds the parameters that its parameter names (see `infer_call`): that is
    /// the closed form. When its result does not convert to `want`, the call is open at `want`, and
    /// a place is no member of the open form (Q19). So each parameter that a place binds, and that
    /// the call does not write, takes the type that `want` makes of it. As in `meet_context`, a
    /// required optional comes whole first. Each place that does not
    /// have the type of its parameter then gets E0170, and the other arguments meet the types that
    /// `want` gave. Nothing changes when a place failed already, or when `want` does not decide the
    /// type of each place. `named` is the count of the type arguments that the call writes.
    #[expect(
        clippy::too_many_lines,
        reason = "context check, open-assoc deferral, and binding update stay together"
    )]
    fn mut_against_context(
        &mut self,
        call: &mut Inference<'_>,
        sig: &GenericSig<'_>,
        named: usize,
        expected: Expectation,
    ) {
        let (Some(site), Some(ret)) = (sig.mut_site, sig.ret) else {
            return;
        };
        let Expectation::Required(want, _) = expected else {
            return;
        };
        let held = |i: usize| call.mut_shapes.iter().any(|&(k, _)| k == i);
        if (0..call.slots.len())
            .any(|i| site.muts[i] && matches!(call.slots[i], Some(Err(_))) && !held(i))
        {
            return;
        }
        let snapshot = self.table.snapshot();
        // A parameter that no place binds is open in both forms.
        let mut with: Vec<Type> = (call.bindings.found.iter())
            .map(|&ty| match ty.filter(|&ty| ty != *REJECTED) {
                Some(ty) => self.table.resolve(ty),
                None => self.table.fresh(Kind::Any, call.at),
            })
            .collect();
        let closed = self.table.resolve(ret.subst(&with));
        let closed = self.table.default_open(closed);
        if self.conversion(closed, want).is_some() {
            self.table.rollback(snapshot);
            return;
        }
        // Each parameter that a place binds is open again, for the context to decide.
        let written = sig.owner.len() + named;
        let mut opened = vec![false; with.len()];
        for pattern in (call.mut_shapes.iter()).filter_map(|&(i, _)| sig.params[i]) {
            for (t, ty) in with.iter_mut().enumerate().skip(written) {
                if !opened[t] && names_outside_assoc(pattern, t) {
                    opened[t] = true;
                    *ty = self.table.fresh(Kind::Any, call.at);
                }
            }
        }
        let ret = ret.subst(&with);
        // Unify before wrap, as `meet_context` does: under a required type the places take the
        // whole type first, when no other argument can decide their parameters. The other
        // arguments are not checked yet: in `put(mut names, 1)` the `1` decides `T`, so the
        // result wraps.
        let decided_elsewhere = (0..call.args.len()).any(|i| {
            !site.muts[i]
                && sig.params[i].is_some_and(|param| {
                    (opened.iter().enumerate())
                        .any(|(t, &open)| open && names_outside_assoc(param, t))
                })
        });
        let inner = self.one_layer(want).unwrap_or(want);
        let (first, then) = if decided_elsewhere {
            (inner, want)
        } else {
            (want, inner)
        };
        let snapshot_first = self.table.snapshot();
        let mut meets = self.unify(ret, first);
        if !meets && first != then {
            self.table.rollback(snapshot_first);
            meets = self.unify(ret, then);
        } else {
            self.keep_snapshot(snapshot_first);
        }
        let wants: Vec<Option<Type>> = (call.mut_shapes.iter())
            .map(|&(i, _)| {
                let ty = self.table.pick_type(sig.params[i]?.subst(&with));
                (meets && !ty.holds_infer()).then_some(ty)
            })
            .collect();
        let decided: Vec<Option<Type>> = (with.iter().zip(&opened))
            .map(|(&ty, &open)| {
                let ty = self.table.pick_type(ty);
                (open && !ty.holds_infer()).then_some(ty)
            })
            .collect();
        self.table.rollback(snapshot);
        if wants.contains(&None) {
            return;
        }
        let mut misfit = false;
        let mut apply_decided = false;
        for ((i, shape), fit) in std::mem::take(&mut call.mut_shapes).into_iter().zip(wants) {
            let (Some(pattern), Some(fit)) = (sig.params[i], fit) else {
                continue;
            };
            let write = self.table.resolve(shape.write);
            if !shape.has_chain()
                && super::assoc::pick_open_assoc_pair(&self.table, write, fit).is_some()
            {
                if !self.table.pair_reported_open(write, fit) {
                    apply_decided = true;
                }
                call.mut_shapes.push((i, shape));
                continue;
            }
            if shape.writes(fit)
                || (!shape.has_chain()
                    && (write == fit
                        || (write.holds_infer()
                            && self.unify_use(write, fit, call.args[i].value.span).is_ok())))
            {
                call.mut_shapes.push((i, shape));
                continue;
            }
            misfit = true;
            let reported =
                self.report_mut_type(&call.args[i].value, &shape, (site, i), (fit, pattern));
            call.failed.get_or_insert(reported);
            call.slots[i] = Some(Err(mismatch_poison(reported)));
        }
        // The call failed at its places or deferred an open `Assoc` place to `mut_final`.
        if misfit || apply_decided {
            // The context binds these parameters, not the `mut` argument: no label names it.
            for (t, ty) in decided.into_iter().enumerate() {
                if ty.is_some() {
                    call.bindings.found[t] = ty;
                    call.origin.set(t, None);
                }
            }
        }
    }

    /// The E0032 of S26b: the result type `sig.ret` is a decided parameter or its optional, which
    /// has one member in `lone`, and `want` does not take it. The mismatch stands at that member,
    /// against the part of `want` at it. `with` is the call's type arguments so far.
    fn lone_mismatch(
        &mut self,
        sig: &GenericSig<'_>,
        (lone, with): (&[Lone], &[Type]),
        want: Type,
        origin: Origin,
    ) -> Option<Reported> {
        let ret = sig.ret?;
        let (bare, wanted) = match ret.kind() {
            // An optional result of a function never converts to a `want` that is not optional:
            // the call reports as a whole, as on `main`. `Some(1)` under `string` reports at `1`.
            TypeKind::Optional(_)
                if matches!(sig.declarer, Declarer::Function(_))
                    && !matches!(want.kind(), TypeKind::Optional(_)) =>
            {
                return None;
            }
            TypeKind::Optional(inner) => (inner, payload(want)),
            _ => (ret, want),
        };
        let ret_bare = bare;
        let TypeKind::Param(_, t) = bare.kind() else {
            return None;
        };
        // A bound of `T` takes the member's own type, so the call reports as a whole, as on
        // `main`.
        let bounded = (t as usize)
            .checked_sub(sig.owner.len())
            .and_then(|k| sig.bounds.get(k))
            .is_some_and(|bounds| !bounds.list.is_empty());
        if bounded {
            return None;
        }
        let &(_, at, got, param) = lone.iter().find(|&&(i, ..)| i == t as usize)?;
        let param = param?;
        let mut with = with.to_vec();
        with[t as usize] = wanted;
        let member_want = param.subst(&with);
        let got = self.table.resolve(got);
        // A member whose type differs only by the wraps of `wanted` makes the result take too
        // many (Q24): the call reports as a whole. For a whole member, only an open one counts,
        // as `1` in `id(1)` under `u8??`. A closed one, as `g: G` in `id(g)` under `G??`, gets the
        // directed report, as on `main`. A part, as `kp(5)` in `snd(kp(5))`, counts open or
        // closed: its wraps are inside the member's place.
        let mut unwrapped = wanted;
        while let TypeKind::Optional(inner) = unwrapped.kind() {
            unwrapped = inner;
        }
        with[t as usize] = unwrapped;
        let bare = param.subst(&with);
        let snapshot = self.table.snapshot();
        let wraps_only = unwrapped != wanted
            && (param != ret_bare || got.holds_infer())
            && self.unify(got, bare);
        self.table.rollback(snapshot);
        let got = self.table.default_open(got);
        if got == member_want || wraps_only || wanted.holds_infer() || member_want.holds_infer() {
            return None;
        }
        let d = self.mismatch(at, None, member_want, got, origin);
        Some(self.diagnostics.error(d))
    }

    /// Compares each `mut` argument's place with its parameter's type once inference and
    /// associated types finish. The types must match exactly: no conversion applies, and open
    /// inference variables or associated types can settle later. This pass also reports a place
    /// that goes through `?.`, picking its label from the final type. `list` holds the type
    /// arguments when the call inferred them all.
    fn mut_final(
        &mut self,
        call: &mut Inference<'_>,
        sig: &GenericSig<'_>,
        args: &[ast::Arg],
        list: Option<TypeArgs>,
    ) {
        let Some(site) = sig.mut_site else { return };
        for (i, mut shape) in std::mem::take(&mut call.mut_shapes) {
            let pattern = sig.params[i].expect("a `mut` argument should have a parameter type");
            let chain = shape.has_chain();
            if !chain && list.is_none() {
                continue;
            }
            let want = match list {
                Some(list) => self
                    .subst_open(pattern, list.get())
                    .and_then(|ty| self.normalize_for_deferred(ty)),
                None => Some(self.printed(&call.bindings, pattern)),
            };
            let Some(want) = want else { continue };
            let Some(write) = self.normalize_for_deferred(shape.write) else {
                continue;
            };
            if !chain {
                let mut pending = self.table.open_assocs_to_watch(want, write);
                if let Some(watch) = pending.take_next(&self.table) {
                    if !self.table.pair_reported_open(want, write) {
                        let entry = super::mut_args::DeferredMutArg::from_site(
                            args[i].value.span,
                            (write, shape.read, shape.raw_ty),
                            (want, pattern),
                            (site, i),
                            pending,
                        );
                        self.defer_mut_arg(watch, entry);
                    }
                    continue;
                }
            }
            if !chain
                && (shape.writes(want)
                    || write == want
                    || ((write.holds_infer() || want.holds_infer())
                        && self.unify_use(write, want, args[i].value.span).is_ok()))
            {
                continue;
            }
            if !chain
                && let Some(reported) = self.try_report_use_conflict(
                    args[i].value.span,
                    shape.raw_ty,
                    None,
                    write,
                    want,
                )
            {
                call.slots[i] = Some(Err(mismatch_poison(reported)));
                continue;
            }
            if !chain {
                shape.write = write;
                shape.read = write;
            }
            let reported = self.report_mut_type(&args[i].value, &shape, (site, i), (want, pattern));
            if !chain {
                call.slots[i] = Some(Err(mismatch_poison(reported)));
            }
        }
    }

    /// Checks the bounds of the parameters `bound`, which a binding has just bound, and the bounds
    /// that wait for them. An associated type that a parameter type writes through the parameter
    /// exists only if the bound holds. A bound whose arguments name a parameter that is not bound
    /// yet waits for it (see `Early::waiting`). It is checked as soon as a binding binds what it
    /// names, before any argument that waits for the associated type is checked.
    ///
    /// A bound that fails is reported once, and the call fails. Each parameter whose bound failed
    /// is then rejected (see `Bindings::reject`). The arguments after it are checked for their own
    /// mistakes, not against the type that the bound rejected. All the due bounds are checked
    /// first, so that each bound that fails is reported, also two of one parameter. A bound of a
    /// parameter that is rejected already has nothing to check.
    ///
    /// The work is linear in the parameters. The substitution list is built once for the call
    /// (see `Early::with`), and a binding takes only the bounds that wait for its parameters.
    fn check_early(&mut self, call: &mut Inference<'_>, bound: &[usize], at: Span, written: bool) {
        let Inference {
            bindings,
            origin,
            failed,
            early,
            ..
        } = call;
        let Some(early) = early else { return };
        let (owned, bounds) = (early.owned, early.bounds);
        if let Some(with) = &mut early.with {
            for &i in bound {
                #[cfg(test)]
                LISTED.set(LISTED.get() + 1);
                with[i] = listed(bindings.found[i]);
            }
        }
        let count = |i: usize| {
            (i.checked_sub(owned).and_then(|k| bounds.get(k))).map_or(0, |b| b.list.len())
        };
        if early.waiting.is_empty() && bound.iter().all(|&i| count(i) == 0) {
            return;
        }
        let mut due: Vec<(usize, usize)> = Vec::new();
        for &i in bound {
            due.extend(early.waiting.remove(&i).into_iter().flatten());
        }
        for &i in bound {
            due.extend((0..count(i)).map(|j| (i, j)));
        }
        let mut rejected = Vec::new();
        for (i, j) in due {
            #[cfg(test)]
            EXAMINED.set(EXAMINED.get() + 1);
            // A bound of a parameter that is rejected already has nothing to check.
            if bindings.found[i] == Some(*REJECTED) {
                continue;
            }
            let bound = &bounds[i - owned].list[j];
            if let Some(waits_for) = bound
                .all_types()
                .find_map(|arg| bindings.unknown_param(arg))
            {
                early.waiting.entry(waits_for).or_default().push((i, j));
                continue;
            }
            // An associated type with no conformance for its base never resolves. The bound that
            // fails for that base reports it, so this bound has nothing to wait for.
            if !bound
                .all_types()
                .all(|arg| self.known(bindings, arg).is_some())
            {
                continue;
            }
            let ty = self.table.resolve(
                bindings.found[i].expect("a parameter that a binding bound should have a type"),
            );
            let with = early.with.get_or_insert_with(|| {
                #[cfg(test)]
                LISTED.set(LISTED.get() + bindings.found.len());
                bindings
                    .found
                    .iter()
                    .map(|&t| self.table.resolve(listed(t)))
                    .collect()
            });
            let applied = self.apply_bound(bound, with);
            if let Some((wait_on, arg_cursor)) = self.open_bound_watch(ty, &applied) {
                self.record_bound_obligation(
                    BoundObligation {
                        at: origin.get(i).unwrap_or(at),
                        bound: applied,
                        on: ty,
                        arg_cursor: std::cell::Cell::new(arg_cursor),
                        call: None,
                        need_method: None,
                        implied: None,
                    },
                    wait_on,
                );
                continue;
            }
            let result_ok = (with.get(1) == Some(&ty)).then(|| with[0]);
            if let Err(reported) = self.check_applied_bound_with_ok(
                origin.get(i).unwrap_or(at),
                ty,
                &applied,
                None,
                None,
                result_ok,
                written,
            ) {
                *failed = Some(reported);
                rejected.push(i);
            }
        }
        for i in rejected {
            bindings.reject(i);
            if let Some(with) = &mut early.with {
                with[i] = NO_BINDING;
            }
        }
    }

    /// Whether each parameter that `context` binds meets its bounds (`Checker::conforms`, which
    /// reports only a query that is too deep). A bound whose arguments name a parameter that
    /// `context` leaves unbound is not decided yet, as in `check_early`, and holds here. The work
    /// is one query for each bound of the callee.
    fn meets_bounds(&mut self, all: &[Bounds], owned: usize, context: &Bindings) -> bool {
        let with: Vec<Type> = context
            .found
            .iter()
            .map(|&t| self.table.default_open(listed(t)))
            .collect();
        for (k, bounds) in all.iter().enumerate() {
            let ty = context.found[owned + k]
                .expect("a bounded fixed result should bind every own parameter");
            let ty = self.table.default_open(ty);
            if ty.holds_infer() {
                continue;
            }
            for bound in &bounds.list {
                if !bound
                    .all_types()
                    .all(|arg| self.known(context, arg).is_some())
                {
                    continue;
                }
                let applied = self.apply_bound(bound, &with);
                if applied.all_types().any(Type::holds_infer) {
                    continue;
                }
                if !self.conforms_applied(ty, &applied) {
                    return false;
                }
            }
        }
        true
    }

    /// The type of argument `i` as `declarer` writes it, when it names an alias.
    fn declared_text(&self, declarer: Declarer, i: usize) -> Option<Rc<str>> {
        match declarer {
            Declarer::None => None,
            Declarer::Function(f) => self.signatures[f.0].param_shown.get(i)?.clone(),
            Declarer::Fields(owner) => self.owner_info(owner).fields.get(i)?.shown.clone(),
            Declarer::Variant(id, variant) => {
                self.enums[id.0].variants[variant].shown.get(i)?.clone()
            }
        }
    }

    /// `Bindings::unify`, reporting at `at` each parameter it binds to a type that no type
    /// parameter takes. When an open variable in `value` or in an existing binding prevents pure
    /// structural matching, unifies through the inference table.
    pub(super) fn bind_param(
        &mut self,
        call: &mut Inference<'_>,
        pattern: Type,
        value: Type,
        at: Span,
    ) -> bool {
        let mut unified = call.bindings.unify(pattern, value);
        if !unified {
            let touched = params_named(pattern, Reach::OutsideAssoc);
            let touches_infer = touched.iter().any(|&i| {
                call.bindings
                    .found
                    .get(i)
                    .and_then(|ty| *ty)
                    .is_some_and(Type::holds_infer)
            });
            if value.holds_infer() || touches_infer {
                #[cfg(test)]
                BIND_PARAM_SLOTS_VISITED.set(BIND_PARAM_SLOTS_VISITED.get() + 1 + touched.len());
                let mut opened = Vec::new();
                let mut bindings = FxHashMap::default();
                for &i in &touched {
                    if let Some(slot) = call.bindings.found.get(i) {
                        let ty = if let Some(bound) = *slot {
                            self.table.resolve(bound)
                        } else {
                            let var = self.table.fresh(Kind::Any, at);
                            opened.push((i, var));
                            var
                        };
                        bindings.insert(i, ty);
                    }
                }
                let filled = super::infer::subst_sparse(assoc_open(pattern), &bindings);
                if self.unify_use(filled, value, at).is_ok() {
                    for &i in &touched {
                        if let Some(Some(ty)) = call.bindings.found.get_mut(i)
                            && ty.holds_infer()
                        {
                            *ty = self.table.resolve(*ty);
                        }
                    }
                    for (i, var) in opened {
                        call.bindings.found[i] = Some(self.table.resolve(var));
                        call.bindings.fresh.push(i);
                    }
                    unified = true;
                } else {
                    for (_, var) in opened {
                        self.table.poison(var);
                    }
                }
            }
        }
        self.report_fresh(call, at);
        unified
    }

    /// Reports at `at` each parameter the last binding bound to a type that no type parameter
    /// takes.
    pub(super) fn report_fresh(&mut self, call: &mut Inference<'_>, at: Span) {
        for &i in &call.bindings.fresh {
            #[cfg(test)]
            VISITS.set(VISITS.get() + 1);
            call.origin.set_first(i, at, call.arg);
            let ty = call.bindings.found[i].expect("a fresh parameter should be bound");
            debug_assert_ne!(ty, Type::NEVER, "a mut place should not have type never");
        }
        if call.early.is_some() {
            // `check_early` leaves `fresh` as it is.
            let fresh = std::mem::take(&mut call.bindings.fresh);
            self.check_early(call, &fresh, at, false);
            call.bindings.fresh = fresh;
        }
    }

    /// Whether `want`, the context of `call`, is known enough to report a result that cannot meet
    /// it. It holds no open variable, or `call` is a safe call. No context that is not optional
    /// meets the optional value of a safe call, whatever its open parts become. Or `call` is the
    /// late argument of an outer call (`ExprFlags::late_argument`), and each open part is an `Any`:
    /// then the result clashed with a known part, as `main` reports (`Two<_, bool>` and
    /// `Two<_, string>`).
    fn known_context(&self, call: &Inference<'_>, want: Type) -> bool {
        let want = self.table.resolve(want);
        !self.table.pick_type(want).holds_infer()
            || self.body.hints.flags.safe_call == Some(call.at)
                && !matches!(want.kind(), TypeKind::Optional(_) | TypeKind::Infer(_))
                && !self.one_layer(want).is_some_and(|inner| {
                    matches!(inner.kind(), TypeKind::Optional(_)) || self.table.is_open_var(inner)
                })
            || self.body.hints.flags.late_argument == Some(call.at)
                && !matches!(want.kind(), TypeKind::Infer(_))
                && self.table.default_open(want) == want
    }

    /// The failed `call`, whose result could not meet its known context and left its parameter
    /// `param` open. The code that uses the value reports the mismatch with the result type, as
    /// for a callee that is not generic; the call's E0050 waits in `Checker::misfits` until that
    /// report cancels it (see `Misfit`). An open parameter shows as a hole.
    fn misfit(&mut self, call: &Inference<'_>, sig: &GenericSig<'_>, param: usize) -> Poisoned {
        let with: Vec<Type> = (call.bindings.found.iter())
            .map(|&ty| {
                let ty = self.table.resolve(listed(ty));
                if ty.holds_infer() { *HOLE } else { ty }
            })
            .collect();
        let ret = sig.ret.map_or(*HOLE, |ret| ret.subst(&with));
        // The result of a safe call is optional (see `Checker::member`).
        let ty = if self.body.hints.flags.safe_call == Some(call.at) {
            super::as_optional(ret)
        } else {
            ret
        };
        let entry = self.table_state.misfits.len();
        let in_result = sig.ret.is_some_and(|ret| names_outside_assoc(ret, param));
        let d = OpenParam::of(sig, param).kind(in_result).into();
        self.table_state.misfits.push(Some(d));
        let reported = self.proof(call.at); // proof: held misfit
        Poisoned {
            found: Some(super::Misfit { ty, entry }),
            ..Poisoned::untyped(reported)
        }
    }

    /// Reports the call of `sig` that binds nothing to its parameter at `param`.
    fn cannot_infer(&mut self, sig: &GenericSig<'_>, param: usize) -> Reported {
        let in_result = sig.ret.is_some_and(|ret| names_outside_assoc(ret, param));
        let kind = OpenParam::of(sig, param).kind(in_result);
        self.error(kind)
    }

    /// How much `e` needs the context of its call, and whether it can make an optional by itself
    /// (see `Ranked`).
    ///
    /// The value `Waits` when its type cannot come from itself. A bare `[]` or `None` waits, and
    /// so does a payload-free variant of a generic enum. So does a call of a generic function or
    /// method, or a construction of a generic class or variant, its type arguments not written.
    /// Such a call waits when its arguments fit its declaration and all wait.
    ///
    /// Such a call waits also in one more case. Its arguments fit, and the parameter types leave
    /// one of its own type parameters unnamed. The call's type names that parameter, so no
    /// argument can bind it.
    ///
    /// The value is `Literal` when its type comes from the defaults of its integer literals
    /// alone, with values that wait. These are an integer literal, arithmetic over them, or such
    /// a call. Else it is `Concrete`.
    ///
    /// A value that passes its context to its parts has the rank of its parts (see `combine`).
    /// An array literal has the rank of its elements. A call of a generic callee, `dbg` among
    /// them, has the rank of its arguments. An `if`, an `if let` or a `match` has the rank of its
    /// value branches (see `combine_branches`). A block has the rank of its value.
    ///
    /// A name resolves as the checker resolves it: a call's callee by its declaration, whatever
    /// local takes it. A method's receiver, an `if let`'s value and a `match`'s scrutinee are
    /// checked here, ahead of their turn, and kept for it (see `Ahead`). `fit` is cleared when a
    /// call that waits does not fit its declaration: count, labels, and every parameter's and the
    /// return type resolved.
    ///
    /// The answer for a span is kept in `body.memos.ranked`. So a nested generic call, which ranks
    /// its arguments again when it is checked, costs no new walk.
    pub(super) fn rank_value(&mut self, e: &ast::Expr, fit: &mut bool) -> Ranked {
        if let Some(&(ranked, cleared)) = self.body.memos.ranked.get(&e.span) {
            *fit &= !cleared;
            return ranked;
        }
        #[cfg(test)]
        RANK_STEPS.set(RANK_STEPS.get() + 1);
        let mut here = true;
        let ranked = self.rank_walk(e, &mut here);
        *fit &= here;
        self.body.memos.ranked.insert(e.span, (ranked, !here));
        ranked
    }

    /// Whether `e` waits for the context of the siblings it is checked with. A sibling that waits
    /// is checked after the others, and takes their type. A call that does not fit its declaration
    /// does not wait: it is checked first and alone, and reports its own mistakes.
    pub(super) fn sibling_waits(&mut self, e: &ast::Expr) -> bool {
        let mut fit = true;
        let ranked = self.rank_value(e, &mut fit);
        fit && ranked.rank == Rank::Waits
    }

    /// Runs `f`, which ranks values and checks them. Then it drops the work that ranking kept
    /// (see `Ahead`) and `f` did not use. A key is kept again only once its last entry is used.
    /// So an earlier entry of a key truncated here, if any, is used, and dropping the key loses
    /// nothing. A placeholder (`keep` with no work) is the exception, but ranking fills each one
    /// before `f` returns.
    pub(super) fn ranked<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let mark = self.body.memos.ahead.len();
        let result = f(self);
        for (key, ..) in self.body.memos.ahead.drain(mark..) {
            self.body.memos.ahead_at.remove(&key);
        }
        result
    }

    /// `rank_value`, for a span not ranked yet.
    #[expect(
        clippy::too_many_lines,
        reason = "the match names each expression kind, so a new kind must choose its rank"
    )]
    #[deny(clippy::wildcard_enum_match_arm)]
    fn rank_walk(&mut self, e: &ast::Expr, fit: &mut bool) -> Ranked {
        use ast::ExprKind as K;
        match &e.kind {
            _ if self.bare_none_written(e) => Ranked {
                optional: true,
                holds_optional: true,
                ..Ranked::WAITS
            },
            _ if self.int_literal(e) => Ranked::LITERAL,
            K::Float(_) => Ranked::LITERAL,
            K::ArrayLit(elements) => {
                let found = combine(elements.iter().map(|e| self.rank_value(e, fit)));
                Ranked {
                    optional: false,
                    nested: false,
                    ..found
                }
            }
            K::ArrayFill { value, .. } => Ranked {
                optional: false,
                nested: false,
                ..combine([self.rank_value(value, fit)]).or_literal_if_waiting()
            },
            K::Move { operand, .. } => self.rank_value(operand, fit),
            K::Binary { op, lhs, rhs, .. }
                if super::expr::operator(*op).is_some_and(|(_, ty)| ty == Type::I64) =>
            {
                combine(
                    [&**lhs, &**rhs]
                        .into_iter()
                        .map(|e| self.rank_value(e, fit)),
                )
                .or_literal_if_waiting()
            }
            K::Unary {
                op: ast::UnaryOp::Neg,
                operand,
            } => combine([self.rank_value(operand, fit)]).or_literal_if_waiting(),
            K::Field {
                base,
                name,
                safe: false,
            } => {
                // A unit variant through an alias holds what the alias builds: `BE.E`.
                match self
                    .generic_variant(base, name)
                    .filter(|v| v.fields.is_empty())
                {
                    Some(v) => Ranked {
                        holds_optional: v.built.holds_optional(),
                        ..Ranked::WAITS
                    },
                    None => Ranked::CONCRETE,
                }
            }
            // A user item cannot be named `panic` (E0034), and `call` tries the prelude first.
            K::Call { callee, .. } if callee.name.as_str() == "panic" => Ranked::NEVER,
            K::MethodCall { .. } | K::Call { .. } => match self.call_shape(e) {
                Some((shape, args)) => {
                    let ranked = self.rank_call(shape, args, fit);
                    // The result of a safe call is optional, whatever the method returns.
                    let safe = matches!(e.kind, K::MethodCall { safe: true, .. });
                    Ranked {
                        optional: ranked.optional || safe,
                        holds_optional: ranked.holds_optional || safe,
                        nested: ranked.nested,
                        ..ranked
                    }
                }
                None => Ranked::CONCRETE,
            },
            K::If {
                clauses,
                then_block,
                else_block: Some(else_block),
            } => match clauses.as_slice() {
                [ast::CondClause::Let { pattern, value, .. }] => {
                    self.if_let_rank(pattern, value, then_block, else_block, fit)
                }
                _ if clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. })) =>
                {
                    let then_rank = self.with_cond_clause_scopes(clauses, |c| {
                        c.block_rank(then_block, fit, |_| None)
                    });
                    let else_rank = self.block_rank(else_block, fit, |_| None);
                    combine_branches([then_rank, else_rank])
                }
                _ => {
                    let blocks = [then_block, else_block].into_iter();
                    combine_branches(blocks.map(|b| self.block_rank(b, fit, |_| None)))
                }
            },
            K::Match {
                scrutinee, arms, ..
            } => {
                let form = self.scrutinee_let_value(scrutinee);
                combine_branches(arms.iter().map(|arm| {
                    let bind =
                        |c: &mut Self| Some(c.bind_pattern(None, &form, &arm.pattern, Some(arm)));
                    if let K::Block(block) = &arm.body.kind {
                        self.block_rank(block, fit, bind)
                    } else {
                        Some(self.tail_rank(arm_key(arm), None, &arm.body, fit, bind))
                    }
                }))
            }
            K::Block(block) => self
                .block_rank(block, fit, |_| None)
                .unwrap_or(Ranked::NEVER),
            K::Loop { breaks, .. } => Ranked {
                never: !breaks,
                ..Ranked::CONCRETE
            },
            K::Todo { .. } => Ranked::NEVER,
            K::Int { .. }
            | K::Bool(_)
            | K::Char(_)
            | K::Str(_)
            | K::Interpolate(_)
            | K::Name(_)
            | K::Applied { .. }
            | K::SelfValue
            | K::NoneLit
            | K::Field { safe: true, .. }
            | K::Unary { .. }
            | K::Binary { .. }
            | K::Compare { .. }
            | K::Is { .. }
            | K::Coalesce { .. }
            | K::Index { .. }
            | K::Range(_)
            | K::If {
                else_block: None, ..
            }
            | K::Return { .. }
            | K::Fail { .. }
            | K::Try { .. }
            | K::Break { .. }
            | K::Continue { .. }
            | K::Byte(_)
            | K::ByteStr(_) => Ranked::CONCRETE,
            K::Closure(_) | K::DotVariant { .. } => Ranked::WAITS,
        }
    }

    /// The rank of a call of `shape` with `args`, a call that `rank_walk` found. Only the
    /// arguments at the carried places give the call its type, so only they are ranked.
    fn rank_call(&mut self, shape: CallShape, args: &[ast::Arg], fit: &mut bool) -> Ranked {
        let CallShape {
            generic,
            shaped,
            open,
            makes,
            ret_optional,
            places,
            muts,
            ..
        } = shape;
        // The arguments of a call with no carried place do not give it its type. If it is not
        // open, no context fills what it leaves, and `infer_call` reports it.
        if !generic || !open && places.carried == 0 {
            return Ranked::CONCRETE;
        }
        // An argument is walked here and only here: an `open` call walks none, and the others
        // are ranked when `infer_call` checks the call.
        let mut through = false;
        let mut nests = false;
        let mut holds = false;
        let mut found = if open {
            Ranked::WAITS
        } else {
            let carried = |&(i, _): &(usize, _)| has_place(places.carried, i);
            combine(args.iter().enumerate().filter(carried).map(|(i, arg)| {
                let ranked = if has_place(muts, i) && is_place(&arg.value) {
                    Ranked::CONCRETE
                } else {
                    self.rank_value(&arg.value, fit)
                };
                through |= makes.makes_optional(i, ranked);
                nests |= makes.passes_nested(i, ranked);
                holds |= ranked.holds_optional && has_place(places.plain, i);
                ranked
            }))
        };
        found.optional = through || makes.wraps();
        found.nested = nests;
        found.holds_optional = holds || found.optional || ret_optional && found.rank == Rank::Waits;
        *fit &= found.rank != Rank::Waits || shaped;
        found
    }

    /// The shape of `e`, a call of a function or method, a construction or a variant, its type
    /// arguments not written, with its arguments; `None` for anything else.
    fn call_shape<'e>(&mut self, e: &'e ast::Expr) -> Option<(CallShape, &'e [ast::Arg])> {
        use ast::ExprKind as K;
        // A `push` on a place checks its receiver as the place that it writes. A receiver checked
        // ahead is a value, which leaves the call no place to write: it is not ranked. A branch
        // that ends in such a call is ranked, so this must hold.
        // shortcut: a method named `push` that a struct writes with type parameters of its own, on
        // a field, is not ranked as a waiting call; upgrade if such a call needs the context.
        // The receiver of a call that may take `mut self` is such a place too.
        // shortcut: a plain generic method that shares a `mut self` name is not ranked, and a
        // literal argument of such a method takes its default type (E0032); upgrade by testing
        // the receiver's declared type when such a call needs the context.
        if let K::MethodCall {
            receiver,
            method,
            safe,
            ..
        } = &e.kind
            && self.skips_ranking(receiver, method.name, *safe)
        {
            if !matches!(method.name.as_str(), "push" | "pop") {
                self.unranked_mut_self.insert(method.name);
            }
            return None;
        }
        match &e.kind {
            K::MethodCall {
                receiver,
                method,
                types,
                args,
                safe,
                ..
            } if !types.is_empty() => {
                // Type arguments written for a method fix its own parameters, so the call waits
                // only when several methods answer it, and its context picks one.
                if !self.can_pick_by_context(receiver, method, types, args, *safe) {
                    return None;
                }
                #[cfg(test)]
                super::reached("answered_by_several");
                Some((
                    self.generic_method(receiver, method, types, args, *safe),
                    args,
                ))
            }
            K::MethodCall {
                receiver,
                method,
                types,
                args,
                safe,
                ..
            } => {
                let variant = self.generic_variant(receiver, method).filter(|_| !safe);
                let shape = if let Some(v) = variant {
                    // Mixed labels are reported at the declaration.
                    let shaped = !v.fields.is_empty()
                        && (v.labels.iter().all(Option::is_some)
                            || v.labels.iter().all(Option::is_none))
                        && fits(v.fields.iter().copied().zip(v.labels.iter().copied()), args);
                    let open = if shaped {
                        open_params(v.fields.iter().copied(), &v.names, 0)
                    } else {
                        Vec::new()
                    };
                    CallShape {
                        generic: true,
                        shaped,
                        open: !open.is_empty(),
                        ret_optional: v.built.holds_optional(),
                        places: carried_by_construction(
                            v.fields.iter().copied(),
                            v.names.len(),
                            !self.ambiguous_methods.is_empty(),
                        ),
                        ..CallShape::default()
                    }
                } else if !safe
                    && method.name == Symbol::SOME
                    && (option_written(receiver) == Some(false)
                        || matches!(receiver.kind, ast::ExprKind::Name(n) if self.names_option(n)))
                {
                    // `Option.Some` is `Some`, as `generic_callee` takes it.
                    CallShape {
                        generic: true,
                        shaped: matches!(&args[..], [arg] if arg.label.is_none()),
                        open: false,
                        makes: Makes::some(),
                        ret_optional: false,
                        places: Places::first(!self.ambiguous_methods.is_empty()),
                        muts: 0,
                    }
                } else {
                    self.generic_method(receiver, method, types, args, *safe)
                };
                Some((shape, args))
            }
            K::Call {
                callee,
                types,
                args,
                ..
            } if types.is_empty() => {
                let shape = self.generic_callee(callee.name, args);
                Some((shape, args))
            }
            _ => None,
        }
    }

    /// The rank of the `if let pattern = value { then_block } else { else_block }`, as
    /// `combine_branches` decides. Its value is checked once, and kept for it (see
    /// `Ahead::Let`).
    fn if_let_rank(
        &mut self,
        pattern: &ast::Pattern,
        value: &ast::Expr,
        then_block: &ast::Block,
        else_block: &ast::Block,
        fit: &mut bool,
    ) -> Ranked {
        let form = if let Some(&index) = self.body.memos.ahead_at.get(&(value.span, false))
            && let Some(Ahead::Let(_, form)) = &self.body.memos.ahead[index].1
        {
            form.clone()
        } else {
            // An argument is not part of the chain that an index ends.
            let ((checked, form, _), jumped, breaks) = self.with_expr_flags(
                |f| f.indexed = false,
                |c| c.check_ahead(|c| c.let_value(Unwrap::IfLet, pattern, value)),
            );
            self.keep(
                (value.span, false),
                Some(Ahead::Let(checked, form.clone())),
                jumped,
                breaks,
            );
            form
        };
        let then = self.block_rank(then_block, fit, |c| {
            Some(c.bind_pattern(Some(Unwrap::IfLet), &form, pattern, None))
        });
        let other = iter::once_with(|| self.block_rank(else_block, fit, |_| None));
        combine_branches(iter::once(then).chain(other))
    }

    /// The rank of the value that `block` ends in (see `tail_rank`, which `bind` binds for);
    /// `None` when it ends in an exit, which leaves no value. A block with no value is
    /// `Concrete`.
    pub(super) fn block_rank(
        &mut self,
        block: &ast::Block,
        fit: &mut bool,
        bind: impl FnOnce(&mut Self) -> Option<(LetPattern, Option<Checked>)>,
    ) -> Option<Ranked> {
        match block.stmts.last().map(|stmt| &stmt.kind) {
            Some(StmtKind::Expr(tail)) if tail.is_jump() => None,
            Some(StmtKind::Expr(tail)) => {
                Some(self.tail_rank(block.span, Some(block), tail, fit, bind))
            }
            _ => Some(Ranked::CONCRETE),
        }
    }

    /// The rank of `tail`, the value of the branch at `key`, in the branch's scope.
    /// Here, once, `bind` binds its names in that scope, if any, and the statements of `block`
    /// before `tail` are checked. The scope is kept for the branch (see `Ahead`). `block` is
    /// `None` for a `match` arm whose body is `tail`.
    pub(super) fn tail_rank(
        &mut self,
        key: Span,
        block: Option<&ast::Block>,
        tail: &ast::Expr,
        fit: &mut bool,
        bind: impl FnOnce(&mut Self) -> Option<(LetPattern, Option<Checked>)>,
    ) -> Ranked {
        // A join ranks a branch that an argument's ranking ranked before: its work is kept.
        if self.body.memos.ranked.contains_key(&tail.span) {
            return self.rank_value(tail, fit);
        }
        if let Some(rank) = self.with_kept_scope(key, |c| c.rank_value(tail, fit)) {
            return rank;
        }
        self.body.state.scopes.push(FxHashMap::default());
        // Neither a pattern's guard nor a statement is part of the chain that an index ends.
        let mut so_far = BlockSoFar::default();
        let (bound, jumped, breaks) = self.with_expr_flags(
            |f| f.indexed = false,
            |c| {
                c.check_ahead(|c| {
                    let bound = bind(c);
                    if let Some(block) = block {
                        c.block_statements(
                            block,
                            Expectation::None,
                            &mut so_far,
                            block.stmts.len() - 1,
                        );
                    }
                    bound
                })
            },
        );
        // Its place, held before the value's ranking keeps work of its own.
        let index = self.keep((key, true), None, jumped, breaks);
        let rank = self.rank_value(tail, fit);
        let scope = self
            .body
            .state
            .scopes
            .pop()
            .expect("the branch's scope should be open while its value is ranked");
        self.body.memos.ahead[index].1 = Some(match bound {
            Some((bound, guard)) => Ahead::Bound(bound, guard, scope, so_far),
            None => Ahead::Block(scope, so_far),
        });
        rank
    }

    /// Runs `f`, capturing `invalid_jump` and broken `loop` targets during pre-checked `Ahead`
    /// work. `kept` links those targets to any active stash when it consumes the work.
    fn check_ahead<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> (R, bool, Vec<usize>) {
        let mark = self.body.state.break_stashes.ahead_breaks.len();
        self.body.state.break_stashes.ahead_marks.push(mark);
        let (result, jumped) = self.jumps(f);
        self.body.state.break_stashes.ahead_marks.pop();
        let mut breaks = self.body.state.break_stashes.ahead_breaks.split_off(mark);
        if breaks.len() > 1 {
            let mut seen: FxHashSet<usize> = FxHashSet::default();
            breaks.retain(|target| seen.insert(*target));
        }
        (result, jumped, breaks)
    }

    /// Takes the work kept for `span` (see `Ahead`), a block's if `block`, else a receiver's,
    /// with its place in `body.memos.ahead`. If the work made an invalid jump, the flag is set
    /// again. If it broke a `loop`, each target links to the active stash, if any.
    pub(super) fn kept(&mut self, span: Span, block: bool) -> Option<(usize, Ahead)> {
        let index = *self.body.memos.ahead_at.get(&(span, block))?;
        #[cfg(test)]
        INSPECTED.set(INSPECTED.get() + 1);
        let (_, work, jumped, breaks) = &mut self.body.memos.ahead[index];
        let work = work.take()?;
        // The work did its jump when ranking ran it, and the check that uses it must see that.
        // `|=`, not `=`: the flag of the window may be set already.
        self.body.state.invalid_jump |= *jumped;
        let breaks = std::mem::take(breaks);
        if !breaks.is_empty() {
            let active = self.body.state.break_stashes.active.last().copied();
            for target in breaks {
                if let Some(super::LoopContext::Body(frame)) = self.body.state.loops.get_mut(target)
                {
                    if let Some(node) = active {
                        frame.stashed.push(node);
                    }
                    self.body.state.break_stashes.record_ahead_break(target);
                }
            }
        }
        Some((index, work))
    }

    /// Keeps `work` in `body.memos.ahead` for `key`, a span and whether it is a block's, and
    /// returns its place there. `jumped`: whether the work made a jump outside a loop (see
    /// `jumps`). `breaks`: `loop` targets broken during `work`.
    fn keep(
        &mut self,
        key: (Span, bool),
        work: Option<Ahead>,
        jumped: bool,
        breaks: Vec<usize>,
    ) -> usize {
        let index = self.body.memos.ahead.len();
        self.body.memos.ahead.push((key, work, jumped, breaks));
        self.body.memos.ahead_at.insert(key, index);
        index
    }

    /// The variant `base.member` of a generic enum that `base` names without type arguments, as
    /// a call of it binds the enum's type parameters. Through an alias, they are the alias's
    /// parameters, and the payload has the types that its arguments for the enum's make.
    pub(super) fn generic_variant(
        &mut self,
        base: &ast::Expr,
        member: &ast::Ident,
    ) -> Option<VariantShape> {
        let ast::ExprKind::Name(name) = base.kind else {
            return None;
        };
        let Some(Declared::Known(id)) = self.names.enum_id(name) else {
            let Via::To(through) = self.through(name) else {
                return None;
            };
            if !self.alias_visible(name) {
                return None;
            }
            let TypeKind::Enum(id, list) = through.ty.kind() else {
                return None;
            };
            let info = &self.enums[id.0];
            let &variant = info.index.get(&member.name)?;
            let v = &info.variants[variant];
            return (!through.params.is_empty()).then(|| VariantShape {
                built: through.ty,
                names: through.params.clone(),
                fields: (v.fields.iter())
                    .map(|ty| ty.and_then(|ty| self.subst(ty, list.get())))
                    .collect(),
                labels: v.labels.clone(),
            });
        };
        let info = &self.enums[id.0];
        let &variant = info.index.get(&member.name)?;
        (!info.type_params.is_empty()).then(|| VariantShape {
            built: Type::intern(TypeKind::Enum(id, own_args(&info.type_params))),
            names: info.type_params.clone(),
            fields: info.variants[variant].fields.clone(),
            labels: info.variants[variant].labels.clone(),
        })
    }

    /// The shape of `receiver.method(args)`, or of `receiver?.method(args)` with `safe`, a call
    /// of a method with type parameters of its own.
    fn generic_method(
        &mut self,
        receiver: &ast::Expr,
        method: &ast::Ident,
        types: &[ast::TypeExpr],
        args: &[ast::Arg],
        safe: bool,
    ) -> CallShape {
        let mut ty = self.receiver_ahead(receiver);
        if safe {
            // `?.` calls the method on the payload; on a value that is not optional, which is
            // reported, on the value.
            ty = ty.map(|ty| match ty.kind() {
                TypeKind::Optional(payload) => payload,
                _ => ty,
            });
        }
        let Some(ty) = ty else {
            return CallShape::default();
        };
        match ty.kind() {
            TypeKind::Struct(..) | TypeKind::Enum(..) => {}
            TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..) => {
                return self.bound_shape(ty, method, types, args);
            }
            _ => return CallShape::default(),
        }
        // The method the call will find, as `find_method` finds it, without its reports.
        let (func, owner_override) = match self.applicable_method(ty, method.name) {
            Some(Declared::Known(func)) => (func, None),
            Some(Declared::Poisoned(_)) => return CallShape::default(),
            None => {
                self.conforming_methods(ty, method.name);
                match self.candidates[..] {
                    [] => match self.lookup_interface_extension(ty, method.name) {
                        super::extend::ExtensionLookup::One(hit) => (hit.func, Some(hit.stands)),
                        super::extend::ExtensionLookup::None
                        | super::extend::ExtensionLookup::Ambiguous(_) => {
                            return CallShape::default();
                        }
                    },
                    [(func, ..)] => (func, None),
                    // The call's context picks among several (`pick_conforming`): it waits for
                    // it, as a call whose arguments cannot bind its parameters does.
                    _ => return self.ambiguous_conforming_shape(ty, types, args),
                }
            }
        };
        let sig = &self.signatures[func.0];
        // The receiver binds the owner's type parameters: its class's, or its block's.
        let owner = sig.type_params.len() - sig.own;
        let shaped = sig.ret.is_some() && fits(sig.params.iter().map(|&ty| (ty, None)), args);
        let ret = sig.ret.filter(|_| shaped);
        let open = open_params_of_call(sig.params.iter().copied(), ret, &sig.type_params, owner);
        let mut with = owner_override
            .unwrap_or_else(|| self.owner_args(func, ty))
            .get()
            .to_vec();
        with.extend(own_params(
            &sig.type_params,
            owner,
            !self.body.state.prelude,
        ));
        let ret_optional =
            (sig.ret.and_then(|ret| self.subst(ret, &with))).is_some_and(Type::holds_optional);
        CallShape {
            generic: sig.own > 0,
            shaped,
            open: !open.is_empty(),
            makes: Makes::of(sig.ret, sig.params.iter().copied()),
            ret_optional,
            places: carried(
                sig.ret,
                sig.params.iter().copied(),
                sig.type_params.len(),
                owner,
                !self.ambiguous_methods.is_empty(),
            ),
            ..CallShape::default()
        }
    }

    /// Resolves written type arguments without keeping diagnostics, so later checking reports bad
    /// types once.
    fn resolve_written_silently(&mut self, types: &[ast::TypeExpr]) -> Option<Vec<Type>> {
        if types.is_empty() {
            return Some(Vec::new());
        }
        let mark = self.diagnostics.mark();
        let resolved = self.written_types(types).ok();
        self.diagnostics.drop_since(mark);
        resolved
    }

    /// Shape for multiple conforming candidates in `self.candidates` on receiver type `ty`.
    fn ambiguous_conforming_shape(
        &mut self,
        ty: Type,
        types: &[ast::TypeExpr],
        args: &[ast::Arg],
    ) -> CallShape {
        if self.candidates.len() < 2 {
            return CallShape::default();
        }
        let all_ret = self
            .candidates
            .iter()
            .all(|&(func, ..)| self.signatures[func.0].ret.is_some());
        let any_fits = self.candidates.iter().any(|&(func, ..)| {
            let sig = &self.signatures[func.0];
            fits(sig.params.iter().map(|&p| (p, None)), args)
        });
        if !all_ret || !any_fits {
            return CallShape::default();
        }
        let Some(written) = self.resolve_written_silently(types) else {
            return CallShape::default();
        };
        let rets: Vec<Option<Type>> = self
            .candidates
            .iter()
            .map(|&(func, ..)| {
                let ret = self.signatures[func.0].ret?;
                self.candidate_result(func, ty, ret, &written)
            })
            .collect();
        if rets.contains(&None) || rets.iter().all(|ret| *ret == rets[0]) {
            return CallShape::default();
        }
        let ret_optional = rets.iter().any(|r| r.is_some_and(Type::holds_optional));
        CallShape {
            generic: true,
            shaped: true,
            open: true,
            ret_optional,
            ..CallShape::default()
        }
    }

    /// Shape for multiple bound requirements in `found` on receiver type `receiver`.
    fn ambiguous_bound_shape(
        &mut self,
        receiver: Type,
        found: &[Required],
        types: &[ast::TypeExpr],
        args: &[ast::Arg],
    ) -> CallShape {
        if found.len() < 2 {
            return CallShape::default();
        }
        let all_ret = found.iter().all(|one| {
            self.interfaces[one.interface.0].requirements[one.method]
                .ret
                .is_some()
        });
        let any_fits = found.iter().any(|one| {
            let req = &self.interfaces[one.interface.0].requirements[one.method];
            fits(req.params.iter().map(|&p| (p, None)), args)
        });
        if !all_ret || !any_fits {
            return CallShape::default();
        }
        let Some(written) = self.resolve_written_silently(types) else {
            return CallShape::default();
        };
        let rets: Vec<Option<Type>> = found
            .iter()
            .map(|one| {
                let ret = self.interfaces[one.interface.0].requirements[one.method].ret?;
                self.requirement_result(receiver, one, ret, &written)
            })
            .collect();
        if rets.contains(&None) || rets.iter().all(|ret| *ret == rets[0]) {
            return CallShape::default();
        }
        let ret_optional = rets.iter().any(|r| r.is_some_and(Type::holds_optional));
        CallShape {
            generic: true,
            shaped: true,
            open: true,
            ret_optional,
            ..CallShape::default()
        }
    }

    /// Whether `receiver.method<types>(args)` has two or more distinguishable interface answers
    /// that context can pick among.
    fn can_pick_by_context(
        &mut self,
        receiver: &ast::Expr,
        method: &ast::Ident,
        types: &[ast::TypeExpr],
        args: &[ast::Arg],
        safe: bool,
    ) -> bool {
        if !self.ambiguous_methods.contains(&method.name)
            || self.skips_ranking(receiver, method.name, safe)
        {
            return false;
        }
        let Some(mut ty) = self.receiver_ahead(receiver) else {
            return false;
        };
        if safe && let TypeKind::Optional(payload) = ty.kind() {
            ty = payload;
        }
        match nominal(ty) {
            Some((Nominal::Struct(_) | Nominal::Enum(_), _)) => {
                if self.applicable_method(ty, method.name).is_some() {
                    return false;
                }
                self.conforming_methods(ty, method.name);
                self.ambiguous_conforming_shape(ty, types, args).open
            }
            Some((Nominal::Any(_), _)) => {
                let found = self.required(ty, method.name);
                self.ambiguous_bound_shape(ty, &found, types, args).open
            }
            None if matches!(ty.kind(), TypeKind::Param(..) | TypeKind::Assoc(..)) => {
                let found = self.required(ty, method.name);
                self.ambiguous_bound_shape(ty, &found, types, args).open
            }
            None => false,
        }
    }

    /// Whether `e` (or a block wrapping it, using its kept `Ahead` scope) ends in a method call
    /// that context picks among several interface answers.
    fn block_picks_by_context(&mut self, e: &ast::Expr) -> bool {
        if self.ambiguous_methods.is_empty() {
            return false;
        }
        match &e.kind {
            ast::ExprKind::MethodCall {
                receiver,
                method,
                types,
                args,
                safe,
                ..
            } => self.can_pick_by_context(receiver, method, types, args, *safe),
            ast::ExprKind::Block(block) => tail(block).is_some_and(|tail_e| {
                self.with_kept_scope(block.span, |c| c.block_picks_by_context(tail_e))
                    .unwrap_or(false)
            }),
            _ => false,
        }
    }

    /// The shape of a call of `method` on a value whose type `receiver` is a type parameter or an
    /// associated type: the requirements its bounds give. One is a generic call if it has type
    /// parameters of its own. Several wait for the context that picks one, unless all return one
    /// type.
    fn bound_shape(
        &mut self,
        receiver: Type,
        method: &ast::Ident,
        types: &[ast::TypeExpr],
        args: &[ast::Arg],
    ) -> CallShape {
        let found = self.required(receiver, method.name);
        let requirement = |found: &Required| {
            let interface = &self.interfaces[found.interface.0];
            &interface.requirements[found.method]
        };
        let shaped = |found: &Required| {
            let requirement = requirement(found);
            requirement.ret.is_some() && fits(requirement.params.iter().map(|&ty| (ty, None)), args)
        };
        match &found[..] {
            [] => match self.lookup_interface_extension(receiver, method.name) {
                super::extend::ExtensionLookup::One(hit) => {
                    let sig = &self.signatures[hit.func.0];
                    let owner = sig.type_params.len() - sig.own;
                    let shaped =
                        sig.ret.is_some() && fits(sig.params.iter().map(|&ty| (ty, None)), args);
                    let ret = sig.ret.filter(|_| shaped);
                    let open = open_params_of_call(
                        sig.params.iter().copied(),
                        ret,
                        &sig.type_params,
                        owner,
                    );
                    let mut with = hit.stands.get().to_vec();
                    with.extend(own_params(
                        &sig.type_params,
                        owner,
                        !self.body.state.prelude,
                    ));
                    let ret_optional = (sig.ret.and_then(|ret| self.subst(ret, &with)))
                        .is_some_and(Type::holds_optional);
                    CallShape {
                        generic: sig.own > 0,
                        shaped,
                        open: !open.is_empty(),
                        makes: Makes::of(sig.ret, sig.params.iter().copied()),
                        ret_optional,
                        places: carried(
                            sig.ret,
                            sig.params.iter().copied(),
                            sig.type_params.len(),
                            owner,
                            !self.ambiguous_methods.is_empty(),
                        ),
                        ..CallShape::default()
                    }
                }
                super::extend::ExtensionLookup::None
                | super::extend::ExtensionLookup::Ambiguous(_) => CallShape::default(),
            },
            [one] => {
                let interface = &self.interfaces[one.interface.0];
                let requirement = &interface.requirements[one.method];
                let shaped = shaped(one);
                let mut names = interface.type_params.clone();
                names.extend_from_slice(&requirement.own);
                let ret = requirement.ret.filter(|_| shaped);
                let params = requirement.params.iter().copied();
                let owner = interface.type_params.len();
                let open = open_params_of_call(params, ret, &names, owner);
                let mut with = vec![receiver];
                with.extend_from_slice(one.args.get());
                with.extend(own_params(&names, owner, !self.body.state.prelude));
                let ret_optional = (requirement.ret.and_then(|ret| self.subst(ret, &with)))
                    .is_some_and(Type::holds_optional);
                CallShape {
                    generic: !requirement.own.is_empty(),
                    shaped,
                    open: !open.is_empty(),
                    makes: Makes::of(requirement.ret, requirement.params.iter().copied()),
                    ret_optional,
                    places: carried(
                        requirement.ret,
                        requirement.params.iter().copied(),
                        names.len(),
                        owner,
                        !self.ambiguous_methods.is_empty(),
                    ),
                    ..CallShape::default()
                }
            }
            _ => self.ambiguous_bound_shape(receiver, &found, types, args),
        }
    }

    /// The type of `receiver`, a method's, checked ahead of the call and kept for `member`.
    /// `None` for a name no local takes: a path, which `type_path` checks, or an unknown name.
    fn receiver_ahead(&mut self, receiver: &ast::Expr) -> Option<Type> {
        match receiver.kind {
            ast::ExprKind::Name(name) if self.lookup(name).is_none() => return None,
            ast::ExprKind::Applied { .. } => return None,
            _ => {}
        }
        self.value_ahead(receiver, Use::Receiver)
    }

    /// `e` checked as a value: as ranking checked it ahead, a method's receiver or a `match`'s
    /// scrutinee (see `value_ahead`), else now.
    pub(super) fn value_kept(&mut self, e: &ast::Expr, use_: Use) -> Checked {
        match self.kept(e.span, false) {
            Some((_, Ahead::Receiver(mut checked))) => {
                match &mut checked {
                    Ok(expr) => expr.ty = self.resolved(expr.ty),
                    Err(poisoned) => {
                        if let Some(ty) = &mut poisoned.ty {
                            *ty = self.resolved(*ty);
                        }
                    }
                }
                checked
            }
            _ => self.value_as(e, use_),
        }
    }

    /// The type of `e`, checked ahead of its turn and kept for it as `Ahead::Receiver`.
    fn value_ahead(&mut self, e: &ast::Expr, use_: Use) -> Option<Type> {
        let kept = self
            .body
            .memos
            .ahead_at
            .get(&(e.span, false))
            .and_then(|&index| {
                #[cfg(test)]
                INSPECTED.set(INSPECTED.get() + 1);
                self.body.memos.ahead[index].1.as_ref()
            });
        if let Some(Ahead::Receiver(checked)) = kept {
            return type_of(checked);
        }
        // An argument is not part of the chain that an index ends.
        let (checked, jumped, breaks) = self.with_expr_flags(
            |f| f.indexed = false,
            |c| c.check_ahead(|c| c.value_as(e, use_)),
        );
        let ty = type_of(&checked);
        self.keep(
            (e.span, false),
            Some(Ahead::Receiver(checked)),
            jumped,
            breaks,
        );
        ty
    }

    /// The shape of a call of `name` with `args` that calls a generic function, constructs a
    /// generic class, or builds `Some`, `Ok` or `Err`, or calls `dbg`.
    fn generic_callee(&mut self, name: Symbol, args: &[ast::Arg]) -> CallShape {
        // `dbg<T>(x: T) -> T`: its type is its argument's, so it waits when that argument waits;
        // its parameter names `T`, so it is not `open`. One argument is the shape, with or
        // without a label: the label is E0055, and the argument still waits.
        // It comes first, as `call` runs the prelude's call before it looks up a user's item. A
        // user's item named `dbg` is rejected, and `call` then poisons the call.
        let track_groups = !self.ambiguous_methods.is_empty();
        if name.as_str() == "dbg" {
            return CallShape {
                generic: true,
                shaped: args.len() == 1,
                makes: Makes::Through {
                    bare: 1,
                    inside: 0,
                    lifted: 0,
                    wraps: false,
                },
                places: Places::first(track_groups),
                ..CallShape::default()
            };
        }
        let holder = match self.names.struct_id(name) {
            Some(Declared::Known(id)) => Some(FieldOwner::Struct(id)),
            _ => None,
        };
        match (holder, self.names.function(name)) {
            (Some(owner), _) => {
                let info = self.owner_info(owner);
                let shaped = fits(info.fields.iter().map(|f| (f.ty, Some(f.name.name))), args);
                let open = if shaped {
                    open_params(info.fields.iter().map(|f| f.ty), &info.type_params, 0)
                } else {
                    Vec::new()
                };
                CallShape {
                    generic: !info.type_params.is_empty(),
                    shaped,
                    open: !open.is_empty(),
                    places: carried_by_construction(
                        info.fields.iter().map(|f| f.ty),
                        info.type_params.len(),
                        track_groups,
                    ),
                    ..CallShape::default()
                }
            }
            (None, Some(Declared::Known(func))) => {
                let sig = &self.signatures[func.0];
                let shaped =
                    sig.ret.is_some() && fits(sig.params.iter().map(|&ty| (ty, None)), args);
                let ret = sig.ret.filter(|_| shaped);
                let open =
                    open_params_of_call(sig.params.iter().copied(), ret, &sig.type_params, 0);
                CallShape {
                    generic: !sig.type_params.is_empty(),
                    shaped,
                    open: !open.is_empty(),
                    makes: Makes::of(sig.ret, sig.params.iter().copied()),
                    ret_optional: sig.ret.is_some_and(Type::holds_optional),
                    places: carried(
                        sig.ret,
                        sig.params.iter().copied(),
                        sig.type_params.len(),
                        0,
                        track_groups,
                    ),
                    muts: mut_places(&sig.modes),
                }
            }
            // `Some<T>(x: T) -> T?`, and the prelude's `Ok` and `Err`, which no user item can
            // take the name of.
            (None, None) if name == Symbol::SOME => CallShape {
                generic: true,
                shaped: matches!(args, [arg] if arg.label.is_none()),
                makes: Makes::some(),
                places: Places::first(track_groups),
                ..CallShape::default()
            },
            // An alias of a generic class or struct, whose parameters its uses bind.
            (None, None) if let Via::To(through) = self.through(name) => {
                self.alias_callee(&through, args)
            }
            (None, None) => self
                .result_variant(name)
                .map_or_else(CallShape::default, |(id, v)| {
                    let info = &self.enums[id.0];
                    let shaped = matches!(args, [arg] if arg.label.is_none());
                    let fields = || info.variants[v].fields.iter().copied();
                    let open = if shaped {
                        open_params(fields(), &info.type_params, 0)
                    } else {
                        Vec::new()
                    };
                    CallShape {
                        generic: true,
                        shaped,
                        open: !open.is_empty(),
                        places: carried_by_construction(
                            fields(),
                            info.type_params.len(),
                            track_groups,
                        ),
                        ..CallShape::default()
                    }
                }),
            _ => CallShape::default(),
        }
    }

    /// The shape of a call of `through`, the alias of a class or struct that its arguments
    /// construct: its fields, with the types that the alias's arguments make them.
    fn alias_callee(&self, through: &Through, args: &[ast::Arg]) -> CallShape {
        let Some((owner, list)) = FieldOwner::of(through.ty) else {
            return CallShape::default();
        };
        let fields: Vec<(Option<Type>, Option<Symbol>)> = (self.owner_info(owner).fields.iter())
            .map(|f| (f.ty, Some(f.name.name)))
            .map(|(ty, name)| (ty.and_then(|ty| self.subst(ty, list.get())), name))
            .collect();
        let shaped = fits(fields.iter().copied(), args);
        let open = if shaped {
            open_params(fields.iter().map(|f| f.0), &through.params, 0)
        } else {
            Vec::new()
        };
        CallShape {
            generic: !through.params.is_empty(),
            shaped,
            open: !open.is_empty(),
            places: carried_by_construction(
                fields.iter().map(|f| f.0),
                through.params.len(),
                !self.ambiguous_methods.is_empty(),
            ),
            ret_optional: through.ty.holds_optional(),
            ..CallShape::default()
        }
    }

    /// The type parameters `owner`, a method's class's or enum's, then `own`, a declaration's.
    /// Reports each of `own` that takes a built-in type's name, or the name of one before it;
    /// `owner`'s are reported where they are declared. Every name keeps its place, so that a
    /// `Param`'s index is its place.
    pub(super) fn type_params(
        &mut self,
        owner: &[ast::TypeParam],
        own: &[ast::TypeParam],
    ) -> Vec<Symbol> {
        let mut first = FxHashMap::default();
        for param in owner {
            first
                .entry(param.name.name)
                .or_insert((param.name.span, Definition::Type));
        }
        self.own_type_params(&mut first, own);
        owner
            .iter()
            .chain(own)
            .map(|param| param.name.name)
            .collect()
    }

    /// Reports each of `own` that takes a built-in type's name, or a name in `first`, where
    /// `first` holds the type parameters before them; `own` join `first`.
    pub(super) fn own_type_params(
        &mut self,
        first: &mut FxHashMap<Symbol, (Span, Definition)>,
        own: &[ast::TypeParam],
    ) {
        for param in own {
            if !self.built_in(&param.name) {
                self.first_definition(first, Definition::Type, None, &param.name);
            }
        }
    }

    /// The type arguments `written` in `angles` after `name`, whose declaration's type
    /// parameters are `declared`. `Err` with the token of the report when they do not fit
    /// `declared`, or one is `Error` or cannot be a type argument. A list after a name that takes
    /// none is reported, and the name stands without it.
    pub(super) fn type_args(
        &mut self,
        name: &ast::Ident,
        declared: &[Symbol],
        written: &[ast::TypeExpr],
        angles: Span,
    ) -> Result<TypeArgs, Reported> {
        self.type_args_of(name, declared, written, angles, true)
    }

    /// Resolves the type arguments `written` after a poisoned name, so that their own errors stay.
    /// The name gives no count and no bound to check them against: a repair may change both.
    pub(super) fn resolve_args(&mut self, written: &[ast::TypeExpr]) {
        for arg in written {
            let _ = self.type_argument(arg);
        }
    }

    /// `type_args`, where `instantiates` says whether a list that fits records a type argument
    /// (see `tir::Program::instantiates`). An interface's list records none: `mono` copies no
    /// interface, so a program with generic interfaces and no generic item takes its fast path.
    /// A type argument that is itself an applied type records its own.
    pub(super) fn type_args_of(
        &mut self,
        name: &ast::Ident,
        declared: &[Symbol],
        written: &[ast::TypeExpr],
        angles: Span,
        instantiates: bool,
    ) -> Result<TypeArgs, Reported> {
        let form = match (declared.len(), written.len()) {
            (0, 0) => return Ok(TypeArgs::NONE),
            (0, _) => {
                self.not_generic(name.name, angles);
                return Ok(TypeArgs::NONE);
            }
            (_, 0) => ArgumentsForm::Missing {
                params: declared.iter().map(Symbol::to_string).collect(),
            },
            (want, found) if want != found => ArgumentsForm::Count { want, found },
            _ => {
                // Each argument is checked, so this collects into a `Vec` before it gives up.
                let args: Vec<_> = written.iter().map(|arg| self.type_argument(arg)).collect();
                self.instantiates |= instantiates && !name.span.in_prelude();
                return args
                    .into_iter()
                    .collect::<Result<Vec<_>, Reported>>()
                    .map(|args| TypeArgs::intern(&args));
            }
        };
        let at = match form {
            ArgumentsForm::Missing { .. } => name.span,
            _ => angles,
        };
        Err(self.error(DiagnosticKind::TypeArguments {
            name: name.name.to_string(),
            at,
            form,
        }))
    }

    /// Reports the type arguments in `angles` after `name`, which takes none: the fix removes
    /// them.
    pub(super) fn not_generic(&mut self, name: Symbol, angles: Span) {
        let safe = !self.comment_in(&[angles.range()]);
        self.error(DiagnosticKind::TypeArguments {
            name: name.to_string(),
            at: angles,
            form: ArgumentsForm::NotGeneric { safe },
        });
    }

    /// The type of the type argument `arg`: `Err`, reported, for `never`, which no type
    /// parameter takes, and for a type that is `Error`.
    fn type_argument(&mut self, arg: &ast::TypeExpr) -> Result<Type, Reported> {
        if let ast::TypeKind::Name(name) = arg.kind
            && name.as_str() == "never"
            && self.body.types.type_param(name).is_none()
            && self.names.struct_id(name).is_none()
            && self.names.enum_id(name).is_none()
            && self.names.alias(name).is_none()
        {
            return Err(self.error(DiagnosticKind::TypeArgument {
                ty: arg.to_string(),
                at: arg.span,
            }));
        }
        self.resolve(arg)
    }

    /// Reports `main`, which has type parameters. The fix removes them, unless a comment is
    /// among them or a name in the rest of `main`, outside its strings and comments, is one.
    pub(super) fn main_type_params(&mut self, main: &ast::Function) {
        let angles = main.angles;
        let rest = self.source.slice(angles.end()..main.span.end());
        // What does not lex alone is held to name one.
        let named = lex(rest).map_or(true, |lexed| {
            lexed.tokens.iter().any(|token| {
                matches!(token.kind, TokenKind::Ident(name)
                    if main.type_params.iter().any(|p| p.name.name == name))
            })
        });
        let remove = (!named && !self.comment_in(&[angles.range()])).then_some(angles);
        self.error(DiagnosticKind::MainSignature {
            at: angles,
            form: MainForm::TypeParams { remove },
        });
    }

    /// Reports `op` on the operand at `at`, of type `ty`, which names a type parameter that lacks
    /// the operator.
    pub(super) fn param_lacks(&mut self, at: Span, ty: Type, op: impl fmt::Display) -> Reported {
        let d = self.lacks(at, ty, op);
        self.diagnostics.error(d)
    }

    /// The report that `param_lacks` makes.
    pub(super) fn lacks(&self, at: Span, ty: Type, op: impl fmt::Display) -> Diagnostic {
        DiagnosticKind::ParamLacks {
            ty: self.type_name(ty),
            op: op.to_string(),
            at,
            add: None,
        }
        .into()
    }

    /// Reports `name<...>`, a value with type arguments in `angles`: the `<` and `>` were
    /// comparisons. `name` is the value as written, a name or a field, and `call_types` holds the
    /// type arguments when a `(` follows the list. A single value-like `|` result reports ADR
    /// 0059's `E0195`; otherwise `E0137` puts the first value-like argument in parentheses.
    pub(super) fn misread(
        &mut self,
        name: Span,
        angles: Span,
        call_types: Option<&[ast::TypeExpr]>,
    ) -> Poisoned {
        if let Some([only]) = call_types
            && let ast::TypeKind::Result { ok, errs } = &only.kind
            && self.could_be_value(only)
            && let Some(&(_, bar_span)) = errs.first()
        {
            let detail = if let [(rhs, _)] = errs.as_slice() {
                let lhs_text = self.source.slice(ok.span.range());
                let rhs_text = self.source.slice(rhs.span.range());
                (!lhs_text.contains('\n') && !rhs_text.contains('\n'))
                    .then(|| (lhs_text.to_owned(), rhs_text.to_owned()))
            } else {
                None
            };
            let reported = self.error(DiagnosticKind::NeedsParentheses {
                at: bar_span,
                form: NeedsParenthesesForm::BetweenComparisons {
                    op: "|",
                    left_cmp: Span::new(angles.start(), angles.start() + 1),
                    right_cmp: Span::new(angles.end() - 1, angles.end()),
                    detail,
                },
            });
            self.body.memos.misread.insert(name.start(), reported);
            return Poisoned::untyped(reported);
        }
        let first = call_types
            .and_then(<[_]>::first)
            .filter(|first| self.could_be_value(first));
        let compare = first.map(|first| self.source.slice(name.start()..first.span.end()).into());
        self.misread_as(name, compare)
    }

    /// Whether the type argument `arg` could be a value: a local, a name that names no type, a
    /// member access on one, or a `|` result whose operands could all be values.
    pub(super) fn could_be_value(&self, arg: &ast::TypeExpr) -> bool {
        match &arg.kind {
            ast::TypeKind::Name(n) => {
                arg.optional == 0
                    && self
                        .body
                        .state
                        .scopes
                        .iter()
                        .any(|scope| scope.contains_key(n))
                    || self.names_no_type(arg)
            }
            ast::TypeKind::Member { base, .. } => arg.optional == 0 && self.could_be_value(base),
            ast::TypeKind::Result { ok, errs } => {
                arg.optional == 0
                    && self.could_be_value(ok)
                    && errs.iter().all(|(err, _)| self.could_be_value(err))
            }
            _ => false,
        }
    }

    /// Whether the type argument `arg` is a name, with no `?`, that is no built-in type, class,
    /// enum or type parameter.
    pub(super) fn names_no_type(&self, arg: &ast::TypeExpr) -> bool {
        let ast::TypeKind::Name(n) = arg.kind else {
            return false;
        };
        arg.optional == 0
            && built_in_type(n.as_str()).is_none()
            && self.names.struct_id(n).is_none()
            && self.names.enum_id(n).is_none()
            && self.names.alias(n).is_none()
            && self.body.types.type_param(n).is_none()
    }

    /// `misread` with the comparison `compare` its help writes, if any.
    pub(super) fn misread_as(&mut self, name: Span, compare: Option<String>) -> Poisoned {
        let reported = self.error(DiagnosticKind::TypeArguments {
            name: self.source.slice(name.start()..name.end()).to_string(),
            at: name,
            form: ArgumentsForm::Value { compare },
        });
        self.body.memos.misread.insert(name.start(), reported);
        Poisoned::untyped(reported)
    }

    /// Marks `span`, an `a<b, c>(d)` whose type arguments `types` took a comma, as misread when
    /// it does not check and the first and last of `types` name no type: the comma may be its
    /// argument list's, whose count is then not reported (see `misread_in`).
    pub(super) fn misread_unless_checked(
        &mut self,
        span: Span,
        types: &[ast::TypeExpr],
        checked: &Checked,
    ) {
        // Only a list whose first and last argument name no type could join `a <` and `> (d)`.
        if let [first, .., last] = types
            && let Err(failed) = checked
            && self.names_no_type(first)
            && self.names_no_type(last)
        {
            self.body
                .memos
                .misread
                .insert(span.start(), failed.reported());
        }
    }

    /// The type arguments `types`, in `angles`, written after `name` in an expression, which
    /// are reported unless a generic declaration takes them. `Some` when `name` is a value,
    /// whose `<` and `>` were comparisons: the expression is poisoned. `call` when a `(`
    /// follows the list, rather than a `.`.
    pub(super) fn named_args(
        &mut self,
        name: &ast::Ident,
        types: &[ast::TypeExpr],
        angles: Span,
        call: bool,
    ) -> Option<Poisoned> {
        if types.is_empty() {
            return None;
        }
        let n = name.name;
        if let Some(binding) = self.lookup(n) {
            let hides = binding.hides_name;
            let ty = binding.ty;
            if !hides
                && ty.is_some_and(|t| matches!(self.resolved(t).kind(), TypeKind::Function(..)))
            {
                self.not_generic(n, angles);
                return None;
            }
        }
        let params = match (
            self.names.function(n),
            self.names.enum_id(n),
            self.names.struct_id(n),
        ) {
            (Some(Declared::Known(id)), ..) => Some(self.signatures[id.0].type_params.len()),
            (_, Some(Declared::Known(id)), _) => Some(self.enums[id.0].type_params.len()),
            (.., Some(Declared::Known(id))) => Some(self.structs[id.0].type_params.len()),
            _ => None,
        };
        match params {
            Some(0) => self.not_generic(n, angles),
            None if (PRELUDE.contains(&n.as_str()) || built_in_type(n.as_str()).is_some())
                && !self.poisoned_use(n) =>
            {
                self.not_generic(n, angles);
            }
            // A local that hides a poisoned name is no value.
            None if self.lookup(n).is_some_and(|b| b.hides_name) => {}
            None if self.lookup(n).is_some()
                || matches!(self.names.constant(n), Some(Declared::Known(_))) =>
            {
                return Some(self.misread(name.span, angles, call.then_some(types)));
            }
            // A generic's call or use checks them; a broken or unknown name's use reports it.
            _ => {}
        }
        None
    }

    /// Whether `receiver` before `.method` is a path, not a value: an enum, `Option`, or `math`
    /// or a built-in type that no local takes.
    pub(super) fn path_method(&mut self, receiver: &ast::Expr, method: &ast::Ident) -> bool {
        #[cfg(test)]
        super::reached("path_method");
        let name = match &receiver.kind {
            ast::ExprKind::Name(name) => *name,
            ast::ExprKind::Applied { name, .. } => name.name,
            _ => return false,
        };
        let angles = matches!(receiver.kind, ast::ExprKind::Applied { .. });
        match self.meaning(name, names::Site::new(names::Position::PathCall, angles)) {
            // A poisoned name that no local hides is no path: its own error is reported.
            Resolved::Poisoned(..) => return false,
            // No item can take the name of the optional type, whose members are its variants.
            Resolved::OptionType => return true,
            Resolved::Item(ItemId::Enum(id)) => return self.enum_path_method(id, method),
            // An alias is the type that it names, unless a local takes the name.
            Resolved::Item(ItemId::Alias(_)) => {
                if let Via::To(through) = self.through(name) {
                    match through.ty.kind() {
                        TypeKind::Enum(id, _) => return self.enum_path_method(id, method),
                        TypeKind::Optional(_) => return true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        (self.built_in_of(name).is_some() || matches!(name.as_str(), "math" | "Math"))
            && self.lookup(name).is_none()
    }

    /// Whether `.method` after the enum `id`'s name is a path: a variant, or a method whose type
    /// arguments wait for the member's report, which says it is a method.
    fn enum_path_method(&self, id: tir::EnumId, method: &ast::Ident) -> bool {
        let info = &self.enums[id.0];
        match info.methods.get(&method.name) {
            Some(&Declared::Known(func)) => {
                self.signatures[func.0].type_params.len() == info.type_params.len()
            }
            _ => true,
        }
    }

    /// Reports the type arguments in `angles` of `receiver.method<first, ...>`, `receiver`
    /// checked from `receiver_expr`: a method that takes none, or a field, a value whose `<` and
    /// `>` were comparisons, which is `Some` and poisons the expression. A member the receiver
    /// does not have is reported as that alone, and a built-in receiver's list is left to the
    /// caller.
    pub(super) fn method_args(
        &mut self,
        receiver: &Checked,
        receiver_expr: &ast::Expr,
        method: &ast::Ident,
        types: &[ast::TypeExpr],
        angles: Span,
    ) -> Option<Poisoned> {
        // The members of an optional are those of its payload.
        let ty = innermost(type_of(receiver)?);
        let field = match FieldOwner::of(ty) {
            Some((owner, _)) => self.owner_info(owner).field(method.name).is_some(),
            None => match ty.kind() {
                TypeKind::Enum(..) => false,
                // A built-in's list is reported once its method is found.
                _ => return None,
            },
        };
        match self.own_method(ty, method.name) {
            // A method with parameters of its own takes the list at its call.
            Some(Declared::Known(func)) if self.signatures[func.0].own > 0 => {}
            Some(Declared::Known(_)) => self.not_generic(method.name, angles),
            None if field => {
                return Some(self.misread(receiver_expr.span.to(method.span), angles, Some(types)));
            }
            _ => {}
        }
        None
    }

    /// Reports the type arguments in `angles` after `variant`, a variant of the generic enum
    /// `base` names. The enum takes them, so the help writes them on the enum. There is no help
    /// when one of `types` names no type: the list may be a comparison.
    pub(super) fn variant_args(
        &mut self,
        base: &ast::Expr,
        variant: &ast::Ident,
        types: &[ast::TypeExpr],
        angles: Span,
    ) -> Reported {
        let text = self.source;
        // An alias that takes no parameter has no type arguments to move onto it.
        let takes_none =
            matches!(base.kind, ast::ExprKind::Name(name) if self.alias_takes_none(name));
        let instead = (!takes_none && types.iter().all(|ty| !self.names_no_type(ty))).then(|| {
            format!(
                "{}{}.{}",
                text.text(base.span),
                text.type_text(angles),
                variant.name
            )
        });
        self.error(DiagnosticKind::TypeArguments {
            name: text.type_text(base.span.to(variant.span)).into_owned(),
            at: angles,
            form: ArgumentsForm::Variant { instead },
        })
    }
}

/// Up to two distinct types stored inline without heap allocation.
enum SmallTypes {
    Empty,
    One(Type),
    Two([Type; 2]),
}

impl SmallTypes {
    fn as_slice(&self) -> &[Type] {
        match self {
            Self::Empty => &[],
            Self::One(ty) => std::slice::from_ref(ty),
            Self::Two(pair) => pair.as_slice(),
        }
    }

    /// Inserts `ty` when absent and fewer than two distinct types are stored.
    /// Returns `false` when `ty` would be a third distinct type.
    fn insert(&mut self, ty: Type) -> bool {
        match *self {
            Self::Empty => {
                *self = Self::One(ty);
                true
            }
            Self::One(first) => {
                if first != ty {
                    *self = Self::Two([first, ty]);
                }
                true
            }
            Self::Two([a, b]) => a == ty || b == ty,
        }
    }
}

/// The part of `ty` at the first place of each type parameter in `place`, as `part_at` finds it
/// for one parameter. A place that is optional where `ty` is not adds nothing: there
/// the call's value wraps, and `required_join` decides.
fn parts_at(place: Type, ty: Type, parts: &mut FxHashMap<Symbol, Type>) {
    let mut seen = FxHashSet::default();
    walk_parts(place, ty, parts, &mut seen);
}

/// `parts_at` below the top. `seen` holds each pair walked, so shared parts are walked once.
fn walk_parts(
    place: Type,
    ty: Type,
    parts: &mut FxHashMap<Symbol, Type>,
    seen: &mut FxHashSet<(Type, Type)>,
) {
    #[cfg(test)]
    super::parts::PART_STEPS.set(super::parts::PART_STEPS.get() + 1);
    if !place.has_param() || !seen.insert((place, ty)) {
        return;
    }
    crate::conformance::ensure_stack(|| {
        let lists = match (place.kind(), ty.kind()) {
            (TypeKind::Param(name, _), _) => {
                parts.entry(name).or_insert(ty);
                return;
            }
            (TypeKind::Array(ours), TypeKind::Array(theirs))
            | (TypeKind::Optional(ours), TypeKind::Optional(theirs)) => {
                return walk_parts(ours, theirs, parts, seen);
            }
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
                let Some(pair) = same_nominal(place, ty) else {
                    return;
                };
                pair
            }
            (TypeKind::Function(op, or, om), TypeKind::Function(tp, tr, tm)) if om == tm => {
                walk_parts(or, tr, parts, seen);
                (op, tp)
            }
            _ => return,
        };
        for (&ours, &theirs) in lists.0.get().iter().zip(lists.1.get()) {
            walk_parts(ours, theirs, parts, seen);
        }
    });
}

/// The outer array shape of `want` when it clashes with `got` and holds an open part. "an array"
/// reads more clearly than `[_]` when `got` is no array and has no open part. Another clash, or an
/// array `got`, gives `None`, and the report writes the type.
fn clashing_shape(want: Type, got: Type) -> Option<Expected> {
    let array =
        matches!(want.kind(), TypeKind::Array(_)) && !matches!(got.kind(), TypeKind::Array(_));
    // An argument with an open part of its own shows its type, as on `main`.
    (array && want.holds_infer() && !got.holds_infer()).then_some(Expected::Array)
}

/// Returns `Some(ty)` when a binding slot holds an active (non-rejected) type.
fn active_binding(slot: Option<Type>) -> Option<Type> {
    slot.filter(|&ty| ty != *REJECTED)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::tir::InterfaceId;

    /// The type of `S.Item`, where `S` is the parameter at place 0.
    fn item() -> Type {
        let s = Type::intern(TypeKind::Param(Symbol::intern("S"), 0));
        Type::intern(TypeKind::Assoc(s, InterfaceId(0), TypeArgs::NONE, 0))
    }

    /// An associated type of a parameter binds nothing: what it stands for is known once the
    /// parameter is bound, and an argument is then checked against it. A binding of the
    /// parameter by the type of an argument would take the item for the type of the source.
    #[test]
    fn an_associated_type_pattern_should_bind_nothing() {
        let mut bindings = Bindings::new(1, &[]);
        assert!(bindings.unify(item(), Type::I64));
        assert!(bindings.unify(Type::optional(item()), Type::optional(Type::I64)));
        let s = Type::intern(TypeKind::Param(Symbol::intern("S"), 0));
        assert_eq!(bindings.known(s), None);
        // It does not hide a parameter that is bound beside it.
        let two = Type::array(s);
        assert!(bindings.unify(two, Type::array(Type::STRING)));
        assert_eq!(bindings.known(s), Some(Type::STRING));
        // The type waits for its base, and then names it.
        assert_eq!(
            bindings.known(item()),
            Some(Type::intern(TypeKind::Assoc(
                Type::STRING,
                InterfaceId(0),
                TypeArgs::NONE,
                0
            )))
        );
    }

    /// An associated type of a parameter that is not bound is the hole as a whole. It is not known
    /// while its base or an argument of its interface is unbound. `printed` shows the hole.
    #[test]
    fn an_associated_type_should_wait_for_its_base_and_its_arguments() {
        let param = |name, place| Type::intern(TypeKind::Param(Symbol::intern(name), place));
        let (s, t) = (param("S", 0), param("T", 1));
        let item = Type::intern(TypeKind::Assoc(s, InterfaceId(0), TypeArgs::NONE, 0));
        let with_arg = Type::intern(TypeKind::Assoc(
            s,
            InterfaceId(0),
            TypeArgs::intern(&[t]),
            0,
        ));
        let mut bindings = Bindings::new(2, &[]);
        assert_eq!(bindings.known(item), None);
        assert_eq!(bindings.printed(item), *HOLE);
        assert!(bindings.unify(s, Type::STRING));
        // The base is bound, and the argument is not: the type waits, and a hole stands for it.
        assert_eq!(bindings.known(with_arg), None);
        assert!(bindings.unify(t, Type::I64));
        let string_item = Type::intern(TypeKind::Assoc(
            Type::STRING,
            InterfaceId(0),
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        assert_eq!(bindings.known(with_arg), Some(string_item));
    }

    #[test]
    fn rollback_should_undo_the_open_calls_that_its_snapshot_added_or_dropped() {
        // GIVEN an open call at `kept`, and a snapshot that drops it and adds one at `added`
        let entry = || OpenEntry {
            ret: Type::I64,
            marked: Type::I64,
            types: Vec::new(),
            params: Vec::new(),
            bounds: Vec::new(),
            checks: Rc::from([]),
            members: Vec::new(),
            conflict: None,
        };
        let call = |at| {
            let kind = tir::ExprKind::Struct {
                id: tir::StructId(0),
                args: Vec::new(),
            };
            tir::Expr::new(kind, Type::I64, at)
        };
        let (kept, added) = (Span::new(0, 1), Span::new(2, 3));
        let mut table = super::super::infer::Table::default();
        table.add_open(kept, entry());
        let snapshot = table.snapshot();
        table.forget_open(kept);
        table.add_open(added, entry());
        // WHEN the snapshot rolls back
        table.rollback(snapshot);
        // THEN the call at `kept` is open again, and the call at `added` is not
        assert!(table.open_call(&call(kept)).is_some());
        assert!(table.open_call(&call(added)).is_none());
    }

    #[test]
    fn settled_open_call_should_return_none_until_rollback() {
        // GIVEN an open call at `kept`
        let entry = OpenEntry {
            ret: Type::I64,
            marked: Type::I64,
            types: Vec::new(),
            params: Vec::new(),
            bounds: Vec::new(),
            checks: Rc::from([]),
            members: Vec::new(),
            conflict: None,
        };
        let kept = Span::new(0, 1);
        let call = tir::Expr::new(
            tir::ExprKind::Struct {
                id: tir::StructId(0),
                args: Vec::new(),
            },
            Type::I64,
            kept,
        );
        let mut table = super::super::infer::Table::default();
        table.add_open(kept, entry);
        let snapshot = table.snapshot();
        // WHEN the open call settles inside a snapshot
        table.settle(kept);
        // THEN `open_call` returns `None` until the snapshot rolls back
        assert!(table.open_call(&call).is_none());
        table.rollback(snapshot);
        assert!(table.open_call(&call).is_some());
    }

    #[test]
    fn open_at_should_count_argument_wraps() {
        // GIVEN an open `Box(v: 1)` call targeting `Box<i64?>`
        crate::check::tests::joins::with_params(
            "struct Box<T> {\n    v: T\n}\n",
            "_a: Box<i64?>",
            |c, types| {
                let box_opt_i64 = types[0];
                let TypeKind::Struct(id, _) = box_opt_i64.kind() else {
                    panic!("`_a` should be `Box<i64?>`");
                };
                let span = Span::new(10, 18);
                let t = c.table.fresh(Kind::Any, span);
                let name_t = Symbol::intern("T");
                let param_t = Type::intern(TypeKind::Param(name_t, 0));
                let mark_t = Type::intern(TypeKind::Param(name_t, MARK_INDEX));
                let ret = Type::intern(TypeKind::Struct(id, TypeArgs::intern(&[param_t])));
                let marked = Type::intern(TypeKind::Struct(id, TypeArgs::intern(&[mark_t])));
                let expr_ty = Type::intern(TypeKind::Struct(id, TypeArgs::intern(&[t])));
                let arg_span = Span::new(16, 17);
                let int_var = c.table.fresh(Kind::Int, arg_span);
                let mut expr = tir::Expr::new(
                    tir::ExprKind::Struct {
                        id,
                        args: vec![tir::Expr::new(tir::ExprKind::Int(1), int_var, arg_span)],
                    },
                    expr_ty,
                    span,
                );
                c.table.add_open(
                    span,
                    OpenEntry {
                        ret,
                        marked,
                        types: vec![t],
                        params: vec![(name_t, 0)],
                        bounds: Vec::new(),
                        checks: Rc::from([]),
                        members: vec![(arg_span, param_t, false)],
                        conflict: None,
                    },
                );
                let call = c
                    .table
                    .open_call(&expr)
                    .expect("the open `Box` call should be registered");

                // WHEN `open_at` checks the call at `Box<i64?>`
                let wraps = c.open_at(call, &mut expr, box_opt_i64);

                // THEN it counts the `i64 -> i64?` wrap
                assert_eq!(wraps, Some(1));
            },
        );
    }

    #[test]
    fn origins_should_save_and_restore_raw_entry() {
        // GIVEN an `Origins` table with a recorded origin entry
        let mut origins = Origins::new(2);
        let original = Span::new(1, 2);
        origins.set_first(0, original, Some(3));
        let saved = origins.raw(0);
        assert_eq!(saved, Some((original, Some(3))));

        // WHEN the slot is overwritten and then restored from the saved entry
        origins.set(0, Some(Span::new(4, 5)));
        assert_eq!(origins.raw(0), Some((Span::new(4, 5), None)));
        origins.restore(0, saved);

        // THEN `raw`, `get`, and `arg` match the saved origin
        assert_eq!(origins.raw(0), saved);
        assert_eq!(origins.get(0), Some(original));
        assert_eq!(origins.arg(0), Some(3));
    }

    #[test]
    fn bindings_bind_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `Bindings::bind`, 318 alternating layers abort on this stack
        // and 317 pass: 3,200 levels give about ten times the abort depth.
        let levels = 3_200;
        let mut pattern = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let mut value = Type::I64;
        for i in 0..levels {
            match i % 3 {
                0 => {
                    pattern = Type::optional(pattern);
                    value = Type::optional(value);
                }
                1 => {
                    pattern = Type::array(pattern);
                    value = Type::array(value);
                }
                _ => {
                    pattern = Type::intern(TypeKind::Struct(
                        tir::StructId(0),
                        TypeArgs::intern(&[pattern]),
                    ));
                    value = Type::intern(TypeKind::Struct(
                        tir::StructId(0),
                        TypeArgs::intern(&[value]),
                    ));
                }
            }
        }
        let (unified, bound) = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let mut bindings = Bindings::new(1, &[]);
                let unified = bindings.unify(pattern, value);
                (unified, bindings.found[0])
            })
            .expect("the test thread should spawn")
            .join()
            .expect("the test thread should not panic");
        assert!(unified);
        assert_eq!(bound, Some(Type::I64));
    }

    #[test]
    fn bindings_undo_fresh_should_restore_found_kept_and_fresh() {
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("A"), 0));
        let p1 = Type::intern(TypeKind::Param(Symbol::intern("B"), 1));
        let pair_pat = Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[p0, p1]),
        ));
        let pair_val = Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[Type::I64, Type::STRING]),
        ));

        let mut bindings = Bindings::new(2, &[]);
        assert_eq!(bindings.kept, 0);
        assert!(bindings.unify(pair_pat, pair_val));
        assert_eq!(bindings.kept, 2);
        assert_eq!(bindings.fresh, [0, 1]);

        let before = VISITS.get();
        bindings.undo_fresh();
        assert_eq!(bindings.found, [None, None]);
        assert_eq!(bindings.kept, 0);
        assert_eq!(bindings.fresh, Vec::<usize>::new());
        assert_eq!(VISITS.get() - before, 2);

        assert!(bindings.unify(p0, Type::I64));
        assert_eq!(bindings.kept, 1);
        assert!(bindings.unify(pair_pat, pair_val));
        assert_eq!(bindings.kept, 2);
        assert_eq!(bindings.fresh, [1]);

        let before = VISITS.get();
        bindings.undo_fresh();
        assert_eq!(bindings.found, [Some(Type::I64), None]);
        assert_eq!(bindings.kept, 1);
        assert_eq!(bindings.fresh, Vec::<usize>::new());
        assert_eq!(VISITS.get() - before, 1);
    }

    /// GIVEN two distinct classes, structs, enums, or interfaces with matching type-argument arity
    /// WHEN `Bindings::unify` matches a pattern of the first against a value of the second
    /// THEN it returns `false` and leaves the parameter unbound
    #[test]
    fn bindings_unify_should_reject_distinct_nominal_ids() {
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let p_args = TypeArgs::intern(&[p0]);
        let v_args = TypeArgs::intern(&[Type::I64]);
        let pairs = [
            (
                "Struct",
                Type::intern(TypeKind::Struct(tir::StructId(0), p_args)),
                Type::intern(TypeKind::Struct(tir::StructId(1), v_args)),
            ),
            (
                "Enum",
                Type::intern(TypeKind::Enum(tir::EnumId(0), p_args)),
                Type::intern(TypeKind::Enum(tir::EnumId(1), v_args)),
            ),
            (
                "Any",
                Type::intern(TypeKind::Any(InterfaceId(0), p_args)),
                Type::intern(TypeKind::Any(InterfaceId(1), v_args)),
            ),
        ];
        for (kind, pattern, value) in pairs {
            let mut bindings = Bindings::new(1, &[]);
            assert!(!bindings.unify(pattern, value), "{kind}");
            assert_eq!(bindings.found, [None], "{kind}");
        }
    }

    #[test]
    fn function_types_should_work_in_generic_helpers() {
        use crate::ast::ParamMode;
        use crate::types::HOLE_INDEX;
        // GIVEN function types holding type parameters, holes, and associated types
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let p1 = Type::intern(TypeKind::Param(Symbol::intern("U"), 1));
        let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
        let assoc = Type::intern(TypeKind::Assoc(p0, InterfaceId(0), TypeArgs::NONE, 0));
        let fn_pat = Type::function(&[p0], p1, &[ParamMode::Plain]);
        let fn_val = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Plain]);
        let fn_hole = Type::function(&[hole], Type::BOOL, &[ParamMode::Plain]);
        let fn_assoc = Type::function(&[p0], assoc, &[ParamMode::Plain]);
        let fn_opt = Type::function(&[Type::optional(p0)], p1, &[ParamMode::Plain]);
        // WHEN queried by generic helper walkers
        let mut named = [false; 2];
        mark_params(fn_pat, &mut named, &mut WalkMemo::default());
        assert_eq!(named, [true, true]);
        assert!(names_outside_in(fn_pat, 0, &mut WalkMemo::default()));
        assert!(names_outside_in(fn_pat, 1, &mut WalkMemo::default()));
        assert!(!names_outside_in(fn_assoc, 1, &mut WalkMemo::default()));
        let mut inside = [false; 2];
        let mut outside = [false; 2];
        mark_by_assoc(
            fn_assoc,
            false,
            &mut inside,
            &mut outside,
            &mut WalkMemo::default(),
        );
        assert!(inside[0] && outside[0]);
        assert!(holds_param(fn_pat, p0, &mut WalkMemo::default()));
        assert!(holds_param(fn_pat, p1, &mut WalkMemo::default()));
        assert!(!holds_param(fn_val, p0, &mut WalkMemo::default()));
        assert!(names_marked_in(
            fn_opt,
            &|i| i == 0,
            true,
            &mut WalkMemo::default()
        ));
        assert!(!names_marked_in(
            fn_opt,
            &|i| i == 0,
            false,
            &mut WalkMemo::default()
        ));
        let mut param_args = [0u64, 0u64];
        let mut found = false;
        mark_carried_params(
            fn_pat,
            &[true, true],
            1,
            &mut param_args,
            &mut WalkMemo::default(),
            &mut found,
        );
        assert!(found);
        assert_eq!(fill_holes(fn_hole, fn_val), fn_val);
        let mut bindings = Bindings::new(2, &[]);
        assert!(bindings.unify(fn_pat, fn_val));
        assert_eq!(bindings.found, [Some(Type::I64), Some(Type::BOOL)]);
        assert_eq!(bindings.unknown_in(fn_pat, &mut WalkMemo::default()), None);
        assert_eq!(
            bindings.resolve(fn_pat, Unbound::Fail, &mut WalkMemo::default()),
            Some(fn_val)
        );
        let mut parts = FxHashMap::default();
        walk_parts(fn_pat, fn_val, &mut parts, &mut FxHashSet::default());
        assert!(!parts.is_empty());
    }

    #[test]
    fn generic_helpers_should_cover_dag_memo_fill_holes_and_function_bindings() {
        use crate::ast::ParamMode;
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let p1 = Type::intern(TypeKind::Param(Symbol::intern("U"), 1));
        let p2 = Type::intern(TypeKind::Param(Symbol::intern("V"), 2));
        let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
        let fn_hole = Type::function(&[hole], Type::BOOL, &[ParamMode::Plain]);

        // DAG types exceeding `MEMO_AFTER` hit memo cache in `holds_param`, `names_marked_in`,
        // and `mark_carried_params`.
        let mut dag = p1;
        for _ in 0..8 {
            dag = Type::intern(TypeKind::Struct(
                tir::StructId(0),
                TypeArgs::intern(&[dag, dag]),
            ));
        }
        assert!(!holds_param(dag, p0, &mut WalkMemo::default()));
        assert!(!names_marked_in(
            dag,
            &|i| i == 0,
            true,
            &mut WalkMemo::default()
        ));
        let mut dag_args = [0u64, 0u64, 0u64];
        let mut dag_found = false;
        mark_carried_params(
            dag,
            &[true, false, false],
            1,
            &mut dag_args,
            &mut WalkMemo::default(),
            &mut dag_found,
        );
        assert!(!dag_found);

        // `holds_param` on Function with `ret == param` vs `ret != param`.
        let fn_ret_p0 = Type::function(&[p2], p0, &[ParamMode::Plain]);
        let fn_no_p0 = Type::function(&[p2], p1, &[ParamMode::Plain]);
        assert!(holds_param(fn_ret_p0, p0, &mut WalkMemo::default()));
        assert!(!holds_param(fn_no_p0, p0, &mut WalkMemo::default()));

        // `fill_holes` with hole/infer `want` and matching/mismatching `Enum` heads.
        let infer_var = Type::intern(TypeKind::Infer(crate::types::InferId(0)));
        assert_eq!(fill_holes(hole, hole), hole);
        assert_eq!(fill_holes(hole, infer_var), hole);
        assert_eq!(fill_holes(fn_hole, hole), fn_hole);
        assert_eq!(fill_holes(fn_hole, infer_var), fn_hole);
        let e0_hole = Type::intern(TypeKind::Enum(tir::EnumId(0), TypeArgs::intern(&[hole])));
        let e0_val = Type::intern(TypeKind::Enum(
            tir::EnumId(0),
            TypeArgs::intern(&[Type::I64]),
        ));
        let e1_val = Type::intern(TypeKind::Enum(
            tir::EnumId(1),
            TypeArgs::intern(&[Type::I64]),
        ));
        assert_eq!(fill_holes(e0_hole, e0_val), e0_val);
        assert_eq!(fill_holes(e0_hole, e1_val), e0_hole);

        // `Bindings::unify` on Function where param fails vs return fails.
        let fn_same = Type::function(&[p0], p0, &[ParamMode::Plain]);
        let fn_bad_ret = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Plain]);
        let mut b_ret_fail = Bindings::new(2, &[]);
        assert!(!b_ret_fail.unify(fn_same, fn_bad_ret));
        let fn_param_mismatch = Type::function(&[Type::I64], p0, &[ParamMode::Plain]);
        let fn_bad_param = Type::function(&[Type::BOOL], Type::I64, &[ParamMode::Plain]);
        let mut b_param_fail = Bindings::new(2, &[]);
        assert!(!b_param_fail.unify(fn_param_mismatch, fn_bad_param));
    }
}
