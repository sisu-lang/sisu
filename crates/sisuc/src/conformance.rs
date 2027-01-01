//! Where conformances meet types: which conformance covers a type, and whether two conformances
//! cover a type together. A conformance's target is a struct or an enum, with the type parameters
//! of its `extend` block in it; they are the `Param`s numbered from 0.

use std::cmp::Ordering;
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::graph::components;
use crate::symbol::Symbol;
use crate::tir::{
    ChoicePlace, Conformance, Conformances, Enum, EnumId, Interface, InterfaceId, LangInterfaces,
    Struct, StructId, Type, TypeArgs, TypeKind, head_of,
};
use crate::types;

#[cfg(test)]
thread_local! {
    /// How many conformances `find` and `clash` have read on this thread.
    static CANDIDATES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types `Unifier::resolve` has read on this thread.
    static RESOLVE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types `Unifier::unify` has read on this thread.
    static UNIFY_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many parameters `Unifier::walk` has stepped over on this thread.
    static WALK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many types `normalize` has walked on this thread.
    pub(crate) static NORMALIZED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many class or enum keys `holds` has decided (each a miss of its memo) on this thread.
    pub(crate) static HOLDS_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many keys `calls_written` has listed the parts of on this thread.
    pub(crate) static CALLS_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `Unifier::resolve_all` has run on this thread.
    pub(crate) static RESOLVE_ALL_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many pattern nodes `matches` has inspected on this thread.
    pub(crate) static MATCH_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) use crate::types::ensure_stack;

/// Returned when a budgeted traversal or match runs out of budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BudgetExhausted;

/// Spends `cost` from `budget`, setting it to zero and returning `Err(BudgetExhausted)` when
/// less than `cost` remains.
pub(crate) fn spend_budget(
    budget: &mut Option<&mut usize>,
    cost: usize,
) -> Result<(), BudgetExhausted> {
    if let Some(rem) = budget.as_deref_mut() {
        if *rem < cost {
            *rem = 0;
            return Err(BudgetExhausted);
        }
        *rem -= cost;
    }
    Ok(())
}

/// The conformance of `interface` to `ty` with the interface arguments `args`, as its index
/// among those of `interface` and the types that its block's parameters stand for. The bounds of
/// the block are not checked. A target without parameters is found by its exact type and the
/// interface arguments. The scan among the targets with parameters reads only those of `ty`'s
/// class or enum.
///
/// The second recorded exception to "A pass is linear in the program" (user, 2026-10-25): `N`
/// blocks `extend<T> Pair<TagK, T>: Run` make each lookup at `Pair` inspect up to `N`
/// candidates, so `N` lookups cost `N²`. Rust's impl selection scans the impls of one
/// simplified self type the same way. An index on the whole target would remove it, and waits
/// until a program needs it.
pub(crate) fn find(
    conformances: &Conformances,
    interface: InterfaceId,
    ty: Type,
    args: TypeArgs,
) -> Option<(usize, TypeArgs)> {
    find_with(conformances, interface, ty, args, |_| true)
}

/// `find`, among the conformances that `accept` takes.
pub(crate) fn find_with(
    conformances: &Conformances,
    interface: InterfaceId,
    ty: Type,
    args: TypeArgs,
    accept: impl Fn(&Conformance) -> bool,
) -> Option<(usize, TypeArgs)> {
    find_with_budget(conformances, interface, ty, args, accept, &mut None)
        .expect("unbounded conformance lookup should not hit a budget")
}

/// `find_with`, charging candidate scans, bindings, and substitutions to `budget`.
pub(crate) fn find_with_budget(
    conformances: &Conformances,
    interface: InterfaceId,
    ty: Type,
    args: TypeArgs,
    accept: impl Fn(&Conformance) -> bool,
    budget: &mut Option<&mut usize>,
) -> Result<Option<(usize, TypeArgs)>, BudgetExhausted> {
    let exact = conformances.exact(interface, ty, args);
    spend_budget(budget, exact.len())?;
    if let Some(&k) = exact.iter().find(|&&k| {
        #[cfg(test)]
        CANDIDATES_READ.set(CANDIDATES_READ.get() + 1);
        let c = conformances.get(interface, k);
        debug_assert_eq!(c.args, args, "exact conformance bucket should match args");
        accept(c)
    }) {
        return Ok(Some((k, TypeArgs::NONE)));
    }
    let Some(head) = head_of(ty) else {
        return Ok(None);
    };
    for &k in conformances.generic(interface, head) {
        spend_budget(budget, 1)?;
        #[cfg(test)]
        CANDIDATES_READ.set(CANDIDATES_READ.get() + 1);
        let c = conformances.get(interface, k);
        let Some(bound) = bind_budgeted(c.target, c.type_params, ty, budget)? else {
            continue;
        };
        let Some(sub_args) = c.args.subst_budgeted(bound.get(), budget) else {
            return Err(BudgetExhausted);
        };
        if sub_args == args && accept(c) {
            return Ok(Some((k, bound)));
        }
    }
    Ok(None)
}

/// The most interfaces that the closure of one bound or one `any` type holds. An interface that
/// inherits another twice, with different arguments, doubles the number at each level of
/// inheritance, so a walk stops here (E0157).
pub(crate) const BOUND_CLOSURE_LIMIT: usize = 256;

/// The interface `root` with the arguments `args`, and every interface it inherits, each
/// interface with its arguments once, depth first in the order of the lists. `inherits` gives the
/// interfaces that one inherits, with arguments over its own parameters, `Self` first, and
/// `receiver` stands for `Self`. `tick` is called for each entry that the walk adds, so that a
/// test counts them. The walk stops at `limit` entries, which a bound's closure may reach when
/// an interface inherits another with two arguments (E0157).
pub(crate) fn interface_closure<I: IntoIterator<Item = (InterfaceId, TypeArgs)>>(
    inherits: impl Fn(InterfaceId) -> I,
    root: (InterfaceId, TypeArgs),
    receiver: Type,
    limit: usize,
    mut tick: impl FnMut(),
) -> Vec<(InterfaceId, TypeArgs)> {
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut with = Vec::new();
    while let Some(entry) = stack.pop() {
        if !seen.insert(entry) {
            continue;
        }
        tick();
        out.push(entry);
        if out.len() >= limit {
            break;
        }
        with.clear();
        with.push(receiver);
        with.extend_from_slice(entry.1.get());
        let first = stack.len();
        stack.extend(
            inherits(entry.0)
                .into_iter()
                .map(|(interface, args)| (interface, args.subst(&with))),
        );
        // The first interface of the list is the next one to pop.
        stack[first..].reverse();
    }
    out
}

/// The interfaces that the `any` type `any_ty` conforms to: its own interface and every interface
/// that one inherits, each with its arguments once (see `interface_closure`). The checker and
/// `mono` both answer "does `any I` conform to `J`" with this list.
pub(crate) fn any_closure<I: IntoIterator<Item = (InterfaceId, TypeArgs)>>(
    inherits: impl Fn(InterfaceId) -> I,
    any_ty: Type,
    tick: impl FnMut(),
) -> Vec<(InterfaceId, TypeArgs)> {
    let (interface, args) = types::expect_any(any_ty);
    interface_closure(
        inherits,
        (interface, args),
        any_ty,
        BOUND_CLOSURE_LIMIT,
        tick,
    )
}

/// What the generated rule of an interface asks of a type, for the caller to settle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Generated {
    /// The type has the interface, with no part query.
    Holds,
    /// The generated rule gives the type no such interface.
    Fails,
    /// An array or an optional has `Eq` when this part, its element or its contents, has.
    Element(Type),
    /// An enum has `Eq` when each payload type of each variant, with the arguments in place of
    /// the enum's parameters, has.
    Payloads(EnumId, TypeArgs),
    /// A struct has `Eq` when each field type, with the arguments in place of the struct's
    /// parameters, has.
    Fields(StructId, TypeArgs),
}

/// The generated rule (spec, "Generated conformances"): what the compiler writes for `ty` and the
/// language interface `interface`, when no written conformance covers `ty`. `Display` holds for
/// every type but `never`, a type parameter and a class included, and asks nothing. `Eq` holds
/// for scalars, `unit` and `string`, and for an array or an optional of a type that has `Eq`. It
/// holds for an enum whose payload types have it, and for a struct whose field types have it. It
/// never holds for a class. `Ord` holds for numbers, `char`, `string` and `unit`, never for
/// `bool`, and nothing else has it. All `unit` values are equal. `AnyObject` holds for a class and
/// for nothing else. An interface of the program has no generated rule. The caller asks the
/// parts, so that the checker and `mono` each keep their own answers.
pub(crate) fn generated(lang: LangInterfaces, ty: Type, interface: InterfaceId) -> Generated {
    let holds = |yes: bool| {
        if yes {
            Generated::Holds
        } else {
            Generated::Fails
        }
    };
    let kind = ty.kind();
    if interface == lang.display {
        return holds(kind != TypeKind::Never);
    }
    if interface == lang.no_copy {
        return Generated::Holds;
    }
    let number = matches!(
        kind,
        TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Char | TypeKind::String
    );
    if interface == lang.ord {
        return holds(number || kind == TypeKind::Unit);
    }
    if interface != lang.eq {
        return Generated::Fails;
    }
    match kind {
        _ if number || matches!(kind, TypeKind::Bool | TypeKind::Unit) => Generated::Holds,
        TypeKind::Array(part) | TypeKind::Optional(part) => Generated::Element(part),
        TypeKind::Enum(id, args) => Generated::Payloads(id, args),
        TypeKind::Struct(id, args) => Generated::Fields(id, args),
        _ => Generated::Fails,
    }
}

/// A class or an enum type asked for an interface with arguments: what a query remembers.
pub(crate) type Key = (Type, InterfaceId, TypeArgs);

/// What `Open::enter` found for a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entered {
    /// The key is on the stack, with this number: its query is open.
    Open(usize),
    /// The key has a pending answer, which holds if the keys below it hold, with this number.
    Pending(usize),
    /// The key is new, and is now on the stack.
    New,
}

/// An entry of the stack of an `Open`.
#[derive(Clone, Copy, Debug)]
struct Frame {
    key: Key,
    number: usize,
    /// The lowest number among the keys on the stack that the key's query rests on.
    low: usize,
}

/// The state of one root query for a generated conformance. The query for an enum can reach
/// itself (`enum Expr { Num(i64)\n Add(Expr, Expr) }`). So the query is decided as if it holds,
/// and then each part is checked. This is a coinductive check, as Rust's is. The state follows
/// Tarjan's algorithm for strongly connected components. It holds these parts:
///
/// - the stack of the keys in progress, each with its entry number and its `low`;
/// - the pending answers, each with its key and its entry number;
/// - the counter that gives the numbers.
///
/// The counter starts again only when the stack is empty. So one number never names two keys in
/// one root query.
///
/// Every query nested in a query is a conjunction, so the rule is exact. A written conformance
/// decides, and a bound on `Display` always holds. So the key of a `Display` is never on the
/// stack. Its choice of a written conformance or the generated one is a disjunction.
///
/// A key that leaves with `false` holds under assumptions that are all `true`. So its answer is
/// never wrong, and every caller then fails too. A key that leaves with `true` and a `low` equal
/// to its own number is a head. It and every pending answer entered after it are final. A `true`
/// with a lower `low` rests on a key that is still open. So it waits as a pending answer, which
/// a later part query finds by its key. No key is expanded twice in one root query. When the root
/// query returns, the pending answers that are left rest on a key that failed, through
/// conjunctions. So each of them is `false`.
///
/// This is the fourth recorded exception to "A pass is linear in the program" (user,
/// 2026-10-27; ruling F9). A query costs one step for each class or enum type that it forms (see
/// `Checker::conforms`). The types that a query forms from a concrete type are the
/// types that `mono` instantiates when the program uses them.
#[derive(Debug, Default)]
pub(crate) struct Open {
    stack: Vec<Frame>,
    /// The number of each key on the stack.
    on_stack: FxHashMap<Key, usize>,
    /// The pending answers in the order they left, so those entered after a head are a suffix.
    pending: Vec<(Key, usize)>,
    /// The number of each key that has a pending answer.
    pending_at: FxHashMap<Key, usize>,
    /// The number the last key got.
    counter: usize,
}

impl Open {
    /// Starts the query for `key`, if it is new: the key goes on the stack with the next number.
    pub(crate) fn enter(&mut self, key: Key) -> Entered {
        if let Some(&number) = self.on_stack.get(&key) {
            return Entered::Open(number);
        }
        if let Some(&number) = self.pending_at.get(&key) {
            return Entered::Pending(number);
        }
        if self.stack.is_empty() {
            self.counter = 0;
        }
        self.counter += 1;
        self.stack.push(Frame {
            key,
            number: self.counter,
            low: self.counter,
        });
        self.on_stack.insert(key, self.counter);
        Entered::New
    }

    /// Records that the key on top of the stack, the caller, rests on the key with the number
    /// `number`, which `enter` found open or pending: the part query answers `true` with no
    /// expansion.
    pub(crate) fn hit(&mut self, number: usize) {
        let caller = (self.stack.last_mut()).expect("a hit should have a caller on the stack");
        caller.low = caller.low.min(number);
    }

    /// Ends the query for `key`, the key on top of the stack, with `answer`. Gives the answers
    /// that are final, for the memo. A `false` is final at once. A `true` is final when it is a
    /// head, with the pending answers entered after it; otherwise it waits.
    pub(crate) fn leave(&mut self, key: Key, answer: bool) -> Vec<(Key, bool)> {
        let frame = (self.stack.pop()).expect("a query that ends should be on the stack");
        debug_assert_eq!(frame.key, key, "the query that ends should be the top one");
        self.on_stack.remove(&key);
        if !answer {
            return vec![(key, false)];
        }
        if frame.low == frame.number {
            let mut done = vec![(key, true)];
            while let Some(&(pending, number)) = self.pending.last() {
                if number <= frame.number {
                    break;
                }
                self.pending.pop();
                self.pending_at.remove(&pending);
                done.push((pending, true));
            }
            return done;
        }
        self.pending.push((key, frame.number));
        self.pending_at.insert(key, frame.number);
        // The root has the lowest number, so it is a head: a key that waits has a caller.
        let caller = (self.stack.last_mut()).expect("a key that waits should have a caller");
        caller.low = caller.low.min(frame.low);
        Vec::new()
    }

    /// How many keys are open, one inside the other.
    pub(crate) fn depth(&self) -> usize {
        self.stack.len()
    }

    /// The key of the root query, if one is open.
    pub(crate) fn root(&self) -> Option<Key> {
        self.stack.first().map(|frame| frame.key)
    }

    /// Whether no query is open: the root query has returned.
    pub(crate) fn is_idle(&self) -> bool {
        self.stack.is_empty()
    }

    /// Ends the root query: gives the pending answers that are left as `false` for the memo. A
    /// root that holds is a head, since no key has a lower number, so answers are left only when
    /// the root fails.
    pub(crate) fn settle(&mut self) -> Vec<(Key, bool)> {
        self.pending_at.clear();
        (self.pending.drain(..))
            .map(|(key, _)| (key, false))
            .collect()
    }
}

/// The payload types of each enum, declared: what [`parts`] and [`holds`] read of an enum. The
/// output of `mono` has `Enum`s; `mono` also keeps the payload types of the input.
pub(crate) trait Payloads {
    /// Calls `each` with the type of each field of each variant of the enum `id`.
    fn each(&self, id: EnumId, each: &mut dyn FnMut(Type));
}

impl<T: Payloads + ?Sized> Payloads for &T {
    fn each(&self, id: EnumId, each: &mut dyn FnMut(Type)) {
        (**self).each(id, each);
    }
}

impl Payloads for Vec<Enum> {
    fn each(&self, id: EnumId, each: &mut dyn FnMut(Type)) {
        self.as_slice().each(id, each);
    }
}

impl Payloads for Vec<Vec<Type>> {
    fn each(&self, id: EnumId, each: &mut dyn FnMut(Type)) {
        Payloads::each(self.as_slice(), id, each);
    }
}

impl Payloads for [Enum] {
    fn each(&self, id: EnumId, each: &mut dyn FnMut(Type)) {
        for payload in self[id.0].variants.iter().flat_map(|v| &v.fields) {
            each(payload.ty);
        }
    }
}

impl Payloads for [Vec<Type>] {
    fn each(&self, id: EnumId, each: &mut dyn FnMut(Type)) {
        for &ty in &self[id.0] {
            each(ty);
        }
    }
}

/// The parts of `ty`, whatever the interface. They are an array's element, an optional's contents,
/// each payload type of an enum and each field type of a struct. An enum's payload types have the
/// type's arguments in place of its parameters. Nothing for a scalar, `string`, a class (it
/// compares by identity, or through a written `Eq`), a type parameter or an `any` value. A part
/// whose associated type has no choice is poison, and is left out. A generated `Display`, which
/// asks no part, still lists them.
enum TypeShape {
    Wrap(Type),
    Struct(StructId, TypeArgs),
    Enum(EnumId, TypeArgs),
    Leaf,
}

/// Classifies `ty` by its top-level structural parts with an exhaustive `TypeKind` match.
fn type_shape(ty: Type) -> TypeShape {
    match ty.kind() {
        TypeKind::Array(part) | TypeKind::Optional(part) => TypeShape::Wrap(part),
        TypeKind::Struct(id, args) => TypeShape::Struct(id, args),
        TypeKind::Enum(id, args) => TypeShape::Enum(id, args),
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Infer(_)
        | TypeKind::Param(..)
        | TypeKind::Assoc(..)
        | TypeKind::Any(..)
        | TypeKind::Function(..) => TypeShape::Leaf,
    }
}

pub(crate) fn parts(
    conformances: &Conformances,
    (enums, structs): (&dyn Payloads, &dyn StructFields),
    ty: Type,
    each: &mut dyn FnMut(Type),
) {
    match type_shape(ty) {
        TypeShape::Wrap(part) => each(part),
        TypeShape::Enum(id, args) => enums.each(id, &mut |payload| {
            if let Some(part) = normalize(conformances, payload.subst(args.get())) {
                each(part);
            }
        }),
        TypeShape::Struct(id, args) => structs.each(id, &mut |field| {
            if let Some(part) = normalize(conformances, field.subst(args.get())) {
                each(part);
            }
        }),
        TypeShape::Leaf => {}
    }
}

/// Whether `print` of a value of type `ty` writes it through a helper that may reach a written
/// `to_string`: an array, an optional, a struct, an enum or an `any` value, whose table holds the
/// helper of the type inside. A scalar and a `string` print as they always did and reach none.
pub(crate) fn prints_by_helper(ty: Type) -> bool {
    matches!(
        ty.kind(),
        TypeKind::Array(_)
            | TypeKind::Optional(_)
            | TypeKind::Enum(..)
            | TypeKind::Struct(..)
            | TypeKind::Any(..)
    )
}

/// Whether the text of a value of type `ty` can hold a group, which `{x:#}` may break.
/// An array, an enum and an optional of an optional (the `Some(` of the `Some` rule) can.
/// So can an optional of an array or of an enum.
/// A type parameter or an associated type can, because its argument may be one of these, and so
/// can an `any` value, whose type inside may be one.
/// A scalar, a `string` and a class write one piece.
/// An optional of one of those is transparent.
pub(crate) fn makes_group(mut ty: Type) -> bool {
    while let TypeKind::Optional(inner) = ty.kind() {
        if matches!(inner.kind(), TypeKind::Optional(_)) {
            return true;
        }
        ty = inner;
    }
    matches!(
        ty.kind(),
        TypeKind::Array(_)
            | TypeKind::Enum(..)
            | TypeKind::Struct(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Any(..)
    )
}

/// How an interface holds for a concrete type, in the ids of the program that `mono` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holds {
    /// A written conformance, the one at this place among the interface's, with the types that
    /// stand for its block's parameters.
    Written(usize, TypeArgs),
    /// The compiler writes it.
    Generated,
    /// The type has no such conformance.
    No,
}

impl Holds {
    /// Whether the interface holds, written or generated.
    pub(crate) fn is_yes(self) -> bool {
        self != Holds::No
    }
}

/// What [`holds`] reads: the conformances of the program, the payload types of its enums and the
/// field types of its structs.
pub(crate) struct Source<'a> {
    pub(crate) conformances: &'a Conformances,
    pub(crate) enums: &'a dyn Payloads,
    pub(crate) structs: &'a dyn StructFields,
    pub(crate) move_only_enums: &'a [bool],
    pub(crate) move_only_structs: &'a [bool],
    pub(crate) lang: LangInterfaces,
    /// The interfaces of the program, for those that an `any` type inherits.
    pub(crate) interfaces: &'a [Interface],
}

/// The state of `holds` for a program: the answer for each class or enum key, and the `Open`
/// state of the root query that is running. `mono` keeps one, so each key is decided once.
#[derive(Debug, Default)]
pub(crate) struct Decide {
    memo: FxHashMap<Key, Holds>,
    open: Open,
    /// The answer of each key that held and left, until it is final.
    held: FxHashMap<Key, Holds>,
    /// The interfaces that each `any` type conforms to, read once (see `any_closure`).
    any_closures: FxHashMap<Type, Rc<[(InterfaceId, TypeArgs)]>>,
    /// Cached transitive move-only status for concrete types.
    move_only: FxHashMap<Type, bool>,
}

/// Whether `ty` is transitively move-only under `src`, memoized in `cx`.
fn is_move_only(cx: &mut Decide, src: &Source<'_>, ty: Type) -> bool {
    if let Some(&yes) = cx.move_only.get(&ty) {
        return yes;
    }
    let yes = ensure_stack(|| match type_shape(ty) {
        TypeShape::Wrap(inner) => is_move_only(cx, src, inner),
        TypeShape::Struct(id, args) => {
            src.move_only_structs.get(id.0).copied().unwrap_or(false)
                || args.get().iter().any(|&arg| is_move_only(cx, src, arg))
        }
        TypeShape::Enum(id, args) => {
            src.move_only_enums.get(id.0).copied().unwrap_or(false)
                || args.get().iter().any(|&arg| is_move_only(cx, src, arg))
        }
        TypeShape::Leaf => false,
    });
    cx.move_only.insert(ty, yes);
    yes
}

/// How `interface` holds for the concrete type `ty` with the arguments `args`: the rule of the
/// checker (`Checker::conforms`) over the input's ids. A written `Eq` or `Ord` that covers `ty`
/// decides, with its bounds, and when they fail the type has none. A key of a class or an enum is
/// decided once (`cx.memo`), and a key whose query is open or pending holds (`Open`).
///
/// `Display` is different (see [`display_holds`]): a bound on it always holds, and the choice of
/// a written `to_string` is a root query of its own. Ask it only when no query is open.
pub(crate) fn holds(
    cx: &mut Decide,
    src: &Source<'_>,
    ty: Type,
    interface: InterfaceId,
    args: TypeArgs,
) -> Holds {
    if interface == src.lang.display {
        return display_holds(cx, src, ty, args);
    }
    debug_assert!(
        interface != src.lang.no_copy,
        "`NoCopy` should not be queried through `conformance::holds`"
    );
    ensure_stack(|| match ty.kind() {
        TypeKind::Enum(..) | TypeKind::Struct(..) => holder_holds(cx, src, ty, interface, args),
        TypeKind::Array(_) if interface == src.lang.iterable => {
            holder_holds(cx, src, ty, interface, args)
        }
        // An `any` value has the interface that it is made from, and those that it inherits.
        TypeKind::Any(..) => {
            let closure = cx.any_closures.entry(ty).or_insert_with(|| {
                let inherits =
                    |inherited: InterfaceId| src.interfaces[inherited.0].inherits.iter().copied();
                any_closure(inherits, ty, || {}).into()
            });
            if closure.contains(&(interface, args)) {
                Holds::Generated
            } else {
                Holds::No
            }
        }
        _ => match generated(src.lang, ty, interface) {
            Generated::Holds => Holds::Generated,
            Generated::Element(part) => {
                if is_move_only(cx, src, ty) {
                    Holds::No
                } else if holds(cx, src, part, interface, args).is_yes() {
                    Holds::Generated
                } else {
                    Holds::No
                }
            }
            Generated::Fails | Generated::Payloads(..) | Generated::Fields(..) => Holds::No,
        },
    })
}

/// How `Display` holds for `ty`: a written conformance whose bounds hold, or else the generated
/// one, which every type but `unit` and `never` has. This is a choice between two ways, so a
/// failed bound is no failure of the query: the key is not on the stack of `cx.open`, and the
/// bounds of the record are root queries that end before the choice does. A key on that stack
/// would turn a pending answer of a query below it to `true` when its own fallback holds.
fn display_holds(cx: &mut Decide, src: &Source<'_>, ty: Type, args: TypeArgs) -> Holds {
    let display = src.lang.display;
    let generated =
        if generated(src.lang, ty, display) == Generated::Holds && !is_move_only(cx, src, ty) {
            Holds::Generated
        } else {
            Holds::No
        };
    if !matches!(ty.kind(), TypeKind::Struct(..) | TypeKind::Enum(..)) {
        return generated;
    }
    let key = (ty, display, args);
    if let Some(&answer) = cx.memo.get(&key) {
        return answer;
    }
    debug_assert!(
        cx.open.is_idle(),
        "the choice of a Display should be made when no query is open"
    );
    #[cfg(test)]
    HOLDS_STEPS.set(HOLDS_STEPS.get() + 1);
    let written = find(src.conformances, display, ty, args)
        .filter(|&(k, stands)| record_holds(cx, src, display, k, stands));
    let answer = written.map_or(generated, |(k, stands)| Holds::Written(k, stands));
    cx.memo.insert(key, answer);
    answer
}

fn holder_holds(
    cx: &mut Decide,
    src: &Source<'_>,
    ty: Type,
    interface: InterfaceId,
    args: TypeArgs,
) -> Holds {
    let key = (ty, interface, args);
    if let Some(&answer) = cx.memo.get(&key) {
        return answer;
    }
    match cx.open.enter(key) {
        Entered::Open(number) | Entered::Pending(number) => {
            cx.open.hit(number);
            return Holds::Generated;
        }
        Entered::New => {}
    }
    #[cfg(test)]
    HOLDS_STEPS.set(HOLDS_STEPS.get() + 1);
    let answer = expanded(cx, src, ty, interface, args);
    if answer.is_yes() {
        cx.held.insert(key, answer);
    }
    let mut done = cx.open.leave(key, answer.is_yes());
    if cx.open.is_idle() {
        done.extend(cx.open.settle());
    }
    for (key, yes) in done {
        let value = cx.held.remove(&key).filter(|_| yes).unwrap_or(Holds::No);
        cx.memo.insert(key, value);
    }
    answer
}

/// The answer for a key that `holder_holds` has opened.
fn expanded(
    cx: &mut Decide,
    src: &Source<'_>,
    ty: Type,
    interface: InterfaceId,
    args: TypeArgs,
) -> Holds {
    if let Some((k, stands)) = find(src.conformances, interface, ty, args) {
        return if record_holds(cx, src, interface, k, stands) {
            Holds::Written(k, stands)
        } else {
            Holds::No
        };
    }
    if interface == src.lang.eq && is_move_only(cx, src, ty) {
        return Holds::No;
    }
    if interface == src.lang.iterable
        && !is_move_only(cx, src, ty)
        && holds(cx, src, ty, src.lang.iterator, TypeArgs::NONE).is_yes()
    {
        return Holds::Generated;
    }
    match generated(src.lang, ty, interface) {
        Generated::Holds => {
            unreachable!("`display` and `no_copy` should return before `expanded`")
        }
        Generated::Fails | Generated::Element(_) => Holds::No,
        Generated::Fields(id, own) => {
            let mut parts = Vec::new();
            src.structs.each(id, &mut |field| parts.push(field));
            parts_hold(cx, src, &parts, own, interface)
        }
        Generated::Payloads(id, own) => {
            let mut parts = Vec::new();
            src.enums.each(id, &mut |payload| parts.push(payload));
            parts_hold(cx, src, &parts, own, interface)
        }
    }
}

/// Whether `interface` holds for each of `parts`, the declared field or payload types of a struct
/// or an enum. The arguments `own` take the place of its parameters. A part whose associated type
/// has no choice is poison, and holds.
fn parts_hold(
    cx: &mut Decide,
    src: &Source<'_>,
    parts: &[Type],
    own: TypeArgs,
    interface: InterfaceId,
) -> Holds {
    for &declared in parts {
        let Some(part) = normalize(src.conformances, declared.subst(own.get())) else {
            continue;
        };
        if !holds(cx, src, part, interface, TypeArgs::NONE).is_yes() {
            return Holds::No;
        }
    }
    Holds::Generated
}

/// Whether the conformance `k` of `interface` holds when its block's parameters stand for
/// `stands`: each bound of each parameter holds for the type that stands for it. A bound whose
/// arguments have no choice for an associated type is poison, and holds.
fn record_holds(
    cx: &mut Decide,
    src: &Source<'_>,
    interface: InterfaceId,
    k: usize,
    stands: TypeArgs,
) -> bool {
    let record = src.conformances.get(interface, k);
    for (i, &part) in stands.get().iter().enumerate() {
        let allows_no_copy = record.no_copy.get(i).copied().unwrap_or(false);
        if !allows_no_copy && is_move_only(cx, src, part) {
            return false;
        }
    }
    for (i, bounds) in record.bounds.iter().enumerate() {
        for bound in bounds {
            let args: Option<Vec<Type>> = (bound.args.get().iter())
                .map(|&arg| normalize(src.conformances, arg.subst(stands.get())))
                .collect();
            let Some(args) = args else { continue };
            let args = TypeArgs::intern(&args);
            let part = stands.get()[i];
            // A bound on `Display` holds for copyable types; move-only types need a written
            // conformance.
            let yes = if bound.interface == src.lang.display && !is_move_only(cx, src, part) {
                generated(src.lang, part, bound.interface) == Generated::Holds
            } else {
                holds(cx, src, part, bound.interface, args).is_yes()
            };
            if !yes {
                return false;
            }
            for eq in &bound.bindings {
                let Some(expected) = normalize(src.conformances, eq.ty.subst(stands.get())) else {
                    continue;
                };
                let iargs: Option<Vec<Type>> = eq
                    .iargs
                    .get()
                    .iter()
                    .map(|&arg| normalize(src.conformances, arg.subst(stands.get())))
                    .collect();
                let Some(iargs) = iargs else { continue };
                let actual_assoc = Type::intern(TypeKind::Assoc(
                    part,
                    eq.declarer,
                    TypeArgs::intern(&iargs),
                    eq.k,
                ));
                let Some(actual) = normalize(src.conformances, actual_assoc) else {
                    continue;
                };
                if actual != expected {
                    return false;
                }
            }
        }
    }
    true
}

/// The types whose `Eq` or `Display` reaches a written method, settled for a program: the keys
/// `calls_written` has decided.
#[derive(Debug, Default)]
pub(crate) struct Written {
    settled: FxHashMap<(Type, InterfaceId), bool>,
}

/// The field types of each struct, declared: what [`parts`] reads of a struct. The output of
/// `mono` has `Struct`s; `mono` also keeps the field types of the input, because the output
/// names the output's ids.
pub(crate) trait StructFields {
    /// Calls `each` with the type of each field of the struct `id`.
    fn each(&self, id: StructId, each: &mut dyn FnMut(Type));
}

impl<T: StructFields + ?Sized> StructFields for &T {
    fn each(&self, id: StructId, each: &mut dyn FnMut(Type)) {
        (**self).each(id, each);
    }
}

impl StructFields for Vec<Struct> {
    fn each(&self, id: StructId, each: &mut dyn FnMut(Type)) {
        self.as_slice().each(id, each);
    }
}

impl StructFields for Vec<Vec<Type>> {
    fn each(&self, id: StructId, each: &mut dyn FnMut(Type)) {
        StructFields::each(self.as_slice(), id, each);
    }
}

impl StructFields for [Struct] {
    fn each(&self, id: StructId, each: &mut dyn FnMut(Type)) {
        for field in &self[id.0].fields {
            each(field.ty);
        }
    }
}

impl StructFields for [Vec<Type>] {
    fn each(&self, id: StructId, each: &mut dyn FnMut(Type)) {
        for &ty in &self[id.0] {
            each(ty);
        }
    }
}

/// Whether the helper for `interface` on the concrete type `ty` may call a written method:
/// `ty`, or a part of it through [`parts`], is a struct or an enum with a written conformance. The
/// keys are the pairs of a type and `interface`; the key of a type with a conformance in
/// `conformances` is a leaf, and the key of any other type reaches the keys of its parts. A key
/// is true exactly when it reaches a leaf. The keys that are not settled yet are listed once, with
/// their parts, and settled by their strongly connected components in completion order, so each
/// key of a program is decided once (see [`reaches`]).
pub(crate) fn calls_written(
    conformances: &Conformances,
    (enums, structs): (&dyn Payloads, &dyn StructFields),
    ty: Type,
    interface: InterfaceId,
    written: &mut Written,
) -> bool {
    reaches(
        &mut written.settled,
        (ty, interface),
        |(key, _), parts_of| {
            // A written `eq` is the whole comparison: the helper compares no part of the type.
            // The table of an `any` value may hold the written method of any conforming type.
            if has_written(conformances, interface, key) || matches!(key.kind(), TypeKind::Any(..))
            {
                return true;
            }
            parts(conformances, (enums, structs), key, &mut |part| {
                parts_of((part, interface));
            });
            false
        },
    )
}

/// Whether `conformances` holds a written conformance to `interface` for the concrete type `ty`.
pub(crate) fn has_written(conformances: &Conformances, interface: InterfaceId, ty: Type) -> bool {
    head_of(ty).is_some() && find(conformances, interface, ty, TypeArgs::NONE).is_some()
}

/// Whether `ty`, a type of a body that may name type parameters, has a written `Display` that
/// always applies. It does when each bound of the conformance is on `Display`, which always
/// holds. A bound on another interface may fail for the types that stand for the parameters.
pub(crate) fn always_written(conformances: &Conformances, display: InterfaceId, ty: Type) -> bool {
    applies_written(conformances, display, display, ty)
}

/// Whether `ty`, a type of a body that may name type parameters, has a written conformance to
/// `interface` that always applies. It does when it covers `ty` and each bound of the conformance
/// is on `always`, an interface that each type meets. A conformance for another instance, such as
/// `extend B<i64>: Display` beside `B<T>`, does not cover `ty`.
pub(crate) fn applies_written(
    conformances: &Conformances,
    interface: InterfaceId,
    always: InterfaceId,
    ty: Type,
) -> bool {
    head_of(ty).is_some()
        && find_with(conformances, interface, ty, TypeArgs::NONE, |c| {
            (c.bounds.iter().flatten()).all(|bound| bound.interface == always)
        })
        .is_some()
}

/// Whether `start` reaches a leaf through the graph that `step` gives, a key at a time: `step`
/// answers whether the key is a leaf, and otherwise calls its argument with each key that it
/// reaches. `settled` holds the answers decided so far. The keys not settled that `start` reaches
/// are listed once, with their edges, and settled by their strongly connected components in
/// completion order. A component is true when one of its keys is a leaf or reaches a settled
/// true. So each key of a program is decided once, whichever order the queries come in. A
/// `false` met under an open query is never kept.
fn reaches<K: Copy + Eq + std::hash::Hash>(
    settled: &mut FxHashMap<K, bool>,
    start: K,
    mut step: impl FnMut(K, &mut dyn FnMut(K)) -> bool,
) -> bool {
    if let Some(&answer) = settled.get(&start) {
        return answer;
    }
    // The new keys, with the edges to the new keys they reach and whether they are a leaf or
    // reach a settled `true`.
    let mut keys: Vec<K> = vec![start];
    let mut at: FxHashMap<K, usize> = FxHashMap::default();
    at.insert(start, 0);
    let mut edges: Vec<Vec<usize>> = Vec::new();
    let mut yes: Vec<bool> = Vec::new();
    let mut next = 0;
    while next < keys.len() {
        let key = keys[next];
        next += 1;
        #[cfg(test)]
        CALLS_KEYS.set(CALLS_KEYS.get() + 1);
        let mut reach = Vec::new();
        let mut settled_true = false;
        let leaf = step(key, &mut |part| {
            if let Some(&answer) = settled.get(&part) {
                settled_true |= answer;
                return;
            }
            let index = *at.entry(part).or_insert_with(|| {
                keys.push(part);
                keys.len() - 1
            });
            reach.push(index);
        });
        settled_true |= leaf;
        edges.push(reach);
        yes.push(settled_true);
    }
    let component = components(&edges);
    let count = component.iter().max().map_or(0, |&c| c + 1);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (key, &c) in component.iter().enumerate() {
        members[c].push(key);
    }
    // A component reaches only components with a lower number, which are settled by then.
    for members in &members {
        let answer = members.iter().any(|&m| yes[m])
            || members.iter().any(|&m| {
                edges[m]
                    .iter()
                    .any(|&n| component[n] != component[m] && settled[&keys[n]])
            });
        for &m in members {
            settled.insert(keys[m], answer);
        }
    }
    settled[&start]
}

/// `ty` with every associated type replaced whose base is a class or an enum: by the type that
/// the base's conformance chooses, with the types that stand for the conformance's parameters in
/// it, innermost first. An associated type whose base is a type parameter, or another associated
/// type of one, stays: a body is checked once for every type argument, and `mono` normalizes the
/// instance. `None` when a base has no conformance to the interface, or the conformance chooses no
/// type: the type does not exist, and the checker reported why. Also `None` when the choice of an
/// associated type needs the associated type itself, or more than `CHOICE_DEPTH_LIMIT` choices
/// are in progress (see `Stuck`).
///
/// A choice names an associated type only through a parameter of its own conformance, so a
/// choice that grows its types does not end the walk by itself: the walk keeps the associated
/// types it is in the middle of, and meeting one again ends it, as does the limit on how many are
/// in progress. Each distinct type is normalized once, whatever number of paths lead to it.
pub(crate) fn normalize(conformances: &Conformances, ty: Type) -> Option<Type> {
    normalize_noting(conformances, ty, &mut Vec::new())
}

/// How many associated types a walk may be in the middle of at once, each with a choice that names
/// one more. A choice that grows its types never meets the same associated type again, so this
/// limit, and not a loop, ends such a walk. It is the recursion limit of Rust, and it bounds the
/// depth of the walk, and so its stack.
///
/// Each memo entry stores its choice-step depth, so reuse stays within `CHOICE_DEPTH_LIMIT`.
pub(crate) const CHOICE_DEPTH_LIMIT: usize = 128;

/// Cached normalizations across calls: each type maps to `(normalized, choice_steps)`.
pub(crate) type NormalizeMemo = FxHashMap<Type, (Type, u16)>;

/// The first type found for each choice that a walk stopped at, with why.
pub(crate) type StuckChoices = FxHashMap<ChoicePlace, (Type, Cause)>;

/// Why a walk stopped at an associated type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// The choice of the associated type needs the associated type itself.
    Loops,
    /// The associated type is more than `CHOICE_DEPTH_LIMIT` choices deep.
    TooDeep,
}

/// An associated type that the walk did not follow: the type, the place of the choice that it
/// stopped at, and why. The type is the one the walk was asked for: for a loop, the type that met
/// itself, and for a chain that is too deep, the first of the chain, which needs the steps. The
/// place is the interface, the index of the conformance among those of the interface and the
/// index of the associated type among the interface's: the choice where the walk stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stuck {
    pub(crate) assoc: Type,
    pub(crate) interface: InterfaceId,
    pub(crate) index: usize,
    pub(crate) k: usize,
    pub(crate) cause: Cause,
}

/// `normalize`, adding to `stuck` each loop and each chain that is too deep that it meets, which
/// its caller reports.
pub(crate) fn normalize_noting(
    conformances: &Conformances,
    ty: Type,
    stuck: &mut Vec<Stuck>,
) -> Option<Type> {
    normalize_failing(conformances, ty, None, stuck)
}

/// `normalize_noting`, keeping `Assoc` nodes whose base or arguments hold an open `Infer` variable.
pub(crate) fn normalize_open_noting(
    conformances: &Conformances,
    ty: Type,
    stuck: &mut Vec<Stuck>,
) -> Option<Type> {
    normalize_open_budgeted(conformances, ty, stuck, &mut None)
        .expect("unbounded open normalization should not hit a budget")
}

/// `normalize_open_noting`, reusing `memo` across calls so shared type DAGs normalize once.
pub(crate) fn normalize_open_memo(
    conformances: &Conformances,
    ty: Type,
    stuck: &mut Vec<Stuck>,
    memo: &mut NormalizeMemo,
) -> Option<Type> {
    normalize_memo(conformances, ty, true, None, stuck, memo, None).map(|(done, _)| done)
}

/// `normalize_noting`, reusing `memo` and clean-failure `none` across calls so shared type DAGs
/// normalize once. Returns the normalized type and its maximum choice-step depth.
pub(crate) fn normalize_noting_memo(
    conformances: &Conformances,
    ty: Type,
    stuck: &mut Vec<Stuck>,
    memo: &mut NormalizeMemo,
    none: &mut FxHashSet<Type>,
) -> Option<(Type, u16)> {
    normalize_memo(conformances, ty, false, None, stuck, memo, Some(none))
}

/// Normalizes `chosen` for `seed_assoc` at `place`, counting `seed_assoc` as step 1 toward
/// `CHOICE_DEPTH_LIMIT` and caching its depth in `memo`.
pub(crate) fn normalize_choice_memo(
    conformances: &Conformances,
    seed_assoc: Type,
    place: (InterfaceId, usize, usize),
    chosen: Type,
    stuck: &mut Vec<Stuck>,
    memo: &mut NormalizeMemo,
    none: &mut FxHashSet<Type>,
) -> Option<Type> {
    if !chosen.has_assoc() {
        return Some(chosen);
    }
    let (done, child_s) = normalize_memo(
        conformances,
        chosen,
        false,
        Some((seed_assoc, place)),
        stuck,
        memo,
        Some(none),
    )?;
    memo.insert(seed_assoc, (done, child_s.saturating_add(1)));
    Some(done)
}

fn normalize_memo(
    conformances: &Conformances,
    ty: Type,
    keep_infer: bool,
    seed: Option<(Type, (InterfaceId, usize, usize))>,
    stuck: &mut Vec<Stuck>,
    memo: &mut NormalizeMemo,
    none: Option<&mut FxHashSet<Type>>,
) -> Option<(Type, u16)> {
    if !ty.has_assoc() {
        return Some((ty, 0));
    }
    let active_len = usize::from(seed.is_some());
    if let Some(&(done, steps)) = memo.get(&ty)
        && active_len + usize::from(steps) <= CHOICE_DEPTH_LIMIT
    {
        return Some((done, steps));
    }
    if none.as_deref().is_some_and(|none| none.contains(&ty)) {
        return None;
    }
    let mut active = FxHashMap::default();
    let start = seed.map(|(seed_assoc, place)| {
        active.insert(seed_assoc, place);
        seed_assoc
    });
    let mut normalizer = Normalizer {
        conformances,
        memo: std::mem::take(memo),
        none,
        active,
        start,
        failed: None,
        keep_infer,
        select: None,
        stuck,
        budget: None,
    };
    let result = normalizer
        .walk(ty)
        .expect("unbounded memoized normalization should not hit a budget");
    *memo = normalizer.memo;
    result
}

/// `normalize_open_noting`, charging visited nodes and conformance matching to `budget`.
pub(crate) fn normalize_open_budgeted(
    conformances: &Conformances,
    ty: Type,
    stuck: &mut Vec<Stuck>,
    budget: &mut Option<&mut usize>,
) -> Result<Option<Type>, BudgetExhausted> {
    if !ty.has_assoc() {
        return Ok(Some(ty));
    }
    Normalizer {
        conformances,
        memo: FxHashMap::default(),
        none: None,
        active: FxHashMap::default(),
        start: None,
        failed: None,
        keep_infer: true,
        select: None,
        stuck,
        budget: budget.as_deref_mut(),
    }
    .walk(ty)
    .map(|opt| opt.map(|(done, _)| done))
}

/// `normalize_noting`, choosing `keep_infer` and selecting each conformance with `select`.
pub(crate) fn normalize_with(
    conformances: &Conformances,
    ty: Type,
    keep_infer: bool,
    select: ConformanceSelector<'_>,
    stuck: &mut Vec<Stuck>,
) -> Option<Type> {
    if !ty.has_assoc() {
        return Some(ty);
    }
    Normalizer {
        conformances,
        memo: FxHashMap::default(),
        none: None,
        active: FxHashMap::default(),
        start: None,
        failed: None,
        keep_infer,
        select: Some(select),
        stuck,
        budget: None,
    }
    .walk(ty)
    .expect("unbounded custom normalization should not hit a budget")
    .map(|(done, _)| done)
}

/// `normalize_noting`, with `failed` in place of each associated type that has no type and holds
/// no hole. An associated type that holds a hole stays unknown: a later binding can change it.
pub(crate) fn normalize_failing(
    conformances: &Conformances,
    ty: Type,
    failed: Option<Type>,
    stuck: &mut Vec<Stuck>,
) -> Option<Type> {
    normalize_failing_budgeted(conformances, ty, failed, stuck, &mut None)
        .expect("unbounded normalization should not hit a budget")
}

/// `normalize_failing`, charging visited nodes and conformance matching to `budget`.
pub(crate) fn normalize_failing_budgeted(
    conformances: &Conformances,
    ty: Type,
    failed: Option<Type>,
    stuck: &mut Vec<Stuck>,
    budget: &mut Option<&mut usize>,
) -> Result<Option<Type>, BudgetExhausted> {
    if !ty.has_assoc() {
        return Ok(Some(ty));
    }
    Normalizer {
        conformances,
        memo: FxHashMap::default(),
        none: None,
        active: FxHashMap::default(),
        start: None,
        failed,
        keep_infer: false,
        select: None,
        stuck,
        budget: budget.as_deref_mut(),
    }
    .walk(ty)
    .map(|opt| opt.map(|(done, _)| done))
}

type ConformanceSelector<'a> =
    &'a mut dyn FnMut(InterfaceId, Type, TypeArgs) -> Option<(usize, TypeArgs)>;

/// The state of one `normalize`.
struct Normalizer<'a> {
    conformances: &'a Conformances,
    /// The result and maximum choice-step depth for each type done.
    memo: NormalizeMemo,
    /// Non-cyclic types whose normalization already returned `None`.
    none: Option<&'a mut FxHashSet<Type>>,
    /// The associated types whose choice the walk is in, each with the place of that choice.
    active: FxHashMap<Type, (InterfaceId, usize, usize)>,
    /// The first of the associated types in `active`: the one that the chain in progress began at.
    start: Option<Type>,
    /// The type in place of an associated type that has no type and holds no hole, if any.
    failed: Option<Type>,
    /// Whether an `Assoc` whose base or arguments hold an open `Infer` variable stays unnormalized
    /// instead of returning `None`.
    keep_infer: bool,
    /// Optional selector that replaces [`find`] when choosing a conformance.
    select: Option<ConformanceSelector<'a>>,
    stuck: &'a mut Vec<Stuck>,
    budget: Option<&'a mut usize>,
}

impl Normalizer<'_> {
    fn spend(&mut self, cost: usize) -> Result<(), BudgetExhausted> {
        spend_budget(&mut self.budget, cost)
    }

    fn walk(&mut self, ty: Type) -> Result<Option<(Type, u16)>, BudgetExhausted> {
        if !ty.has_assoc() {
            return Ok(Some((ty, 0)));
        }
        self.spend(1)?;
        if let Some(&(done, steps)) = self.memo.get(&ty)
            && self.active.len() + usize::from(steps) <= CHOICE_DEPTH_LIMIT
        {
            return Ok(Some((done, steps)));
        }
        if self.none.as_deref().is_some_and(|none| none.contains(&ty)) {
            return Ok(None);
        }
        #[cfg(test)]
        NORMALIZED.set(NORMALIZED.get() + 1);
        let done = ensure_stack(|| -> Result<Option<(Type, u16)>, BudgetExhausted> {
            Ok(match ty.kind() {
                TypeKind::Array(element) => self
                    .walk(element)?
                    .map(|(element, steps)| (Type::array(element), steps)),
                TypeKind::Optional(payload) => self
                    .walk(payload)?
                    .map(|(payload, steps)| (Type::optional(payload), steps)),
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (head, args) = types::nominal_of(ty);
                    self.all(args)?
                        .map(|(args, steps)| (types::intern_nominal(head, args), steps))
                }
                TypeKind::Function(params, ret, modes) => {
                    match (self.all(params)?, self.walk(ret)?) {
                        (Some((params, arg_steps)), Some((ret, ret_steps))) => Some((
                            Type::intern(TypeKind::Function(params, ret, modes)),
                            arg_steps.max(ret_steps),
                        )),
                        _ => None,
                    }
                }
                TypeKind::Assoc(base, interface, args, k) => {
                    match (self.assoc(base, interface, args, k)?, self.failed) {
                        (Some(done), _) => Some(done),
                        (None, Some(failed)) if !ty.holds_hole() => Some((failed, 0)),
                        (None, _) => None,
                    }
                }
                _ => unreachable!("only a kind with a child can hold an associated type"),
            })
        })?;
        let Some((done, steps)) = done else {
            if self.stuck.is_empty()
                && let Some(none) = &mut self.none
            {
                none.insert(ty);
            }
            return Ok(None);
        };
        self.memo.insert(ty, (done, steps));
        Ok(Some((done, steps)))
    }

    /// The associated type `k` of `base` for `interface` with `args`, normalized.
    fn assoc(
        &mut self,
        base: Type,
        interface: InterfaceId,
        args: TypeArgs,
        k: u32,
    ) -> Result<Option<(Type, u16)>, BudgetExhausted> {
        let Some((base, base_s)) = self.walk(base)? else {
            return Ok(None);
        };
        let Some((args, args_s)) = self.all(args)? else {
            return Ok(None);
        };
        let outer_s = base_s.max(args_s);
        let assoc = Type::intern(TypeKind::Assoc(base, interface, args, k));
        Ok(match base.kind() {
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Array(_) => {
                match self.choice(assoc)? {
                    Some((done, choice_s)) => Some((done, outer_s.max(choice_s))),
                    None => (self.stuck.is_empty()
                        && (assoc.has_param() || self.keep_infer && assoc.holds_infer()))
                    .then_some((assoc, outer_s)),
                }
            }
            TypeKind::Param(..) | TypeKind::Assoc(..) => Some((assoc, outer_s)),
            _ => (self.keep_infer && assoc.holds_infer()).then_some((assoc, outer_s)),
        })
    }

    fn all(&mut self, args: TypeArgs) -> Result<Option<(TypeArgs, u16)>, BudgetExhausted> {
        self.spend(args.get().len())?;
        let mut list = Vec::with_capacity(args.get().len());
        let mut max_steps = 0_u16;
        for &ty in args.get() {
            let Some((done, steps)) = self.walk(ty)? else {
                return Ok(None);
            };
            max_steps = max_steps.max(steps);
            list.push(done);
        }
        Ok(Some((TypeArgs::intern(&list), max_steps)))
    }

    /// The type that the conformance of `assoc`'s base chooses for it, normalized. `assoc` is in
    /// progress while its choice is walked: meeting it there is a loop, and one that would be the
    /// `CHOICE_DEPTH_LIMIT + 1`th is too deep.
    fn choice(&mut self, assoc: Type) -> Result<Option<(Type, u16)>, BudgetExhausted> {
        let TypeKind::Assoc(base, interface, args, k) = assoc.kind() else {
            unreachable!("only an associated type should have a choice");
        };
        if let Some(&(interface, index, k)) = self.active.get(&assoc) {
            let cause = Cause::Loops;
            self.stuck.push(Stuck {
                assoc,
                interface,
                index,
                k,
                cause,
            });
            return Ok(None);
        }
        let found = if let Some(select) = self.select.as_deref_mut() {
            select(interface, base, args)
        } else {
            find_with_budget(
                self.conformances,
                interface,
                base,
                args,
                |_| true,
                &mut self.budget,
            )?
        };
        let Some((index, stands)) = found else {
            // Rule 3: copyable `Iterator` implies `Iterable` with `Iter = Self` and
            // `Item = Self.Iterator.Item`.
            if args == TypeArgs::NONE
                && let Some((iterator, iterable)) = self.conformances.iterator_iterable()
                && interface == iterable
                && !base.is_move_only(
                    |id| self.conformances.is_move_only_struct(id),
                    |id| self.conformances.is_move_only_enum(id),
                )
                && find_with_budget(
                    self.conformances,
                    iterator,
                    base,
                    TypeArgs::NONE,
                    |_| true,
                    &mut self.budget,
                )?
                .is_some()
            {
                return Ok(match k {
                    0 => self.assoc(base, iterator, TypeArgs::NONE, 0)?,
                    1 => Some((base, 0)),
                    _ => None,
                });
            }
            return Ok(None);
        };
        let Some(&Some(chosen)) = self
            .conformances
            .get(interface, index)
            .assoc
            .get(k as usize)
        else {
            return Ok(None);
        };
        let Some(chosen) = chosen.subst_budgeted(stands.get(), &mut self.budget) else {
            return Err(BudgetExhausted);
        };
        let k = k as usize;
        if chosen.has_assoc() && self.active.len() >= CHOICE_DEPTH_LIMIT {
            let cause = Cause::TooDeep;
            // The chain began at `start`, and needs the steps; the choice here is where it stops.
            // `active` holds `CHOICE_DEPTH_LIMIT` choices, so `start` is set: it was set when
            // `active` was empty, and each top-level choice sets it again before any push. A type
            // parameter in its name belongs to the block of the start choice, which can be another
            // block than the one of the choice that gives the span.
            let assoc = self.start.unwrap_or(assoc);
            self.stuck.push(Stuck {
                assoc,
                interface,
                index,
                k,
                cause,
            });
            return Ok(None);
        }
        if self.active.is_empty() {
            self.start = Some(assoc);
        }
        self.active.insert(assoc, (interface, index, k));
        let done = self.walk(chosen);
        self.active.remove(&assoc);
        Ok(done?
            .map(|(done, child_s)| (done, child_s.saturating_add(u16::from(chosen.has_assoc())))))
    }
}

/// The first conformance of `interface` that covers a type together with a new one: `target`,
/// which has `params` parameters, with the interface arguments `args`; and the types they both
/// cover. Only the conformances that the index names are read: those of the same exact target,
/// and those of the same class or enum with parameters.
///
/// The second recorded exception to "A pass is linear in the program" (user, 2026-10-25; ruling
/// F9), as for `find`: a target with parameters meets every exact target of its class or enum,
/// and every target with parameters of it, so `N` blocks of one class cost `N²` overlap tests.
pub(crate) fn clash(
    conformances: &Conformances,
    interface: InterfaceId,
    target: Type,
    params: usize,
    args: TypeArgs,
) -> Option<(usize, Vec<Type>)> {
    let mut mine = vec![target];
    mine.extend_from_slice(args.get());
    // A target without parameters meets the one of its exact type; one with parameters meets the
    // exact targets of its class or enum (the recorded exception of the doc comment).
    let head = head_of(target)
        .expect("the target of a conformance should be a class, a struct or an enum");
    let exact = if params == 0 {
        conformances.exact(interface, target, args)
    } else {
        conformances.exact_of(interface, head)
    };
    let generic = conformances.generic(interface, head);
    exact.iter().chain(generic).find_map(|&k| {
        #[cfg(test)]
        CANDIDATES_READ.set(CANDIDATES_READ.get() + 1);
        let c = conformances.get(interface, k);
        let mut theirs = vec![c.target];
        theirs.extend_from_slice(c.args.get());
        let common = overlap(&mine, params, &theirs, c.type_params)?;
        Some((k, common))
    })
}

/// What the `params` parameters of `target` stand for when it is `ty`: the one-sided match of
/// the structure. A parameter takes whatever stands in its place, and the same parameter must
/// meet the same type. `T?` meets only an optional, so `extend<T> Box<T?>` does not cover
/// `Box<i64>`. Returns `None` when the structures differ, or a parameter stands for nothing.
pub(crate) fn bind(target: Type, params: usize, ty: Type) -> Option<TypeArgs> {
    bind_budgeted(target, params, ty, &mut None)
        .expect("unbounded conformance bind should not hit a budget")
}

/// `bind`, charging parameter slots and match steps to `budget`.
pub(crate) fn bind_budgeted(
    target: Type,
    params: usize,
    ty: Type,
    budget: &mut Option<&mut usize>,
) -> Result<Option<TypeArgs>, BudgetExhausted> {
    spend_budget(budget, params)?;
    let mut slots = vec![None; params];
    if matches_budgeted(target, ty, &mut slots, budget)?.is_none() {
        return Ok(None);
    }
    let Some(list) = slots.into_iter().collect::<Option<Vec<Type>>>() else {
        return Ok(None);
    };
    Ok(Some(TypeArgs::intern(&list)))
}

/// Binds `(pattern, actual)` pairs into an existing partial `slots` slice (`Self` at slot 0).
pub(crate) fn bind_extension_into(
    slots: &mut [Option<Type>],
    pairs: &[(Type, Type)],
) -> Option<()> {
    for &(pattern, actual) in pairs {
        matches_budgeted(pattern, actual, slots, &mut None)
            .expect("unbounded extension bind should not hit a budget")?;
    }
    Some(())
}

/// Records in `slots` what each parameter of `pattern` stands for in `ty`.
fn matches_budgeted(
    pattern: Type,
    ty: Type,
    slots: &mut [Option<Type>],
    budget: &mut Option<&mut usize>,
) -> Result<Option<()>, BudgetExhausted> {
    spend_budget(budget, 1)?;
    #[cfg(test)]
    MATCH_STEPS.set(MATCH_STEPS.get() + 1);
    ensure_stack(|| match (pattern.kind(), ty.kind()) {
        (TypeKind::Param(_, i), _) => {
            let slot = &mut slots[i as usize];
            if let Some(bound) = *slot {
                return Ok((bound == ty).then_some(()));
            }
            *slot = Some(ty);
            Ok(Some(()))
        }
        (TypeKind::Array(p), TypeKind::Array(t))
        | (TypeKind::Optional(p), TypeKind::Optional(t)) => matches_budgeted(p, t, slots, budget),
        (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
            if let Some((p, t)) = types::same_nominal(pattern, ty) {
                matches_all_budgeted(p, t, slots, budget)
            } else {
                Ok(None)
            }
        }
        (TypeKind::Function(ap, ar, am), TypeKind::Function(bp, br, bm)) if am == bm => {
            if matches_all_budgeted(ap, bp, slots, budget)?.is_none() {
                return Ok(None);
            }
            matches_budgeted(ar, br, slots, budget)
        }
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
            | TypeKind::Assoc(..)
            | TypeKind::Function(..),
            _,
        ) => Ok((pattern == ty).then_some(())),
    })
}

fn matches_all_budgeted(
    patterns: TypeArgs,
    types: TypeArgs,
    slots: &mut [Option<Type>],
    budget: &mut Option<&mut usize>,
) -> Result<Option<()>, BudgetExhausted> {
    debug_assert_eq!(
        patterns.get().len(),
        types.get().len(),
        "the same nominal type should have equal type argument counts"
    );
    spend_budget(budget, patterns.get().len())?;
    for (&pattern, &ty) in patterns.get().iter().zip(types.get()) {
        if matches_budgeted(pattern, ty, slots, budget)?.is_none() {
            return Ok(None);
        }
    }
    Ok(Some(()))
}

/// The types that two conformances cover together, if they do: `a` is the target and then the
/// interface arguments of the first, with `a_params` parameters, and `b` the same for the
/// second. The second's parameters follow the first's, so the two never share a number. The
/// types come back as the most general ones both sides cover, with the parameters that are still
/// free in them. A parameter never stands for a type that holds it, so `extend<U> Box<U>:
/// Convert<[U]>` never meets `extend<T> Box<T>: Convert<T>`. The check for that waits until
/// every pair is unified, and is one pass over the bindings.
pub(crate) fn overlap(
    a: &[Type],
    a_params: usize,
    b: &[Type],
    b_params: usize,
) -> Option<Vec<Type>> {
    if a.len() != b.len() {
        return None;
    }
    // The names carry no meaning: a parameter is its number.
    let name = Symbol::intern("_");
    let shifted: Vec<Type> = (a_params..a_params + b_params)
        .map(|i| {
            let i = u32::try_from(i).expect("a declaration should have fewer than 2^32 parameters");
            Type::intern(TypeKind::Param(name, i))
        })
        .collect();
    let mut unifier = Unifier::new(a_params + b_params);
    for (&x, &y) in a.iter().zip(b) {
        if !unifier.unify(x, y.subst(&shifted)) {
            return None;
        }
    }
    a.iter().map(|&ty| unifier.resolve(ty)).collect()
}

/// Why a chain of replacements cannot be longer than the parameters.
const CHAIN: &str =
    "a chain of parameters that stand for each other should be shorter than the parameters";

/// The two-sided unifier of `overlap`: what each parameter stands for so far. A parameter may
/// stand for a type that holds it; `resolve` finds that out when the unifying is done.
struct Unifier {
    stood: Vec<Option<Type>>,
    /// The answer of `resolve` for each parameter that stands for something.
    memo: Vec<Memo>,
    /// The types that `unify` has made one, as a union-find forest: a type in a class has
    /// unified with the others of it, so a pair of one class is not unified again, and a cyclic
    /// binding cannot make `unify` run for ever.
    classes: FxHashMap<Type, usize>,
    parents: Vec<usize>,
}

/// What `resolve` knows of a parameter.
#[derive(Clone, Copy)]
enum Memo {
    Unknown,
    /// Being resolved: the parameter was met again on the way, so it stands for a type that holds
    /// it, and no type can stand for it.
    Doing,
    Done(Type),
}

impl Unifier {
    fn new(params: usize) -> Self {
        Self {
            stood: vec![None; params],
            memo: vec![Memo::Unknown; params],
            classes: FxHashMap::default(),
            parents: Vec::new(),
        }
    }

    /// The class of `ty` among the types that `unify` has made one.
    fn class(&mut self, ty: Type) -> usize {
        let next = self.parents.len();
        let at = *self.classes.entry(ty).or_insert(next);
        if at == next {
            self.parents.push(next);
        }
        let mut root = at;
        while self.parents[root] != root {
            root = self.parents[root];
        }
        // Path compression: every type on the way points at the root.
        let mut at = at;
        while self.parents[at] != root {
            at = std::mem::replace(&mut self.parents[at], root);
        }
        root
    }

    /// Makes `x` and `y` one class, and says whether they were one already.
    fn join(&mut self, x: Type, y: Type) -> bool {
        let (x, y) = (self.class(x), self.class(y));
        self.parents[x] = y;
        x == y
    }

    /// `ty`, with the parameter at its root replaced while one stands for something. A chain of
    /// parameters that stand for each other is no longer than the parameters, so a longer one is
    /// a parameter that stands for a type that holds it. Each parameter on the way then stands for
    /// the end, so that a later walk over the chain takes one step.
    fn walk(&mut self, start: Type) -> Type {
        let mut ty = start;
        let mut trail = Vec::new();
        while let TypeKind::Param(_, i) = ty.kind()
            && let Some(Some(next)) = self.stood.get(i as usize)
        {
            #[cfg(test)]
            WALK_STEPS.set(WALK_STEPS.get() + 1);
            trail.push(i as usize);
            ty = *next;
            assert!(trail.len() <= self.stood.len(), "{CHAIN}");
        }
        for i in trail {
            self.stood[i] = Some(ty);
        }
        ty
    }

    /// `ty` with every parameter replaced that stands for something, or `None` when a parameter
    /// stands for a type that holds it. A parameter is resolved once, whatever number of places
    /// hold it, so types that share a binding cost the sum of their parts, not the size of the
    /// type they unfold to; and the parameters that are met again while one is resolved are the
    /// cycles, so this is the one pass that finds them.
    fn resolve(&mut self, ty: Type) -> Option<Type> {
        #[cfg(test)]
        RESOLVE_STEPS.set(RESOLVE_STEPS.get() + 1);
        ensure_stack(|| -> Option<Type> {
            Some(match ty.kind() {
                TypeKind::Param(_, i) => {
                    let Some(&Some(next)) = self.stood.get(i as usize) else {
                        return Some(ty);
                    };
                    match self.memo[i as usize] {
                        Memo::Done(done) => return Some(done),
                        Memo::Doing => return None,
                        Memo::Unknown => {}
                    }
                    self.memo[i as usize] = Memo::Doing;
                    let done = self.resolve(next)?;
                    self.memo[i as usize] = Memo::Done(done);
                    done
                }
                TypeKind::Array(element) => Type::array(self.resolve(element)?),
                TypeKind::Optional(payload) => Type::optional(self.resolve(payload)?),
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (head, args) = types::nominal_of(ty);
                    types::intern_nominal(head, self.resolve_all(args)?)
                }
                TypeKind::Function(params, ret, modes) => Type::intern(TypeKind::Function(
                    self.resolve_all(params)?,
                    self.resolve(ret)?,
                    modes,
                )),
                // An associated type is opaque here, as it is to `unify`.
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Infer(_)
                | TypeKind::Assoc(..) => ty,
            })
        })
    }

    fn resolve_all(&mut self, args: TypeArgs) -> Option<TypeArgs> {
        #[cfg(test)]
        RESOLVE_ALL_CALLS.set(RESOLVE_ALL_CALLS.get() + 1);
        let list = (args.get().iter())
            .map(|&ty| self.resolve(ty))
            .collect::<Option<Vec<Type>>>()?;
        Some(TypeArgs::intern(&list))
    }

    /// Makes `x` and `y` the same type, if some types can stand for their parameters. A
    /// parameter may come to stand for a type that holds it: `resolve` rejects that.
    fn unify(&mut self, left: Type, right: Type) -> bool {
        #[cfg(test)]
        UNIFY_STEPS.set(UNIFY_STEPS.get() + 1);
        let (left, right) = (self.walk(left), self.walk(right));
        if left == right {
            return true;
        }
        ensure_stack(|| match (left.kind(), right.kind()) {
            // The later parameter stands for the earlier, so the first side's names stay.
            (TypeKind::Param(_, i), TypeKind::Param(_, j)) => {
                match i.cmp(&j) {
                    Ordering::Less => self.stood[j as usize] = Some(left),
                    _ => self.stood[i as usize] = Some(right),
                }
                true
            }
            (TypeKind::Param(_, i), _) => {
                self.stood[i as usize] = Some(right);
                true
            }
            (_, TypeKind::Param(_, i)) => {
                self.stood[i as usize] = Some(left);
                true
            }
            (TypeKind::Array(l), TypeKind::Array(r))
            | (TypeKind::Optional(l), TypeKind::Optional(r)) => {
                self.join(left, right) || self.unify(l, r)
            }
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
                let Some((l, r)) = types::same_nominal(left, right) else {
                    return false;
                };
                self.join(left, right) || self.unify_all(l, r)
            }
            (TypeKind::Function(lp, lr, lm), TypeKind::Function(rp, rr, rm)) => {
                lm == rm
                    && (self.join(left, right) || (self.unify_all(lp, rp) && self.unify(lr, rr)))
            }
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
                | TypeKind::Assoc(..)
                | TypeKind::Function(..),
                _,
            ) => false,
        })
    }

    fn unify_all(&mut self, left: TypeArgs, right: TypeArgs) -> bool {
        left.get().len() == right.get().len()
            && (left.get().iter().zip(right.get())).all(|(&l, &r)| self.unify(l, r))
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::tir::{Conformance, EnumId};

    const BOX: usize = 0;
    const PAIR: usize = 1;
    const CIRCLE: usize = 2;
    const PILE: usize = 3;

    /// The field types of the structs of a program that has none.
    const NO_STRUCTS: &[Vec<Type>] = &[];

    fn class(id: usize, args: &[Type]) -> Type {
        Type::intern(TypeKind::Struct(StructId(id), TypeArgs::intern(args)))
    }

    fn param(i: u32) -> Type {
        Type::intern(TypeKind::Param(Symbol::intern("T"), i))
    }

    fn boxed(arg: Type) -> Type {
        class(BOX, &[arg])
    }

    fn tree(id: usize, args: &[Type]) -> Type {
        Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::intern(args)))
    }

    fn structure(id: usize, args: &[Type]) -> Type {
        Type::intern(TypeKind::Struct(StructId(id), TypeArgs::intern(args)))
    }

    /// The conformances of interface 0 that `rows` write: the target with `params` parameters,
    /// and the interface's arguments.
    fn conformances(rows: &[(Type, usize, &[Type])]) -> Conformances {
        let mut all = Conformances::default();
        for &(target, type_params, args) in rows {
            all.add(
                InterfaceId(0),
                Conformance {
                    type_params,
                    target,
                    args: TypeArgs::intern(args),
                    methods: Vec::new(),
                    assoc: Vec::new(),
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        all
    }

    /// Two lists of a target and interface arguments, with their parameters, and what they cover.
    type Row<'a> = (&'a [Type], usize, &'a [Type], usize, Option<Vec<Type>>);

    /// Two conformances cover a type together when their targets and arguments unify, each side's
    /// parameters its own, and a parameter never stands for a type that holds it.
    #[test]
    fn overlap_should_find_the_most_general_type_both_cover() {
        let (t, u) = (param(0), param(0));
        let pair = |a, b| class(PAIR, &[a, b]);
        let circle = class(CIRCLE, &[]);
        let cell = |arg| structure(0, &[arg]);
        let rows: [Row<'_>; 28] = [
            // `extend<T> Box<T>: Convert<T>` and `extend<U> Box<U>: Convert<i64>`.
            (
                &[boxed(t), t],
                1,
                &[boxed(u), Type::I64],
                1,
                Some(vec![boxed(Type::I64), Type::I64]),
            ),
            // `Convert<[U]>` never meets `Convert<T>` for the same box: `T` would hold itself.
            (&[boxed(t), t], 1, &[boxed(u), Type::array(u)], 1, None),
            // `Pair<T, i64>` and `Pair<i64, U>` meet at `Pair<i64, i64>`.
            (
                &[pair(t, Type::I64)],
                1,
                &[pair(Type::I64, u)],
                1,
                Some(vec![pair(Type::I64, Type::I64)]),
            ),
            // Another class; the second side alone differs; the first side alone differs.
            (&[circle], 0, &[boxed(u)], 1, None),
            (&[boxed(Type::I64)], 0, &[boxed(Type::F64)], 0, None),
            (&[circle, Type::I64], 0, &[circle, Type::F64], 0, None),
            (&[circle, Type::F64], 0, &[circle, Type::I64], 0, None),
            // One parameter twice must stand for one type.
            (&[pair(t, t)], 1, &[pair(Type::I64, Type::F64)], 0, None),
            // An optional meets only an optional; its payload stays free.
            (&[boxed(Type::optional(t))], 1, &[boxed(Type::I64)], 0, None),
            (
                &[boxed(Type::optional(t))],
                1,
                &[boxed(u)],
                1,
                Some(vec![boxed(Type::optional(t))]),
            ),
            // Lists of another length are of other interfaces.
            (&[circle], 0, &[circle, Type::I64], 0, None),
            // Arrays and optionals unify by their elements, and meet only their own kind.
            (
                &[Type::array(t)],
                1,
                &[Type::array(Type::I64)],
                0,
                Some(vec![Type::array(Type::I64)]),
            ),
            (
                &[Type::optional(t)],
                1,
                &[Type::optional(Type::I64)],
                0,
                Some(vec![Type::optional(Type::I64)]),
            ),
            (&[Type::array(t)], 1, &[Type::optional(u)], 1, None),
            // Enums as classes: the same enum with arguments that unify; another enum; another
            // number of arguments; a class of another number of arguments; another class.
            (
                &[tree(0, &[t])],
                1,
                &[tree(0, &[Type::I64])],
                0,
                Some(vec![tree(0, &[Type::I64])]),
            ),
            (&[tree(0, &[t])], 1, &[tree(1, &[u])], 1, None),
            (&[tree(0, &[t, t])], 1, &[tree(0, &[u])], 1, None),
            (&[class(BOX, &[t, t])], 1, &[class(BOX, &[u])], 1, None),
            (&[boxed(t)], 1, &[class(PILE, &[u])], 1, None),
            // Structs as classes: the same struct with arguments that unify, another struct, and
            // the same struct with other arguments.
            (
                &[cell(t)],
                1,
                &[cell(Type::I64)],
                0,
                Some(vec![cell(Type::I64)]),
            ),
            (&[cell(t)], 1, &[structure(1, &[u])], 1, None),
            (&[cell(Type::I64)], 0, &[cell(Type::BOOL)], 0, None),
            // A parameter never stands for a type that holds it, in a class or an enum.
            (&[boxed(t), t], 1, &[boxed(u), boxed(u)], 1, None),
            (
                &[tree(0, &[t]), t],
                1,
                &[tree(0, &[u]), tree(0, &[u])],
                1,
                None,
            ),
            // `Pair<T, [T]>` and `Pair<[U], U>` each need the other to hold itself.
            (
                &[pair(t, Type::array(t))],
                1,
                &[pair(Type::array(u), u)],
                1,
                None,
            ),
            // `V := Pair<T>`, then `T := Pair<V>` closes a cycle, and `T` with `V` meets two types
            // that each hold the other: the unifier must end, and the targets cover no type.
            (&[pair(t, t), t, t], 1, &[u, pair(u, u), u], 1, None),
            // Two parameters meet at the first side's, so a report names it, whichever of them
            // the walk meets first.
            (&[boxed(t)], 1, &[boxed(u)], 1, Some(vec![boxed(t)])),
            (
                &[pair(t, param(1))],
                2,
                &[pair(u, u)],
                1,
                Some(vec![pair(t, t)]),
            ),
        ];
        for (i, (a, a_params, b, b_params, expected)) in rows.into_iter().enumerate() {
            assert_eq!(overlap(a, a_params, b, b_params), expected, "row {i}");
        }
    }

    /// Targets that bind `v0 = Pair<w1, w1>`, `w1 = Pair<w2, w2>` and so on share a binding in
    /// each level. The type they unfold to is `2^n` nodes, and the passes read each shared binding
    /// once, so the unifying and the resolution follow `n`.
    #[test]
    fn overlap_should_read_a_shared_binding_once() {
        let pair = |a, b| class(PAIR, &[a, b]);
        let shared = |ty| pair(ty, ty);
        for n in [8_usize, 16] {
            // Each side numbers its parameters from 0.
            let v = |i: usize| param(u32::try_from(i).expect("n should be small"));
            let w = v;
            // `v_k = Pair<w_(k+1), w_(k+1)>` in the first half, then `w_k = v_k` from the last
            // parameter down: each `w_k` takes a type that holds the one before it twice.
            let mut a: Vec<Type> = (0..n).map(v).collect();
            let mut b: Vec<Type> = (0..n - 1).map(|k| shared(w(k + 1))).collect();
            b.push(Type::I64);
            a.extend((1..n).rev().map(v));
            b.extend((1..n).rev().map(w));
            RESOLVE_STEPS.set(0);
            UNIFY_STEPS.set(0);
            let common = overlap(&a, n, &b, n).expect("the targets should cover a type");
            let mut expected = Type::I64;
            for _ in 1..n {
                expected = shared(expected);
            }
            assert_eq!(common[0], expected, "n = {n}");
            let (resolved, unified) = (RESOLVE_STEPS.get(), UNIFY_STEPS.get());
            assert!(resolved <= 8 * n, "n = {n}: {resolved} resolutions");
            assert!(unified <= 2 * n, "n = {n}: {unified} unifications");
        }
    }

    /// Two types that share their parts in each level, `v_k = Pair<w_(k+1), w_(k+1)>` against
    /// `w_k = Pair<v_(k+1), v_(k+1)>`, unify level by level. A pair of types unifies once, so the
    /// second of the two arguments of a level costs nothing, and the work follows `n`, not `2^n`.
    #[test]
    fn overlap_should_unify_a_pair_of_shared_types_once() {
        let pair = |a, b| class(PAIR, &[a, b]);
        let shared = |ty| pair(ty, ty);
        for n in [8_usize, 16] {
            let p = |i: usize| param(u32::try_from(i).expect("n should be small"));
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for k in 0..n - 1 {
                a.push(p(k));
                b.push(shared(p(k + 1)));
                a.push(shared(p(k + 1)));
                b.push(p(k));
            }
            a.extend([p(n - 1), Type::I64, p(0)]);
            b.extend([Type::I64, p(n - 1), p(0)]);
            RESOLVE_STEPS.set(0);
            UNIFY_STEPS.set(0);
            let common = overlap(&a, n, &b, n).expect("the targets should cover a type");
            let mut expected = Type::I64;
            for _ in 1..n {
                expected = shared(expected);
            }
            assert_eq!(common[0], expected, "n = {n}");
            let (resolved, unified) = (RESOLVE_STEPS.get(), UNIFY_STEPS.get());
            assert!(resolved <= 10 * n, "n = {n}: {resolved} resolutions");
            assert!(unified <= 4 * n, "n = {n}: {unified} unifications");
        }
    }

    /// A chain of parameters that stand for each other is no longer than the parameters: the
    /// walk fails with its name when one is, and resolving a parameter that holds itself ends
    /// with no type.
    #[test]
    #[should_panic(expected = "a chain of parameters")]
    fn walk_should_fail_on_a_chain_that_loops() {
        let mut unifier = Unifier::new(2);
        unifier.stood = vec![Some(param(1)), Some(param(0))];
        unifier.walk(param(0));
    }

    /// A target whose first `n` arguments make a chain of parameters, `T(n-1)` stands for `U`,
    /// `T(n-2)` for `T(n-1)` and so on, and whose other `n` arguments are the first end of the
    /// chain again, unifies with a few steps over the chain for each argument, and not `n` steps
    /// for each of the `n` arguments after it.
    #[test]
    fn unify_should_step_over_a_chain_of_parameters_once() {
        for n in [128_usize, 256] {
            let p = |i: usize| param(u32::try_from(i).expect("n should be small"));
            let mut left: Vec<Type> = (0..n).rev().map(p).collect();
            left.extend(std::iter::repeat_n(p(n - 1), n));
            let right = vec![p(0); 2 * n];
            WALK_STEPS.set(0);
            let common = overlap(&[class(PAIR, &left)], n, &[class(PAIR, &right)], 1);
            assert!(common.is_some(), "n = {n}");
            let walked = WALK_STEPS.get();
            assert!(walked <= 8 * n, "n = {n}: {walked} steps");
        }
    }

    #[test]
    fn resolve_should_find_no_type_for_a_parameter_that_holds_itself() {
        let mut unifier = Unifier::new(2);
        unifier.stood = vec![Some(Type::array(param(1))), Some(Type::array(param(0)))];
        assert_eq!(unifier.resolve(param(0)), None);
        let mut unifier = Unifier::new(2);
        unifier.stood = vec![
            Some(Type::optional(param(1))),
            Some(Type::optional(param(0))),
        ];
        assert_eq!(unifier.resolve(param(0)), None);
    }

    /// Finding the class of a type points every type on the way at the root, so a chain of joins
    /// is walked once and not again by each later find.
    #[test]
    fn class_should_point_every_type_on_the_path_at_the_root() {
        let mut unifier = Unifier::new(0);
        let chain = [Type::I64, Type::F64, Type::U8, Type::array(Type::I64)];
        // Each join puts the root of the first under the second: a chain from the first type.
        for pair in chain.windows(2) {
            assert!(
                !unifier.join(pair[0], pair[1]),
                "{pair:?} should be two classes"
            );
        }
        let root = unifier.class(chain[3]);
        assert_eq!(unifier.class(chain[0]), root);
        for ty in chain {
            let at = unifier.classes[&ty];
            assert!(
                at == root || unifier.parents[at] == root,
                "{ty:?} should point at the root"
            );
        }
        assert!(unifier.join(chain[0], chain[2]), "one class joins itself");
    }

    /// The target of a conformance with parameters binds them from the structure of a type; a
    /// parameter stands for one type; an optional is matched by an optional only.
    #[test]
    fn bind_should_match_the_structure_one_sided() {
        let pair = |a, b| class(PAIR, &[a, b]);
        let binds = |target, params, ty| bind(target, params, ty).map(|args| args.get().to_vec());
        let t = param(0);
        assert_eq!(binds(boxed(t), 1, boxed(Type::I64)), Some(vec![Type::I64]));
        let nested = boxed(boxed(Type::I64));
        assert_eq!(binds(boxed(t), 1, nested), Some(vec![boxed(Type::I64)]));
        assert_eq!(binds(boxed(boxed(t)), 1, nested), Some(vec![Type::I64]));
        // The same parameter twice.
        assert_eq!(
            binds(pair(t, t), 1, pair(Type::I64, Type::I64)),
            Some(vec![Type::I64])
        );
        assert_eq!(binds(pair(t, t), 1, pair(Type::I64, Type::F64)), None);
        // Another class, another structure, and a parameter that stands for nothing.
        assert_eq!(binds(boxed(t), 1, class(PILE, &[Type::I64])), None);
        assert_eq!(binds(boxed(t), 1, Type::I64), None);
        assert_eq!(binds(boxed(Type::I64), 1, boxed(Type::I64)), None);
        // A target with no parameter must be the type.
        assert_eq!(binds(boxed(Type::I64), 0, boxed(Type::I64)), Some(vec![]));
        assert_eq!(binds(boxed(Type::I64), 0, boxed(Type::F64)), None);
        assert_eq!(
            binds(Type::array(t), 1, Type::array(Type::U8)),
            Some(vec![Type::U8])
        );
        assert_eq!(binds(Type::array(t), 1, Type::optional(Type::U8)), None);
        // `T?` must not match a plain `i64`, as an argument converts into it.
        let optional = boxed(Type::optional(t));
        assert_eq!(binds(optional, 1, boxed(Type::I64)), None);
        assert_eq!(
            binds(optional, 1, boxed(Type::optional(Type::I64))),
            Some(vec![Type::I64])
        );
        // Enums match enums by their ids and arguments.
        let tree = |id, arg| Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::intern(&[arg])));
        assert_eq!(
            binds(tree(0, t), 1, tree(0, Type::I64)),
            Some(vec![Type::I64])
        );
        assert_eq!(binds(tree(0, t), 1, tree(1, Type::I64)), None);
        assert_eq!(binds(tree(0, t), 1, boxed(Type::I64)), None);
        // Structs match structs by their ids and arguments.
        assert_eq!(
            binds(structure(0, &[t]), 1, structure(0, &[Type::I64])),
            Some(vec![Type::I64])
        );
        assert_eq!(
            binds(structure(0, &[t]), 1, structure(1, &[Type::I64])),
            None
        );
    }

    /// A target without parameters is found by its exact type and its arguments; one with
    /// parameters, among the targets of its class or enum only.
    #[test]
    fn find_should_read_the_exact_target_and_then_the_generic_targets_of_the_head() {
        let (circle, t) = (class(CIRCLE, &[]), param(0));
        let all = conformances(&[
            (circle, 0, &[]),
            (boxed(t), 1, &[t]),
            (class(PILE, &[t]), 1, &[Type::I64]),
        ]);
        let find = |ty, args: &[Type]| {
            find(&all, InterfaceId(0), ty, TypeArgs::intern(args))
                .map(|(k, bound)| (k, bound.get().to_vec()))
        };
        assert_eq!(find(circle, &[]), Some((0, vec![])));
        assert_eq!(find(circle, &[Type::I64]), None);
        assert_eq!(find(class(CIRCLE + 10, &[]), &[]), None);
        // The conformance of `Box<T>` is `Convert<T>`: its arguments follow the binding.
        assert_eq!(
            find(boxed(Type::I64), &[Type::I64]),
            Some((1, vec![Type::I64]))
        );
        assert_eq!(find(boxed(Type::I64), &[Type::F64]), None);
        assert_eq!(
            find(boxed(boxed(Type::U8)), &[boxed(Type::U8)]),
            Some((1, vec![boxed(Type::U8)]))
        );
        // The targets of `Pile` are not read for a `Box`, and the reverse.
        assert_eq!(
            find(class(PILE, &[Type::F64]), &[Type::I64]),
            Some((2, vec![Type::F64]))
        );
        assert_eq!(find(class(PILE, &[Type::F64]), &[Type::F64]), None);
        // Another interface has none.
        assert!(super::find(&all, InterfaceId(1), circle, TypeArgs::NONE).is_none());
        // A type that is no class or enum has no head.
        assert_eq!(find(Type::I64, &[]), None);
    }

    /// Among conformances of many unrelated targets, a lookup reads the one exact target and the
    /// targets with parameters of its own class or enum: the candidates the index names.
    #[test]
    fn lookups_should_read_only_the_candidates_of_the_index() {
        let (circle, t) = (class(CIRCLE, &[]), param(0));
        let own = [t];
        let mut rows = Vec::new();
        for k in 0..64 {
            rows.push((class(10 + k, &[]), 0, &[][..]));
            rows.push((tree(10 + k, &[t]), 1, &[][..]));
        }
        // After the others, so that a scan of the whole list reads them all.
        rows.push((circle, 0, &[][..]));
        rows.push((boxed(t), 1, &own[..]));
        let all = conformances(&rows);
        let reads = |lookup: &dyn Fn()| {
            CANDIDATES_READ.set(0);
            lookup();
            CANDIDATES_READ.get()
        };
        let find = |ty, args: &[Type]| {
            let found = find(&all, InterfaceId(0), ty, TypeArgs::intern(args));
            assert!(found.is_some(), "{ty:?} should have a conformance");
        };
        let clash = |target, params, args: &[Type]| {
            let found = clash(&all, InterfaceId(0), target, params, TypeArgs::intern(args));
            assert!(found.is_some(), "{target:?} should clash");
        };
        assert_eq!(reads(&|| find(circle, &[])), 1);
        assert_eq!(reads(&|| find(boxed(Type::I64), &[Type::I64])), 1);
        assert_eq!(reads(&|| clash(circle, 0, &[])), 1);
        assert_eq!(reads(&|| clash(boxed(param(0)), 1, &[Type::I64])), 1);
    }

    /// A lookup inspects the candidates of its receiver's class or enum only: `n` classes, or `n`
    /// instantiations of one class, each looked up once, cost `n` candidates and not `n` for each.
    /// The recorded exception, `n` blocks `extend<T> Pair<TagK, T>: Run`, makes a lookup inspect
    /// at most `n`, and no block of another class: the `Box` blocks beside them add none.
    #[test]
    fn lookups_should_inspect_only_the_receivers_head() {
        const N: usize = 200;
        let t = param(0);
        // `Stack`, `Pair` and `Box` are classes 3, 4 and 5; the tags and the classes that conform
        // are numbered above them.
        let (stack, pair, boxed3) = (6, 7, 8);
        let tag = |k: usize| class(1000 + k, &[]);
        let reads = |lookup: &dyn Fn()| {
            CANDIDATES_READ.set(0);
            lookup();
            CANDIDATES_READ.get()
        };
        // `n` classes that conform, and `n` instantiations of `Stack`, each found once.
        let mut rows = Vec::new();
        for k in 0..N {
            rows.push((class(2000 + k, &[]), 0, &[][..]));
            rows.push((class(stack, &[tag(k)]), 0, &[][..]));
        }
        let all = conformances(&rows);
        let found = |ty| assert!(find(&all, InterfaceId(0), ty, TypeArgs::NONE).is_some());
        let total = reads(&|| {
            for k in 0..N {
                found(class(2000 + k, &[]));
                found(class(stack, &[tag(k)]));
            }
        });
        assert!(total <= 2 * N, "{total} candidates for {} lookups", 2 * N);
        // `n` blocks of one class with a parameter: each lookup inspects at most `n`.
        let mut blocks = Vec::new();
        for k in 0..N {
            blocks.push((class(pair, &[tag(k), t]), 1, &[][..]));
        }
        let pairs = conformances(&blocks);
        let mut worst = 0;
        for k in 0..N {
            let ty = class(pair, &[tag(k), Type::I64]);
            let n = reads(&|| {
                assert!(find(&pairs, InterfaceId(0), ty, TypeArgs::NONE).is_some());
            });
            worst = worst.max(n);
        }
        assert!(worst <= N, "{worst} candidates for one lookup");
        // The blocks of another class beside them are no candidates.
        for k in 0..N {
            blocks.push((class(boxed3, &[tag(k), t]), 1, &[][..]));
        }
        let beside = conformances(&blocks);
        for k in 0..N {
            let ty = class(pair, &[tag(k), Type::I64]);
            let with = reads(&|| {
                assert!(find(&beside, InterfaceId(0), ty, TypeArgs::NONE).is_some());
            });
            let without = reads(&|| {
                assert!(find(&pairs, InterfaceId(0), ty, TypeArgs::NONE).is_some());
            });
            assert_eq!(with, without);
        }
    }

    /// `n` conformances of one type without parameters to `Convert<Tag1>` ... `Convert<Tagn>` are
    /// told apart by the index: each insertion and each lookup reads at most one candidate, so
    /// `n` of each cost at most `2n` and not `n²` (the exact index holds the interface arguments).
    #[test]
    fn conformances_of_one_type_to_many_interface_arguments_should_cost_linear_candidates() {
        const N: usize = 256;
        let circle = class(CIRCLE, &[]);
        let tag = |k: usize| TypeArgs::intern(&[class(1000 + k, &[])]);
        let mut all = Conformances::default();
        CANDIDATES_READ.set(0);
        for k in 0..N {
            assert!(clash(&all, InterfaceId(0), circle, 0, tag(k)).is_none());
            all.add(
                InterfaceId(0),
                Conformance {
                    type_params: 0,
                    target: circle,
                    args: tag(k),
                    methods: Vec::new(),
                    assoc: Vec::new(),
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        for k in 0..N {
            assert!(find(&all, InterfaceId(0), circle, tag(k)).is_some());
        }
        let total = CANDIDATES_READ.get();
        assert!(
            total <= 2 * N,
            "{total} candidates for {N} insertions and {N} lookups"
        );
    }

    /// The targets with parameters of an enum are read as those of a class, and a target that
    /// does not bind is skipped.
    #[test]
    fn find_should_skip_a_generic_target_that_does_not_bind() {
        let t = param(0);
        let all = conformances(&[(tree(0, &[t]), 1, &[]), (boxed(Type::optional(t)), 1, &[])]);
        let find = |ty| {
            find(&all, InterfaceId(0), ty, TypeArgs::NONE)
                .map(|(k, bound)| (k, bound.get().to_vec()))
        };
        assert_eq!(find(tree(0, &[Type::I64])), Some((0, vec![Type::I64])));
        assert_eq!(find(tree(1, &[Type::I64])), None);
        assert_eq!(find(boxed(Type::I64)), None);
        assert_eq!(
            find(boxed(Type::optional(Type::I64))),
            Some((1, vec![Type::I64]))
        );
    }

    /// A new conformance meets the recorded ones of its interface that overlap it: the same exact
    /// target, or a target with parameters of its class or enum.
    #[test]
    fn clash_should_find_the_conformance_that_overlaps() {
        let (circle, t, u) = (class(CIRCLE, &[]), param(0), param(0));
        let all = conformances(&[(circle, 0, &[]), (boxed(t), 1, &[t])]);
        let clash = |interface, target, params, args: &[Type]| {
            clash(
                &all,
                InterfaceId(interface),
                target,
                params,
                TypeArgs::intern(args),
            )
        };
        assert_eq!(clash(0, circle, 0, &[]), Some((0, vec![circle])));
        assert_eq!(clash(0, class(CIRCLE + 10, &[]), 0, &[]), None);
        assert_eq!(clash(1, circle, 0, &[]), None);
        assert_eq!(clash(0, circle, 0, &[Type::I64]), None);
        // A block with parameters meets one with parameters at the most general type.
        assert_eq!(
            clash(0, boxed(u), 1, &[Type::I64]),
            Some((1, vec![boxed(Type::I64), Type::I64]))
        );
        assert_eq!(clash(0, boxed(u), 1, &[Type::array(u)]), None);
        // An exact target meets one with parameters.
        assert_eq!(
            clash(0, boxed(Type::I64), 0, &[Type::I64]),
            Some((1, vec![boxed(Type::I64), Type::I64]))
        );
        // A target with parameters meets the exact targets of its class or enum.
        let exact = conformances(&[(boxed(Type::F64), 0, &[Type::F64])]);
        let meets = |target, params, args: &[Type]| {
            super::clash(
                &exact,
                InterfaceId(0),
                target,
                params,
                TypeArgs::intern(args),
            )
        };
        assert_eq!(
            meets(boxed(u), 1, &[Type::F64]),
            Some((0, vec![boxed(Type::F64), Type::F64]))
        );
        assert_eq!(meets(boxed(u), 1, &[Type::I64]), None);
        // Another class has none, and an exact target meets the exact one only if it is the same.
        assert_eq!(meets(class(PILE, &[u]), 1, &[Type::F64]), None);
        assert_eq!(meets(boxed(Type::I64), 0, &[Type::F64]), None);
    }

    /// Interface 0 has one associated type. `Circle` chooses `i64`, `Box<T>` chooses `[T]`,
    /// `Pair<T, U>` chooses the associated type of `U`, and `Pile` chooses none. A class that
    /// lacks the choice (`PILE + 1`), one whose choice names the associated type of `Pile`
    /// (`PILE + 2`) and an enum that chooses `bool` stand beside them.
    fn with_choices() -> Conformances {
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let mut all = Conformances::default();
        let rows = [
            (class(CIRCLE, &[]), 0, vec![Some(Type::I64)]),
            (boxed(param(0)), 1, vec![Some(Type::array(param(0)))]),
            (
                class(PAIR, &[param(0), param(1)]),
                2,
                vec![Some(item(param(1)))],
            ),
            (class(PILE, &[]), 0, vec![None]),
            (class(PILE + 1, &[]), 0, vec![]),
            (class(PILE + 2, &[]), 0, vec![Some(item(class(PILE, &[])))]),
            (tree(0, &[]), 0, vec![Some(Type::BOOL)]),
        ];
        for (target, type_params, assoc) in rows {
            all.add(
                InterfaceId(0),
                Conformance {
                    type_params,
                    target,
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc,
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        all
    }

    /// A type whose associated type has a base that is a class or an enum is the choice of the
    /// base's conformance, with the types that stand for its parameters in it, innermost first; a
    /// base that is a parameter keeps it.
    #[test]
    fn normalize_should_replace_the_associated_type_of_a_known_type_by_its_choice() {
        let all = with_choices();
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let circle = class(CIRCLE, &[]);
        let normalized = |ty| normalize(&all, ty);
        assert_eq!(normalized(item(circle)), Some(Type::I64));
        assert_eq!(
            normalized(item(boxed(Type::STRING))),
            Some(Type::array(Type::STRING))
        );
        // An enum is a base too.
        assert_eq!(normalized(item(tree(0, &[]))), Some(Type::BOOL));
        // Inside an optional, an array and the arguments of a class or an enum, and twice over.
        assert_eq!(
            normalized(Type::optional(Type::array(item(circle)))),
            Some(Type::optional(Type::array(Type::I64)))
        );
        assert_eq!(
            normalized(boxed(item(boxed(Type::U8)))),
            Some(boxed(Type::array(Type::U8)))
        );
        assert_eq!(
            normalized(tree(1, &[item(circle)])),
            Some(tree(1, &[Type::I64]))
        );
        // `Pair<A, B>` chooses the associated type of `B`: a choice that names one.
        let pair = class(PAIR, &[circle, boxed(Type::F64)]);
        assert_eq!(normalized(item(pair)), Some(Type::array(Type::F64)));
        // A parameter's stays, and so does the associated type of one's own associated type.
        let kept = item(item(param(0)));
        assert_eq!(normalized(kept), Some(kept));
        assert_eq!(normalized(boxed(kept)), Some(boxed(kept)));
        // A type without an associated type is itself.
        assert_eq!(normalized(boxed(Type::I64)), Some(boxed(Type::I64)));
    }

    /// A type does not exist when a base has no conformance, the conformance chooses no type or
    /// one that does not exist, or any part of the type is such: nothing is left to use.
    #[test]
    fn normalize_should_give_nothing_for_a_type_that_does_not_exist() {
        let all = with_choices();
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let pile = item(class(PILE, &[]));
        // A class that chooses none, one without the slot, one whose choice names the associated
        // type of a class that chooses none, a class that conforms not, and a type that is no
        // class.
        for base in [
            class(PILE, &[]),
            class(PILE + 1, &[]),
            class(PILE + 2, &[]),
            class(PILE + 3, &[]),
            Type::I64,
        ] {
            assert_eq!(normalize(&all, item(base)), None, "{base:?}");
        }
        // Each place that holds the type fails with it, and so does a base and an argument.
        let circle = class(CIRCLE, &[]);
        let with_args = |args: &[Type]| {
            Type::intern(TypeKind::Assoc(
                circle,
                InterfaceId(0),
                TypeArgs::intern(args),
                0,
            ))
        };
        for ty in [
            Type::array(pile),
            Type::optional(pile),
            boxed(pile),
            tree(1, &[pile]),
            item(pile),
            with_args(&[pile]),
        ] {
            assert_eq!(normalize(&all, ty), None, "{ty:?}");
        }
    }

    /// `Leaf` chooses `Looper<Leaf>`, and `Looper<T>` chooses `T.A.A`: the associated type of
    /// `Looper<Leaf>` needs itself. The walk ends at once, gives no type, and says which choice
    /// closed the loop (the conformance of `Looper`, the second). A chain that ends is no loop.
    #[test]
    fn normalize_should_end_at_an_associated_type_that_needs_itself() {
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let (leaf, looper) = (class(PILE + 20, &[]), |t| class(PILE + 21, &[t]));
        let mut all = Conformances::default();
        let rows = [
            (leaf, 0, vec![Some(looper(leaf))]),
            (looper(param(0)), 1, vec![Some(item(item(param(0))))]),
            (class(PILE + 22, &[]), 0, vec![Some(Type::I64)]),
        ];
        for (target, type_params, assoc) in rows {
            all.add(
                InterfaceId(0),
                Conformance {
                    type_params,
                    target,
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc,
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        let mut loops = Vec::new();
        NORMALIZED.set(0);
        assert_eq!(normalize_noting(&all, item(looper(leaf)), &mut loops), None);
        assert_eq!(
            loops,
            vec![Stuck {
                assoc: item(looper(leaf)),
                interface: InterfaceId(0),
                index: 1,
                k: 0,
                cause: Cause::Loops,
            }]
        );
        assert!(NORMALIZED.get() <= 8, "{} visits", NORMALIZED.get());
        // The associated type of the leaf alone is no loop.
        loops.clear();
        assert_eq!(
            normalize_noting(&all, item(leaf), &mut loops),
            Some(looper(leaf))
        );
        assert_eq!(loops, vec![]);
    }

    /// Interface 0 has one associated type. `Leaf` chooses `i64`, `Wrap<T>` chooses the associated
    /// type of `T` (the second conformance), and `Grow<T>` chooses the associated type of
    /// `Grow<Grow<T>>`, which is never the same type twice (the third). Returns them with the
    /// `item` of a base and `Wrap<..Wrap<Leaf>..>` with `n` wraps.
    fn with_chains() -> (Conformances, impl Fn(Type) -> Type, impl Fn(usize) -> Type) {
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let grow = |t| class(PILE + 31, &[t]);
        let mut all = Conformances::default();
        let rows = [
            (class(PILE + 29, &[]), 0, vec![Some(Type::I64)]),
            (class(PILE + 30, &[param(0)]), 1, vec![Some(item(param(0)))]),
            (grow(param(0)), 1, vec![Some(item(grow(grow(param(0)))))]),
        ];
        for (target, type_params, assoc) in rows {
            all.add(
                InterfaceId(0),
                Conformance {
                    type_params,
                    target,
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc,
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        let wrapped = |n: usize| (0..n).fold(class(PILE + 29, &[]), |t, _| class(PILE + 30, &[t]));
        (all, item, wrapped)
    }

    /// The `n`th associated type in progress that names one more is the first past the limit: a
    /// chain of `CHOICE_DEPTH_LIMIT` such choices ends, and one more does not. The walk gives no
    /// type, says which choice it would not enter (the `Wrap` conformance, the second), and names
    /// the associated type that it began at, which needs the steps, and not the one it stopped at.
    #[test]
    fn normalize_should_stop_a_chain_of_more_choices_than_the_limit() {
        let (all, item, wrapped) = with_chains();
        assert_eq!(
            normalize(&all, item(wrapped(CHOICE_DEPTH_LIMIT))),
            Some(Type::I64)
        );
        let mut stuck = Vec::new();
        let past = item(wrapped(CHOICE_DEPTH_LIMIT + 1));
        assert_eq!(normalize_noting(&all, past, &mut stuck), None);
        assert_eq!(
            stuck,
            vec![Stuck {
                assoc: past,
                interface: InterfaceId(0),
                index: 1,
                k: 0,
                cause: Cause::TooDeep,
            }]
        );
    }

    /// `Grow<T>` chooses the associated type of `Grow<Grow<T>>`: no type comes twice, so no loop
    /// closes, and only the limit ends the walk, after about one visit for each step.
    #[test]
    fn normalize_should_stop_a_chain_whose_types_never_repeat() {
        let (all, item, _) = with_chains();
        let leaf = class(PILE + 29, &[]);
        let mut stuck = Vec::new();
        NORMALIZED.set(0);
        let start = item(class(PILE + 31, &[leaf]));
        assert_eq!(normalize_noting(&all, start, &mut stuck), None);
        let [one] = stuck.as_slice() else {
            panic!("one stop should be noted: {stuck:?}");
        };
        assert_eq!((one.index, one.cause), (2, Cause::TooDeep));
        assert_eq!(one.assoc, start, "the type that the walk began at");
        // Each step walks the associated type, its base and the base's argument.
        let visits = NORMALIZED.get();
        assert!(visits <= 4 * (CHOICE_DEPTH_LIMIT + 2), "{visits} visits");
    }

    /// `t_0` is the associated type of `Circle`, and `t_{i+1}` is `Pair<t_i, t_i>`, so `t_20` has
    /// 21 distinct types and 2^20 paths to its leaf. Each distinct type is normalized once.
    #[test]
    fn normalize_should_visit_each_shared_type_once() {
        let all = with_choices();
        let item = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let circle = class(CIRCLE, &[]);
        let doubled = |leaf, depth| (0..depth).fold(leaf, |t, _| class(PAIR + 10, &[t, t]));
        NORMALIZED.set(0);
        assert_eq!(
            normalize(&all, doubled(item(circle), 20)),
            Some(doubled(Type::I64, 20))
        );
        // The leaf is one associated type and its base, and each level is one type.
        assert!(NORMALIZED.get() <= 2 * 22, "{} visits", NORMALIZED.get());
        // A type without an associated type is not walked at all.
        NORMALIZED.set(0);
        assert_eq!(
            normalize(&all, doubled(Type::I64, 20)),
            Some(doubled(Type::I64, 20))
        );
        assert_eq!(NORMALIZED.get(), 0);
    }

    /// The program with a chain `F0` ... `F{n-1}` that reaches no written method, and `n` enums
    /// `R1` ... `Rn` that each hold `F0` and a `Holder` with a written `eq`. `main` compares each
    /// `Ri` once, and `F0` after them all.
    fn written_program(n: usize) -> String {
        use std::fmt::Write as _;
        let mut src = String::from(
            "struct Holder: Eq {\n    items: [string]\n    fn eq(self, other: Self) -> bool {\n        self.items.len() == other.items.len()\n    }\n}\n",
        );
        for k in 0..n - 1 {
            writeln!(src, "enum F{k} {{\n    A(F{})\n    End\n}}", k + 1)
                .expect("writing to a `String` should succeed");
        }
        writeln!(src, "enum F{} {{\n    End\n}}", n - 1)
            .expect("writing to a `String` should succeed");
        for i in 1..=n {
            writeln!(src, "enum R{i} {{\n    P(F0)\n    Q(Holder)\n}}")
                .expect("writing to a `String` should succeed");
        }
        src += "fn main() {\n    let h = Holder(items: [\"x\"])\n    let f = F0.End\n";
        for i in 1..=n {
            writeln!(src, "    let r{i} = R{i}.Q(h)\n    print(r{i} == r{i})")
                .expect("writing to a `String` should succeed");
        }
        src + "    print(f == f)\n}\n"
    }

    /// The keys `calls_written` listed building the mir of `src`, and the printed mir.
    fn keys_listed(src: &str) -> (usize, String) {
        CALLS_KEYS.set(0);
        let (program, diagnostics) =
            crate::check::check_alone(&crate::parser::parse_ok(src), src, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
        let mir = crate::mir::build(&program);
        (CALLS_KEYS.get(), crate::mir::print(&mir, &program))
    }

    /// Each key is listed once, whichever of the 200 roots asks: a chain that reaches no written
    /// method is read once, not once for each root that comes before it. The keys are `Holder`,
    /// the 200 `F`s and the 200 `R`s: at most 401. A walk that read the false chain again from
    /// each true root would list about 40,000. Every `Ri` reaches the `Holder`, and `F0` does not.
    #[test]
    fn calls_written_should_list_each_key_once() {
        let (keys, printed) = keys_listed(&written_program(200));
        assert_eq!(keys, 402, "keys listed");
        assert_eq!(
            printed.matches(" [calls]").count(),
            200,
            "every `Ri` calls `eq`"
        );
        let main = printed
            .find("fn main(")
            .expect("the mir should hold `main`");
        let last = printed[main..].rfind("==").expect("`main` should compare");
        assert!(
            !printed[main + last..]
                .lines()
                .next()
                .unwrap_or_default()
                .contains("[calls]"),
            "`F0` calls no written method"
        );
    }

    /// The keys listed grow in proportion to the types: 20, 40 and 60 of each, ten times the
    /// smallest chain that listing each root's chain again would show.
    #[test]
    fn calls_written_should_list_keys_in_proportion_to_the_types() {
        let keys = |n| keys_listed(&written_program(n)).0;
        crate::mir::tests::assert_near_linear(keys(20), keys(40), keys(60));
    }

    /// The program `src` checks without an error, and `ask` gets what `holds` reads of it.
    fn deciding<R>(
        src: &str,
        ask: impl FnOnce(&crate::tir::Program, &mut Decide, &Source<'_>) -> R,
    ) -> R {
        let (program, diagnostics) =
            crate::check::check_alone(&crate::parser::parse_ok(src), src, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let move_only_enums: Vec<bool> = program.enums.iter().map(|e| e.move_only).collect();
        let move_only_structs: Vec<bool> = program.structs.iter().map(|s| s.move_only).collect();
        let source = Source {
            conformances: &program.conformances,
            enums: &program.enums,
            structs: &program.structs,
            move_only_enums: move_only_enums.as_slice(),
            move_only_structs: move_only_structs.as_slice(),
            lang: program.lang,
            interfaces: program.interfaces.as_slice(),
        };
        ask(&program, &mut Decide::default(), &source)
    }

    /// The struct named `name` of `program`, as a type with the arguments `args`.
    fn struct_named(program: &crate::tir::Program, name: &str, args: &[Type]) -> Type {
        let at = program.structs.iter().position(|s| s.name == name);
        Type::intern(TypeKind::Struct(
            StructId(at.expect("the program should hold the struct")),
            TypeArgs::intern(args),
        ))
    }

    /// The enum named `name` of `program`, as a type with the arguments `args`.
    fn enum_named(program: &crate::tir::Program, name: &str, args: &[Type]) -> Type {
        let at = program.enums.iter().position(|e| e.name == name);
        Type::intern(TypeKind::Enum(
            EnumId(at.expect("the program should hold the enum")),
            TypeArgs::intern(args),
        ))
    }

    /// An `any I` conforms to `I`, to each interface that `I` inherits, with the arguments of the
    /// interface, and to nothing else: the answer of the checker (`any_conforms`), which `mono`
    /// reads through `holds` for a bound of a written conformance.
    #[test]
    fn holds_should_give_an_any_type_its_interface_and_those_it_inherits() {
        let src = "interface Named {\n    fn name(self) -> string\n}\n\
                   interface Solid: Named {\n    fn volume(self) -> f64\n}\n\
                   interface Sink<T> {\n    fn put(self, x: T) -> i64\n}\n\
                   struct Cube: Solid {\n    fn name(self) -> string { \"c\" }\n    fn volume(self) -> f64 { 1.0 }\n}\n\
                   struct Log: Sink<string> {\n    fn put(self, x: string) -> i64 { 1 }\n}\n\
                   fn main() {\n    let a: any Solid = Cube()\n    let b: any Sink<string> = Log()\n}";
        deciding(src, |program, cx, source| {
            let lang = program.lang;
            let id = |name: &str| {
                InterfaceId(
                    program
                        .interfaces
                        .iter()
                        .position(|i| i.name == name)
                        .unwrap(),
                )
            };
            let any = |name: &str, args: &[Type]| {
                Type::intern(TypeKind::Any(id(name), TypeArgs::intern(args)))
            };
            let mut ask = |ty, interface, args| holds(cx, source, ty, interface, args);
            let solid = any("Solid", &[]);
            assert_eq!(ask(solid, id("Solid"), TypeArgs::NONE), Holds::Generated);
            assert_eq!(ask(solid, id("Named"), TypeArgs::NONE), Holds::Generated);
            assert_eq!(
                ask(solid, id("Sink"), TypeArgs::intern(&[Type::STRING])),
                Holds::No
            );
            assert_eq!(ask(solid, lang.ord, TypeArgs::NONE), Holds::No);
            // The arguments of the interface are part of the answer.
            let sink = any("Sink", &[Type::STRING]);
            let string = TypeArgs::intern(&[Type::STRING]);
            assert_eq!(ask(sink, id("Sink"), string), Holds::Generated);
            assert_eq!(
                ask(sink, id("Sink"), TypeArgs::intern(&[Type::I64])),
                Holds::No
            );
            // An optional or an array of an `any` value is no `any` value.
            assert_eq!(
                ask(Type::optional(solid), id("Named"), TypeArgs::NONE),
                Holds::No
            );
            assert_eq!(
                ask(Type::array(solid), id("Solid"), TypeArgs::NONE),
                Holds::No
            );
        });
    }

    /// The generated rule over concrete types, with a written conformance deciding where it
    /// covers a type: `holds` follows `Checker::conforms` over the ids of the input.
    #[test]
    fn holds_should_follow_the_rule_of_the_checker() {
        let src = "struct Circle: Eq {\n    r: i64\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n}\n\
                   enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}\n\
                   enum Mine {\n    C(Circle)\n}\n\
                   struct Pair<T> {\n    v: T\n}\nextend<T: Ord> Pair<T>: Eq {\n    fn eq(self, other: Self) -> bool { true }\n}\n\
                   enum Outer<T> {\n    P(Pair<T>)\n}\n\
                   interface Tag {}\nstruct Tagged: Tag {}\n\
                   struct Label<T> {\n    v: T\n}\nextend<T: Tag> Label<T>: Eq {\n    fn eq(self, other: Self) -> bool { false }\n}\n\
                   fn main() {}";
        deciding(src, |program, cx, source| {
            let lang = program.lang;
            let mut ask = |ty, interface| holds(cx, source, ty, interface, TypeArgs::NONE);
            let circle = struct_named(program, "Circle", &[]);
            // Scalars and the parts of a type.
            assert_eq!(ask(Type::I64, lang.eq), Holds::Generated);
            assert_eq!(ask(Type::BOOL, lang.ord), Holds::No);
            assert_eq!(ask(Type::array(Type::I64), lang.eq), Holds::Generated);
            assert_eq!(ask(Type::optional(Type::STRING), lang.eq), Holds::Generated);
            assert_eq!(ask(Type::array(Type::I64), lang.ord), Holds::No);
            // A written conformance is named by the type's record.
            assert!(matches!(ask(circle, lang.eq), Holds::Written(..)));
            assert_eq!(ask(Type::array(circle), lang.eq), Holds::Generated);
            // An enum holds when its payloads do, itself included.
            assert_eq!(
                ask(enum_named(program, "Expr", &[]), lang.eq),
                Holds::Generated
            );
            assert_eq!(
                ask(enum_named(program, "Mine", &[]), lang.eq),
                Holds::Generated
            );
            // A written record whose bound fails decides: no fallback to the generated rule.
            let pair = struct_named(program, "Pair", &[Type::BOOL]);
            assert_eq!(ask(pair, lang.eq), Holds::No);
            let outer = enum_named(program, "Outer", &[Type::BOOL]);
            assert_eq!(ask(outer, lang.eq), Holds::No);
            let good = struct_named(program, "Pair", &[Type::I64]);
            assert!(matches!(ask(good, lang.eq), Holds::Written(..)));
            // A bound that names a user interface sees the record of the type that has it.
            let tagged = struct_named(program, "Tagged", &[]);
            let label = struct_named(program, "Label", &[tagged]);
            assert!(matches!(ask(label, lang.eq), Holds::Written(..)));
            assert_eq!(
                ask(struct_named(program, "Label", &[Type::I64]), lang.eq),
                Holds::No
            );
            // `Display` holds for everything but `never`.
            assert_eq!(ask(Type::I64, lang.display), Holds::Generated);
            assert_eq!(ask(Type::UNIT, lang.display), Holds::Generated);
            assert_eq!(ask(Type::NEVER, lang.display), Holds::No);
        });
    }

    /// `parts` lists the element of an array, the contents of an optional, and each payload type
    /// of an enum. It gives nothing for other types.
    #[test]
    fn parts_should_list_what_a_type_holds() {
        let src = "enum Two<T> {\n    A(T, [T])\n    B\n}\nfn main() {}";
        deciding(src, |program, _, source| {
            let parts = |ty| {
                let mut out = Vec::new();
                parts(
                    source.conformances,
                    (source.enums, &NO_STRUCTS),
                    ty,
                    &mut |part| {
                        out.push(part);
                    },
                );
                out
            };
            assert_eq!(parts(Type::array(Type::I64)), [Type::I64]);
            assert_eq!(parts(Type::optional(Type::STRING)), [Type::STRING]);
            let two = enum_named(program, "Two", &[Type::CHAR]);
            assert_eq!(parts(two), [Type::CHAR, Type::array(Type::CHAR)]);
            assert_eq!(parts(Type::I64), Vec::<Type>::new());
        });
    }

    /// A bound with interface arguments names them in terms of the block's parameters, and the
    /// arguments are substituted before the bound is asked: `Two<A, B>` has `Eq` when `A` has
    /// `Tag<B>`.
    #[test]
    fn holds_should_substitute_the_arguments_of_a_bound() {
        let src = "interface Tag<X> {}\nstruct Two<A, B> {\n    a: A\n    b: B\n}\n\
                   extend<A: Tag<B>, B> Two<A, B>: Eq {\n    fn eq(self, other: Self) -> bool { true }\n}\n\
                   struct K {}\nextend K: Tag<[i64]> {}\nfn main() {}";
        deciding(src, |program, cx, source| {
            let eq = program.lang.eq;
            let k = struct_named(program, "K", &[]);
            let mut ask = |args: &[Type]| {
                let two = struct_named(program, "Two", args);
                holds(cx, source, two, eq, TypeArgs::NONE)
            };
            assert!(matches!(
                ask(&[k, Type::array(Type::I64)]),
                Holds::Written(..)
            ));
            assert_eq!(ask(&[k, Type::I64]), Holds::No);
        });
    }

    /// A type that is no class or enum, and a payload or a bound that has no associated type
    /// choice, are poison for `holds`: it skips them and never panics.
    #[test]
    fn holds_should_skip_what_has_no_choice_and_refuse_a_parameter() {
        let interface = InterfaceId(1);
        let lang = LangInterfaces {
            display: InterfaceId(0),
            eq: interface,
            ord: InterfaceId(2),
            no_copy: InterfaceId(3),
            iterator: InterfaceId(4),
            iterable: InterfaceId(5),
            error: InterfaceId(6),
            convert: InterfaceId(7),
            range: StructId(0),
        };
        // `enum E { A(S.Item) }` where nothing chooses the `Item` of the struct `S`.
        let s = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
        let item = Type::intern(TypeKind::Assoc(s, InterfaceId(4), TypeArgs::NONE, 0));
        let mut conformances = Conformances::default();
        // A record of `Eq` for the struct `S` whose bound names the same missing choice.
        conformances.add(
            interface,
            Conformance {
                type_params: 1,
                target: Type::intern(TypeKind::Struct(
                    StructId(1),
                    TypeArgs::intern(&[Type::intern(TypeKind::Param(Symbol::intern("T"), 0))]),
                )),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: Vec::new(),
                bounds: vec![vec![crate::tir::ParamBound {
                    interface: InterfaceId(5),
                    args: TypeArgs::intern(&[item]),
                    bindings: Vec::new(),
                }]],
                no_copy: Vec::new(),
            },
        );
        let payloads: Vec<Vec<Type>> = vec![vec![item]];
        let fields: Vec<Vec<Type>> = vec![vec![item, Type::I64]];
        let source = Source {
            conformances: &conformances,
            enums: &payloads,
            structs: &fields,
            move_only_enums: &[],
            move_only_structs: &[],
            lang,
            interfaces: &[],
        };
        let mut cx = Decide::default();
        let enum_type = Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE));
        // One collector for the calls: the array has a part; the payload and the field have none.
        let mut listed = Vec::new();
        let mut collect = |part| listed.push(part);
        let holders: (&dyn Payloads, &dyn StructFields) = (&payloads, &fields);
        parts(&conformances, holders, Type::array(Type::I64), &mut collect);
        parts(&conformances, holders, enum_type, &mut collect);
        parts(&conformances, holders, s, &mut collect);
        assert_eq!(
            listed,
            [Type::I64, Type::I64],
            "a payload or a field with no choice has no part"
        );
        assert_eq!(
            holds(&mut cx, &source, enum_type, interface, TypeArgs::NONE),
            Holds::Generated
        );
        let boxed = Type::intern(TypeKind::Struct(
            StructId(1),
            TypeArgs::intern(&[Type::I64]),
        ));
        assert!(matches!(
            holds(&mut cx, &source, boxed, interface, TypeArgs::NONE),
            Holds::Written(..)
        ));
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        assert_eq!(
            holds(&mut cx, &source, param, interface, TypeArgs::NONE),
            Holds::No
        );
    }

    /// The program of `src` as `mono` instantiates it, with an empty `main` added.
    fn instantiated(src: &str) -> crate::tir::Program {
        let src = format!("{src}\nfn main() {{}}");
        let (program, diagnostics) =
            crate::check::check_alone(&crate::parser::parse_ok(&src), &src, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"))
    }

    /// The type of the enum or struct `name` of `program`, which takes no type argument.
    fn named(program: &crate::tir::Program, name: &str) -> Type {
        if let Some(id) = program.enums.iter().position(|e| e.name == name) {
            return tree(id, &[]);
        }
        let id = (program.structs.iter())
            .position(|s| s.name == name)
            .unwrap_or_else(|| panic!("no type {name}"));
        Type::intern(TypeKind::Struct(StructId(id), TypeArgs::NONE))
    }

    /// `calls_written` for `Display` of `ty`.
    fn calls_display(program: &crate::tir::Program, ty: Type) -> bool {
        calls_written(
            &program.conformances,
            (&program.enums, &program.structs),
            ty,
            program.lang.display,
            &mut Written::default(),
        )
    }

    /// The `to_string` of `Leaf` is written. A struct runs one only through a field: a `Leaf`,
    /// or a struct or optional that holds one.
    #[test]
    fn calls_written_should_follow_the_fields_of_a_struct() {
        let program = instantiated(
            "struct Leaf {\n    v: i64\n}\nextend Leaf: Display {\n    fn to_string(self) -> string {\n        \"leaf\"\n    }\n}\nstruct Plain {\n    n: i64\n    xs: [string]\n}\nstruct Wrap {\n    leaf: Leaf\n}\nstruct Deep {\n    w: Wrap?\n}\nstruct Empty {}",
        );
        for (row, name, print) in [
            ("a struct of scalars and strings", "Plain", false),
            ("a struct with no field", "Empty", false),
            ("a struct that holds a written one", "Wrap", true),
            ("a struct that holds one deeper", "Deep", true),
        ] {
            let ty = named(&program, name);
            assert_eq!(calls_display(&program, ty), print, "{row}");
        }
    }

    #[test]
    fn normalize_should_reject_unmatched_open_infer_base_unless_keep_infer() {
        // GIVEN a specialized conformance `Wrap<i64>: Has` and an open `Wrap<?infer>.Item`
        let mut all = Conformances::default();
        let wrap_i64 = structure(0, &[Type::I64]);
        all.add(
            InterfaceId(0),
            Conformance {
                type_params: 0,
                target: wrap_i64,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let open_infer = crate::check::test_infer_type(0);
        let wrap_open_item = Type::intern(TypeKind::Assoc(
            structure(0, &[open_infer]),
            InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));

        // WHEN `normalize` and `normalize_open_noting` resolve `Wrap<?infer>.Item`
        // THEN `normalize` returns `None`, while `normalize_open_noting` keeps it
        assert_eq!(normalize(&all, wrap_open_item), None);
        let mut stuck = Vec::new();
        assert_eq!(
            normalize_open_noting(&all, wrap_open_item, &mut stuck),
            Some(wrap_open_item)
        );
        assert_eq!(stuck, Vec::new());
    }

    #[test]
    fn normalize_open_noting_should_return_none_for_non_conforming_concrete_struct() {
        // GIVEN an empty conformance map and concrete `NoHas.Item`
        let all = Conformances::default();
        let no_has_item = Type::intern(TypeKind::Assoc(
            structure(99, &[]),
            InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let mut stuck = Vec::new();

        // WHEN `normalize_open_noting` walks `NoHas.Item`
        // THEN it returns `None` instead of keeping an unnormalized concrete `Assoc`
        assert_eq!(normalize_open_noting(&all, no_has_item, &mut stuck), None);
    }

    #[test]
    fn normalize_open_noting_should_keep_assoc_with_concrete_base_and_open_interface_arg() {
        // GIVEN a conformance `A: Has<i64>` and an `Assoc` with concrete base `A` and open arg `?n`
        let mut all = Conformances::default();
        let concrete_a = structure(0, &[]);
        all.add(
            InterfaceId(0),
            Conformance {
                type_params: 0,
                target: concrete_a,
                args: TypeArgs::intern(&[Type::I64]),
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let open_infer = crate::check::test_infer_type(0);
        let assoc = Type::intern(TypeKind::Assoc(
            concrete_a,
            InterfaceId(0),
            TypeArgs::intern(&[open_infer]),
            0,
        ));
        let mut stuck = Vec::new();

        // WHEN `normalize_open_noting` and `normalize_failing` walk `Assoc(A, Has, [?n], 0)`
        // THEN `normalize_open_noting` keeps it and `normalize_failing` returns `None`
        assert_eq!(normalize_open_noting(&all, assoc, &mut stuck), Some(assoc));
        assert_eq!(stuck, Vec::new());
        assert_eq!(normalize_failing(&all, assoc, None, &mut stuck), None);
        assert_eq!(stuck, Vec::new());
    }

    #[test]
    fn normalize_open_noting_should_keep_builtin_base_assoc_with_open_interface_arg() {
        // GIVEN an empty conformance map and `Assoc` types on built-in `i64`
        let all = Conformances::default();
        let open_infer = crate::check::test_infer_type(0);
        let open_assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            InterfaceId(0),
            TypeArgs::intern(&[open_infer]),
            0,
        ));
        let closed_assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            InterfaceId(0),
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        let mut stuck = Vec::new();

        // WHEN `normalize_open_noting` walks both associated types
        // THEN it keeps the open one and returns `None` for the closed one
        assert_eq!(
            normalize_open_noting(&all, open_assoc, &mut stuck),
            Some(open_assoc)
        );
        assert_eq!(stuck, Vec::new());
        assert_eq!(normalize_open_noting(&all, closed_assoc, &mut stuck), None);
        assert_eq!(stuck, Vec::new());
    }

    #[test]
    fn normalize_should_keep_assoc_with_concrete_base_and_param_interface_arg() {
        // GIVEN a conformance `A: Has<i64>` and `Assoc` nodes with a `Param` interface argument
        let mut all = Conformances::default();
        let concrete_a = structure(0, &[]);
        all.add(
            InterfaceId(0),
            Conformance {
                type_params: 0,
                target: concrete_a,
                args: TypeArgs::intern(&[Type::I64]),
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));
        let with_param = Type::intern(TypeKind::Assoc(
            concrete_a,
            InterfaceId(0),
            TypeArgs::intern(&[param_u]),
            0,
        ));
        let builtin_with_param = Type::intern(TypeKind::Assoc(
            Type::I64,
            InterfaceId(0),
            TypeArgs::intern(&[param_u]),
            0,
        ));

        // WHEN `normalize` walks both associated types
        // THEN it keeps the nominal base and returns `None` for the built-in base
        assert_eq!(normalize(&all, with_param), Some(with_param));
        assert_eq!(normalize(&all, builtin_with_param), None);
    }

    #[test]
    fn overlap_should_handle_shared_structural_pairs_and_normalizer_failed_fallback() {
        // GIVEN two generic patterns that unify the same structural array and struct pairs twice
        let t = param(0);
        let u = param(0);
        let arr_t = Type::array(t);
        let arr_u = Type::array(u);
        let box_t = structure(1, &[t]);
        let box_u = structure(1, &[u]);
        let pair_arr_l = structure(0, &[arr_t, arr_t]);
        let pair_arr_r = structure(0, &[arr_u, arr_u]);
        let pair_box_l = structure(0, &[box_t, box_t]);
        let pair_box_r = structure(0, &[box_u, box_u]);

        // WHEN `overlap` unifies them
        // THEN each shared structural pair merges once and produces a unified overlap
        assert!(overlap(&[pair_arr_l], 1, &[pair_arr_r], 1).is_some());
        assert!(overlap(&[pair_box_l], 1, &[pair_box_r], 1).is_some());

        // AND `normalize_failing` substitutes `failed` only when the stuck assoc holds no hole
        let all = Conformances::default();
        let closed_assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), types::HOLE_INDEX));
        let hole_assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            InterfaceId(0),
            TypeArgs::intern(&[hole]),
            0,
        ));
        let mut stuck = Vec::new();
        assert_eq!(normalize(&all, Type::I64), Some(Type::I64));
        assert_eq!(
            normalize_failing(&all, closed_assoc, Some(Type::UNIT), &mut stuck),
            Some(Type::UNIT)
        );
        assert_eq!(
            normalize_failing(&all, hole_assoc, Some(Type::UNIT), &mut stuck),
            None
        );
        assert_eq!(
            normalize_open_noting(&all, Type::I64, &mut stuck),
            Some(Type::I64)
        );

        // AND `interface_closure` stops once it reaches `limit`
        let closure = interface_closure(
            |id| match id.0 {
                0 => vec![(InterfaceId(1), TypeArgs::NONE)],
                _ => vec![],
            },
            (InterfaceId(0), TypeArgs::NONE),
            Type::I64,
            1,
            || {},
        );
        assert_eq!(closure.len(), 1);

        // AND `find` skips an exact conformance whose type arguments differ
        let concrete_s = structure(0, &[]);
        let mut with_exact = Conformances::default();
        with_exact.add(
            InterfaceId(0),
            Conformance {
                type_params: 0,
                target: concrete_s,
                args: TypeArgs::intern(&[Type::I64]),
                methods: Vec::new(),
                assoc: Vec::new(),
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert!(
            find(
                &with_exact,
                InterfaceId(0),
                concrete_s,
                TypeArgs::intern(&[Type::STRING]),
            )
            .is_none()
        );
    }

    #[test]
    fn normalize_with_should_use_custom_conformance_selector() {
        let mut all = Conformances::default();
        let iface = InterfaceId(0);
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let wrap = |a, b| structure(0, &[a, b]);
        let c_idx = all.add(
            iface,
            Conformance {
                type_params: 1,
                target: wrap(Type::I64, p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let k = crate::check::test_infer_type(1);
        let y = crate::check::test_infer_type(2);
        let assoc = Type::intern(TypeKind::Assoc(wrap(k, y), iface, TypeArgs::NONE, 0));
        let mut stuck = Vec::new();
        assert_eq!(
            normalize_with(&all, Type::U8, false, &mut |_, _, _| None, &mut stuck),
            Some(Type::U8)
        );
        assert_eq!(
            normalize_with(&all, assoc, true, &mut |_, _, _| None, &mut stuck),
            Some(assoc)
        );
        assert_eq!(
            normalize_with(&all, assoc, false, &mut |_, _, _| None, &mut stuck),
            None
        );
        assert_eq!(
            normalize_with(
                &all,
                assoc,
                false,
                &mut |_, _, _| Some((c_idx, TypeArgs::intern(&[y]))),
                &mut stuck
            ),
            Some(y)
        );
    }

    fn deep_layers(mut ty: Type, levels: usize) -> Type {
        for i in 0..levels {
            ty = match i % 3 {
                0 => Type::optional(ty),
                1 => Type::array(ty),
                _ => boxed(ty),
            };
        }
        ty
    }

    #[test]
    fn normalize_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `Normalizer::walk`, 231 levels abort on this stack and 230
        // pass. 2,500 levels give about 10.8 times the abort depth.
        let levels = 2_500;
        let mut all = Conformances::default();
        all.add(
            InterfaceId(0),
            Conformance {
                type_params: 0,
                target: class(CIRCLE, &[]),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let assoc = Type::intern(TypeKind::Assoc(
            class(CIRCLE, &[]),
            InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let ty = deep_layers(assoc, levels);
        let want = deep_layers(Type::I64, levels);
        let got = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || normalize(&all, ty))
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(got, Some(want));
    }

    #[test]
    fn normalize_assoc_chain_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `Normalizer::walk`, 324 nested `Assoc` levels abort and 323
        // pass. 3,500 levels give about 10.8 times the abort depth.
        let levels = 3_500;
        let mut ty = param(0);
        for _ in 0..levels {
            ty = Type::intern(TypeKind::Assoc(ty, InterfaceId(0), TypeArgs::NONE, 0));
        }
        let got = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || normalize(&Conformances::default(), ty))
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(got, Some(ty));
    }

    #[test]
    fn bind_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `matches`, 2,196 levels abort on this stack and 2,195 pass.
        // 25,000 levels give about 11.4 times the abort depth.
        let levels = 25_000;
        let pattern = deep_layers(param(0), levels);
        let ty = deep_layers(Type::I64, levels);
        let got = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || bind(pattern, 1, ty))
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(got, Some(TypeArgs::intern(&[Type::I64])));
    }

    #[test]
    fn overlap_unify_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `Unifier::unify`, 2,736 levels abort on this stack and 2,735
        // pass. 30,000 levels give about 11.0 times the abort depth.
        let levels = 30_000;
        let left = deep_layers(Type::I64, levels);
        let right = deep_layers(Type::STRING, levels);
        let got = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || overlap(&[left], 0, &[right], 0))
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(got, None);
    }

    #[test]
    fn overlap_resolve_should_follow_a_deep_type_on_a_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack` in `Unifier::resolve`, 377 levels abort on this stack and 376
        // pass. 4,000 levels give about 10.6 times the abort depth.
        let levels = 4_000;
        let deep_p0 = deep_layers(param(0), levels);
        let want = deep_layers(Type::I64, levels);
        let got = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || overlap(&[param(0), Type::I64], 1, &[deep_p0, param(0)], 1))
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(got, Some(vec![want, Type::I64]));
    }

    #[test]
    fn spend_budget_and_bind_budgeted_should_enforce_exact_boundaries() {
        assert_eq!(spend_budget(&mut None, 100), Ok(()));
        let mut exact = 5usize;
        assert_eq!(spend_budget(&mut Some(&mut exact), 5), Ok(()));
        assert_eq!(exact, 0);
        let mut short = 4usize;
        assert_eq!(spend_budget(&mut Some(&mut short), 5), Err(BudgetExhausted));
        assert_eq!(short, 0);

        let pat = class(PILE, &[param(0), param(1), param(2), param(3)]);
        let arg = class(PILE, &[Type::I64; 4]);
        for (row, start, want_steps) in [
            ("params_short", 3usize, 0usize),
            ("root_match_short", 4, 0),
            ("matches_all_short", 5, 1),
            ("first_elem_short", 9, 1),
        ] {
            MATCH_STEPS.set(0);
            let mut rem = start;
            assert_eq!(
                bind_budgeted(pat, 4, arg, &mut Some(&mut rem)),
                Err(BudgetExhausted),
                "row `{row}` should stop on budget"
            );
            assert_eq!(rem, 0, "row `{row}` should drain budget");
            assert_eq!(MATCH_STEPS.get(), want_steps, "row `{row}` match steps");
        }
        MATCH_STEPS.set(0);
        let mut rem = 13;
        assert_eq!(
            bind_budgeted(pat, 4, arg, &mut Some(&mut rem)),
            Ok(Some(TypeArgs::intern(&[Type::I64; 4]))),
        );
        assert_eq!(rem, 0);
        assert_eq!(MATCH_STEPS.get(), 5);
    }

    #[test]
    fn find_with_budget_should_stop_on_exact_generic_and_args_budget() {
        let exact_all = conformances(&[(boxed(Type::I64), 0, &[])]);
        CANDIDATES_READ.set(0);
        let mut rem = 0;
        assert_eq!(
            find_with_budget(
                &exact_all,
                InterfaceId(0),
                boxed(Type::I64),
                TypeArgs::NONE,
                |_| true,
                &mut Some(&mut rem),
            ),
            Err(BudgetExhausted),
        );
        assert_eq!(CANDIDATES_READ.get(), 0);
        let mut rem = 1;
        assert_eq!(
            find_with_budget(
                &exact_all,
                InterfaceId(0),
                boxed(Type::I64),
                TypeArgs::NONE,
                |_| true,
                &mut Some(&mut rem),
            ),
            Ok(Some((0, TypeArgs::NONE))),
        );
        assert_eq!(rem, 0);

        let gen_args = TypeArgs::intern(&[Type::I64, Type::I64, Type::I64]);
        let gen_all = conformances(&[(boxed(param(0)), 1, &[param(0), param(0), param(0)])]);
        let mut rem = 0;
        assert_eq!(
            find_with_budget(
                &gen_all,
                InterfaceId(0),
                boxed(Type::I64),
                gen_args,
                |_| true,
                &mut Some(&mut rem),
            ),
            Err(BudgetExhausted),
        );
        // 1 candidate + 4 bind steps + 3 arg slots + 1 param = 9.
        let mut rem = 8;
        assert_eq!(
            find_with_budget(
                &gen_all,
                InterfaceId(0),
                boxed(Type::I64),
                gen_args,
                |_| true,
                &mut Some(&mut rem),
            ),
            Err(BudgetExhausted),
        );
        assert_eq!(rem, 0);
        let mut rem = 9;
        assert_eq!(
            find_with_budget(
                &gen_all,
                InterfaceId(0),
                boxed(Type::I64),
                gen_args,
                |_| true,
                &mut Some(&mut rem),
            ),
            Ok(Some((0, TypeArgs::intern(&[Type::I64])))),
        );
        assert_eq!(rem, 0);

        // 1 candidate + 4 bind + 1 outer slot + 1 `Wide` + 10 wide slots + 1 param = 18.
        let wide_pat = class(PILE, &[param(0); 10]);
        let wide_arg = class(PILE, &[Type::I64; 10]);
        let wide_all = conformances(&[(boxed(param(0)), 1, &[wide_pat])]);
        let mut rem = 17;
        assert_eq!(
            find_with_budget(
                &wide_all,
                InterfaceId(0),
                boxed(Type::I64),
                TypeArgs::intern(&[wide_arg]),
                |_| true,
                &mut Some(&mut rem),
            ),
            Err(BudgetExhausted),
        );
        assert_eq!(rem, 0);
        let mut rem = 18;
        assert_eq!(
            find_with_budget(
                &wide_all,
                InterfaceId(0),
                boxed(Type::I64),
                TypeArgs::intern(&[wide_arg]),
                |_| true,
                &mut Some(&mut rem),
            ),
            Ok(Some((0, TypeArgs::intern(&[Type::I64])))),
        );
        assert_eq!(rem, 0);
    }

    #[test]
    fn normalize_budgeted_should_stop_on_walk_memo_all_and_choice() {
        let iface = InterfaceId(0);
        let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let mut all = Conformances::default();
        all.add(
            iface,
            Conformance {
                type_params: 0,
                target: boxed(Type::I64),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::BOOL)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        all.add(
            iface,
            Conformance {
                type_params: 4,
                target: class(PILE, &[param(0), param(1), param(2), param(3)]),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(param(0))],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );

        let mut stuck = Vec::new();
        let mut zero = 0;
        assert_eq!(
            normalize_open_budgeted(&all, Type::I64, &mut stuck, &mut Some(&mut zero)),
            Ok(Some(Type::I64)),
        );
        assert_eq!(
            normalize_failing_budgeted(&all, Type::I64, None, &mut stuck, &mut Some(&mut zero)),
            Ok(Some(Type::I64)),
        );

        let box_item = assoc(boxed(Type::I64));
        let mut zero = 0;
        assert_eq!(
            normalize_failing_budgeted(&all, box_item, None, &mut stuck, &mut Some(&mut zero)),
            Err(BudgetExhausted),
        );

        // `Pair<a, a>` costs walk(Pair)=1, all(2)=2, walk(a)=1 + exact(1), memo hit walk(a)=1.
        let dup = class(PAIR, &[box_item, box_item]);
        NORMALIZED.set(0);
        let mut rem = 5;
        assert_eq!(
            normalize_failing_budgeted(&all, dup, None, &mut stuck, &mut Some(&mut rem)),
            Err(BudgetExhausted),
        );
        assert_eq!(rem, 0);
        assert_eq!(NORMALIZED.get(), 2);
        let mut rem = 6;
        assert_eq!(
            normalize_failing_budgeted(&all, dup, None, &mut stuck, &mut Some(&mut rem)),
            Ok(Some(class(PAIR, &[Type::BOOL, Type::BOOL]))),
        );
        assert_eq!(rem, 0);

        // `Normalizer::all` charges 5 before walking any argument.
        let wide = class(
            PILE,
            &[box_item, Type::I64, Type::I64, Type::I64, Type::I64],
        );
        NORMALIZED.set(0);
        let mut rem = 5;
        assert_eq!(
            normalize_failing_budgeted(&all, wide, None, &mut stuck, &mut Some(&mut rem)),
            Err(BudgetExhausted),
        );
        assert_eq!(NORMALIZED.get(), 1);

        // `Normalizer::choice` charges 1 for `param(0)` after walk(1) + cand(1) + bind(13) = 15.
        let closed_pile = assoc(class(PILE, &[Type::I64; 4]));
        let mut rem = 15;
        assert_eq!(
            normalize_failing_budgeted(&all, closed_pile, None, &mut stuck, &mut Some(&mut rem)),
            Err(BudgetExhausted),
        );
        assert_eq!(rem, 0);
        let mut rem = 16;
        assert_eq!(
            normalize_failing_budgeted(&all, closed_pile, None, &mut stuck, &mut Some(&mut rem)),
            Ok(Some(Type::I64)),
        );
        assert_eq!(rem, 0);

        let infer0 = Type::intern(TypeKind::Infer(types::InferId(0)));
        let open_pile = assoc(class(PILE, &[infer0, Type::I64, Type::I64, Type::I64]));
        let mut rem = 15;
        assert_eq!(
            normalize_open_budgeted(&all, open_pile, &mut stuck, &mut Some(&mut rem)),
            Err(BudgetExhausted),
        );
        assert_eq!(rem, 0);
        let mut rem = 16;
        assert_eq!(
            normalize_open_budgeted(&all, open_pile, &mut stuck, &mut Some(&mut rem)),
            Ok(Some(infer0)),
        );
        assert_eq!(rem, 0);
    }

    #[test]
    fn normalize_budgeted_should_charge_wide_chosen_substitution() {
        // Wide 1-param `chosen`: walk(1) + cand(1) + bind(4) + subst(1 + 10 + 1) = 18.
        let wide_iface = InterfaceId(1);
        let mut wide_all = Conformances::default();
        wide_all.add(
            wide_iface,
            Conformance {
                type_params: 1,
                target: boxed(param(0)),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(class(PILE, &[param(0); 10]))],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let wide_assoc = Type::intern(TypeKind::Assoc(
            boxed(Type::U8),
            wide_iface,
            TypeArgs::NONE,
            0,
        ));
        let mut stuck = Vec::new();
        let mut rem = 17;
        assert_eq!(
            normalize_failing_budgeted(
                &wide_all,
                wide_assoc,
                None,
                &mut stuck,
                &mut Some(&mut rem)
            ),
            Err(BudgetExhausted),
        );
        assert_eq!(rem, 0);
        let mut rem = 18;
        assert_eq!(
            normalize_failing_budgeted(
                &wide_all,
                wide_assoc,
                None,
                &mut stuck,
                &mut Some(&mut rem)
            ),
            Ok(Some(class(PILE, &[Type::U8; 10]))),
        );
        assert_eq!(rem, 0);
    }

    #[test]
    fn normalize_budgeted_should_propagate_exhaustion_through_compound_types() {
        let iface = InterfaceId(0);
        let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let all = Conformances::default();
        let box_item = assoc(boxed(Type::I64));
        let mut stuck = Vec::new();
        for ty in [
            Type::array(box_item),
            Type::optional(box_item),
            class(BOX, &[box_item]),
            structure(0, &[box_item]),
            tree(0, &[box_item]),
            Type::intern(TypeKind::Any(iface, TypeArgs::intern(&[box_item]))),
            assoc(box_item),
            Type::intern(TypeKind::Assoc(
                boxed(Type::I64),
                iface,
                TypeArgs::intern(&[box_item]),
                0,
            )),
        ] {
            let mut rem = 1;
            assert_eq!(
                normalize_failing_budgeted(&all, ty, None, &mut stuck, &mut Some(&mut rem)),
                Err(BudgetExhausted),
            );
            assert_eq!(rem, 0);
        }
    }

    #[test]
    fn function_types_should_normalize_match_resolve_and_unify() {
        // GIVEN function types containing associated types and type parameters
        let iface = InterfaceId(0);
        let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let box_item = assoc(boxed(Type::I64));
        let fn_with_assoc = Type::function(&[box_item], Type::I64, &[crate::ast::ParamMode::Plain]);
        let fn_ret_assoc = Type::function(&[Type::I64], box_item, &[crate::ast::ParamMode::Plain]);
        let all = Conformances::default();
        let mut stuck = Vec::new();
        // WHEN normalized with an exhausted budget, matched, resolved, and unified
        let mut rem = 1;
        assert_eq!(
            normalize_failing_budgeted(&all, fn_with_assoc, None, &mut stuck, &mut Some(&mut rem)),
            Err(BudgetExhausted),
        );
        assert_eq!(
            normalize_failing_budgeted(&all, fn_ret_assoc, None, &mut stuck, &mut Some(&mut rem)),
            Err(BudgetExhausted),
        );
        let p0 = param(0);
        let pat = Type::function(&[p0], p0, &[crate::ast::ParamMode::Plain]);
        let val = Type::function(&[Type::I64], Type::I64, &[crate::ast::ParamMode::Plain]);
        let bad = Type::function(&[Type::I64], Type::BOOL, &[crate::ast::ParamMode::Plain]);
        let mut slots = [None; 1];
        let mut budget = 16;
        assert!(
            matches_budgeted(pat, val, &mut slots, &mut Some(&mut budget))
                .unwrap()
                .is_some()
        );
        let mut slots2 = [None; 1];
        assert!(
            matches_budgeted(pat, bad, &mut slots2, &mut Some(&mut budget))
                .unwrap()
                .is_none()
        );
        let mut u = Unifier::new(1);
        assert!(u.unify(pat, val));
        let resolved = u.resolve(pat);
        assert_eq!(resolved, Some(val));
        let mut u2 = Unifier::new(1);
        assert!(!u2.unify(pat, bad));
        let mut u3 = Unifier::new(0);
        let fn_mut = Type::function(&[Type::I64], Type::I64, &[crate::ast::ParamMode::Mut]);
        assert!(!u3.unify(val, fn_mut));
    }

    #[test]
    fn normalize_noting_memo_should_reuse_valid_and_failing_dags_without_poisoning_loops() {
        let iface = InterfaceId(0);
        let item = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let (good, bad) = (class(CIRCLE, &[]), class(PILE + 30, &[]));
        let (loop_a, loop_b) = (class(PILE + 31, &[]), class(PILE + 32, &[]));
        let (tag_a, tag_b, bad_wrap) = (
            class(PILE + 33, &[]),
            class(PILE + 34, &[]),
            class(PILE + 35, &[]),
        );
        let pair = |a, b| class(PAIR, &[a, b]);
        let nest = |mut ty| {
            for _ in 0..8 {
                ty = boxed(ty);
            }
            ty
        };

        let mut all = Conformances::default();
        for (target, assoc) in [
            (good, vec![Some(Type::I64)]),
            (loop_a, vec![Some(item(loop_b))]),
            (loop_b, vec![Some(item(loop_a))]),
            (bad_wrap, vec![Some(boxed(item(bad)))]),
        ] {
            all.add(
                iface,
                Conformance {
                    type_params: 0,
                    target,
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc,
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }

        let mut memo = NormalizeMemo::default();
        let mut none = FxHashSet::default();
        let mut run = |ty| {
            let mut stuck = Vec::new();
            NORMALIZED.set(0);
            let out = normalize_noting_memo(&all, ty, &mut stuck, &mut memo, &mut none);
            assert_eq!(stuck, Vec::new());
            (out, NORMALIZED.get())
        };
        assert_eq!(run(Type::I64), (Some((Type::I64, 0)), 0));

        // Shared valid DAG: first call walks all nodes; second root reuses `memo`.
        let (shared_valid, expected_valid) = (nest(item(good)), nest(Type::I64));
        let (valid_first, valid_second) = (pair(tag_a, shared_valid), pair(tag_b, shared_valid));
        assert_eq!(
            run(valid_first),
            (Some((pair(tag_a, expected_valid), 0)), 10)
        );
        assert_eq!(
            run(valid_second),
            (Some((pair(tag_b, expected_valid), 0)), 1)
        );
        assert_eq!(
            run(valid_second),
            (Some((pair(tag_b, expected_valid), 0)), 0)
        );

        // Shared failing chain: first call walks all nodes; second root reuses `none`.
        let shared_bad = nest(item(bad));
        let (bad_first, bad_second) = (pair(tag_a, shared_bad), pair(tag_b, shared_bad));
        assert_eq!(run(bad_first), (None, 10));
        assert_eq!(run(bad_second), (None, 1));
        assert_eq!(run(bad_second), (None, 0));

        // Failing choice body runs with active non-empty, then caches outer assoc on unwind.
        assert_eq!(run(item(bad_wrap)).0, None);
        assert!(none.contains(&item(bad_wrap)));

        // Mutual loop: neither side enters `none`, so both report `Cause::Loops`.
        for (target, index) in [(loop_a, 1), (loop_b, 2)] {
            let mut loop_stuck = Vec::new();
            assert_eq!(
                normalize_noting_memo(&all, item(target), &mut loop_stuck, &mut memo, &mut none),
                None,
            );
            assert_eq!(
                loop_stuck,
                vec![Stuck {
                    assoc: item(target),
                    interface: iface,
                    index,
                    k: 0,
                    cause: Cause::Loops,
                }],
            );
            assert!(!none.contains(&item(loop_a)));
            assert!(!none.contains(&item(loop_b)));
        }
    }

    fn choice_chain_fixture(len: usize) -> (Conformances, Vec<Type>) {
        let iface = InterfaceId(0);
        let item = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let chain: Vec<Type> = (0..=len).map(|i| class(PILE + 100 + i, &[])).collect();
        let mut all = Conformances::default();
        for (i, &target) in chain.iter().enumerate() {
            let rhs = if i == 0 {
                Type::I64
            } else {
                item(chain[i - 1])
            };
            all.add(
                iface,
                Conformance {
                    type_params: 0,
                    target,
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc: vec![Some(rhs)],
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        (all, chain)
    }

    #[test]
    fn normalize_memo_should_enforce_choice_depth_limit_across_shared_calls() {
        let iface = InterfaceId(0);
        let item = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let limit = CHOICE_DEPTH_LIMIT;
        let limit_u16 = u16::try_from(limit).expect("choice depth limit should fit in u16");
        let (all, chain) = choice_chain_fixture(limit + 1);
        let (mut memo, mut none, mut stuck) =
            (NormalizeMemo::default(), FxHashSet::default(), Vec::new());

        // Fast path: non-assoc choice returns without walking.
        NORMALIZED.set(0);
        assert_eq!(
            normalize_choice_memo(
                &all,
                item(chain[0]),
                (iface, 0, 0),
                Type::I64,
                &mut stuck,
                &mut memo,
                &mut none,
            ),
            Some(Type::I64),
        );
        assert_eq!((NORMALIZED.get(), stuck.as_slice()), (0, &[][..]));

        // Bottom-up seeding up to `CHOICE_DEPTH_LIMIT` hits `memo` when `1 + steps <= limit`.
        for i in 1..=limit {
            NORMALIZED.set(0);
            let out = normalize_choice_memo(
                &all,
                item(chain[i]),
                (iface, i, 0),
                item(chain[i - 1]),
                &mut stuck,
                &mut memo,
                &mut none,
            );
            let expected_steps = u16::try_from(i).expect("step count should fit in u16");
            assert_eq!(
                (out, stuck.as_slice()),
                (Some(Type::I64), &[][..]),
                "step {i}"
            );
            assert_eq!(
                memo.get(&item(chain[i])),
                Some(&(Type::I64, expected_steps))
            );
            if i >= 2 {
                assert_eq!(NORMALIZED.get(), 0, "step {i} should hit memo");
            }
        }

        // At `active.len() == 0`, `CHOICE_DEPTH_LIMIT` hits `memo` cleanly.
        NORMALIZED.set(0);
        assert_eq!(
            normalize_noting_memo(&all, item(chain[limit]), &mut stuck, &mut memo, &mut none),
            Some((Type::I64, limit_u16)),
        );
        assert_eq!((NORMALIZED.get(), stuck.as_slice()), (0, &[][..]));

        // At `CHOICE_DEPTH_LIMIT + 1`, `1 + limit > limit` misses `memo` and reports `TooDeep`.
        let expected_stuck = [Stuck {
            assoc: item(chain[limit + 1]),
            interface: iface,
            index: 1,
            k: 0,
            cause: Cause::TooDeep,
        }];
        assert_eq!(
            normalize_choice_memo(
                &all,
                item(chain[limit + 1]),
                (iface, limit + 1, 0),
                item(chain[limit]),
                &mut stuck,
                &mut memo,
                &mut none,
            ),
            None,
        );
        assert_eq!(stuck, expected_stuck);
        assert_eq!(memo.get(&item(chain[limit])), Some(&(Type::I64, limit_u16)));
        assert!(!none.contains(&item(chain[limit])));

        stuck.clear();
        assert_eq!(
            normalize_noting_memo(
                &all,
                item(chain[limit + 1]),
                &mut stuck,
                &mut memo,
                &mut none,
            ),
            None,
        );
        assert_eq!(stuck, expected_stuck);
    }

    #[test]
    fn normalize_memo_should_propagate_max_choice_depth_through_compound_types() {
        let iface = InterfaceId(0);
        let item = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let pair = |a, b| class(PAIR, &[a, b]);
        let limit = CHOICE_DEPTH_LIMIT;
        let limit_u16 = u16::try_from(limit).expect("choice depth limit should fit in u16");
        let (mut all, chain) = choice_chain_fixture(limit);
        all.add(
            iface,
            Conformance {
                type_params: 1,
                target: boxed(param(0)),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(param(0))],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let (mut memo, mut none, mut stuck) =
            (NormalizeMemo::default(), FxHashSet::default(), Vec::new());

        let plain = [crate::ast::ParamMode::Plain];
        let fn_i64 = Type::function(&[Type::I64], Type::I64, &plain);
        for (ty, expected) in [
            (
                pair(item(chain[1]), item(chain[limit])),
                pair(Type::I64, Type::I64),
            ),
            (
                pair(item(chain[limit]), item(chain[1])),
                pair(Type::I64, Type::I64),
            ),
            (
                Type::function(&[item(chain[limit])], item(chain[1]), &plain),
                fn_i64,
            ),
            (
                Type::function(&[item(chain[1])], item(chain[limit]), &plain),
                fn_i64,
            ),
            (
                Type::array(Type::optional(item(chain[limit]))),
                Type::array(Type::optional(Type::I64)),
            ),
            (item(boxed(item(chain[limit]))), Type::I64),
            (
                Type::intern(TypeKind::Assoc(
                    param(0),
                    InterfaceId(1),
                    TypeArgs::intern(&[item(chain[limit])]),
                    0,
                )),
                Type::intern(TypeKind::Assoc(
                    param(0),
                    InterfaceId(1),
                    TypeArgs::intern(&[Type::I64]),
                    0,
                )),
            ),
        ] {
            assert_eq!(
                normalize_noting_memo(&all, ty, &mut stuck, &mut memo, &mut none),
                Some((expected, limit_u16)),
            );
        }
        assert_eq!(stuck, Vec::new());
    }

    #[test]
    fn normalize_choice_memo_should_cache_clean_failures_when_seeded() {
        let iface = InterfaceId(0);
        let item = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));
        let pair = |a, b| class(PAIR, &[a, b]);
        let bad = class(PILE + 400, &[]);
        let bad_wrap = class(PILE + 401, &[]);
        let tag = class(PILE + 402, &[]);

        let mut all = Conformances::default();
        all.add(
            iface,
            Conformance {
                type_params: 0,
                target: bad_wrap,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(boxed(item(bad)))],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );

        let (mut memo, mut none, mut stuck) =
            (NormalizeMemo::default(), FxHashSet::default(), Vec::new());
        let bad_box = boxed(item(bad));
        assert_eq!(
            normalize_choice_memo(
                &all,
                item(bad_wrap),
                (iface, 0, 0),
                bad_box,
                &mut stuck,
                &mut memo,
                &mut none,
            ),
            None,
        );
        assert_eq!(stuck, Vec::new());
        assert!(none.contains(&bad_box));
        assert!(none.contains(&item(bad)));

        NORMALIZED.set(0);
        assert_eq!(
            normalize_noting_memo(&all, pair(tag, bad_box), &mut stuck, &mut memo, &mut none),
            None,
        );
        assert_eq!((NORMALIZED.get(), stuck.as_slice()), (1, &[][..]));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "conformance helper edge cases share one table of synthetic interfaces"
    )]
    fn holds_normalize_matches_and_overlap_should_cover_move_only_bindings_and_fn_edges() {
        use crate::ast::ParamMode;
        use crate::tir::{AssocEq, Interface, ParamBound};

        struct EmptyPayloads;
        impl Payloads for EmptyPayloads {
            fn each(&self, _: EnumId, _: &mut dyn FnMut(Type)) {}
        }
        struct EmptyStructs;
        impl StructFields for EmptyStructs {
            fn each(&self, _: StructId, _: &mut dyn FnMut(Type)) {}
        }

        let lang = LangInterfaces {
            display: InterfaceId(0),
            eq: InterfaceId(1),
            ord: InterfaceId(2),
            no_copy: InterfaceId(3),
            iterator: InterfaceId(4),
            iterable: InterfaceId(5),
            error: InterfaceId(8),
            convert: InterfaceId(9),
            range: StructId(99),
        };
        let i_custom = InterfaceId(6);
        let i_tag = InterfaceId(7);
        let s_move = StructId(0);
        let s_box = StructId(1);
        let s_plain = StructId(2);
        let t_move = Type::intern(TypeKind::Struct(s_move, TypeArgs::NONE));
        let t_box = |arg| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[arg])));
        let t_plain = Type::intern(TypeKind::Struct(s_plain, TypeArgs::NONE));
        let p0 = param(0);

        let mut all = Conformances::default();
        // `s_move: Iterator` (move-only -> must NOT get generated `Iterable`).
        all.add(
            lang.iterator,
            Conformance {
                type_params: 0,
                target: t_move,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        // `extend<T> Box<T>: Custom` (no `NoCopy` -> rejects `Box<s_move>`).
        all.add(
            i_custom,
            Conformance {
                type_params: 1,
                target: t_box(p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: Vec::new(),
                bounds: Vec::new(),
                no_copy: vec![false],
            },
        );
        // `extend<T: NoCopy & Display> Box<T>: Tag` (tests `!is_move_only` false on Display bound).
        all.add(
            i_tag,
            Conformance {
                type_params: 1,
                target: t_box(p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: Vec::new(),
                bounds: vec![vec![ParamBound {
                    interface: lang.display,
                    args: TypeArgs::NONE,
                    bindings: vec![
                        // `eq.ty` fails normalize -> continue
                        AssocEq {
                            declarer: i_custom,
                            iargs: TypeArgs::NONE,
                            k: 0,
                            ty: Type::intern(TypeKind::Assoc(t_plain, i_custom, TypeArgs::NONE, 0)),
                        },
                        // `eq.iargs` fails normalize -> continue
                        AssocEq {
                            declarer: i_custom,
                            iargs: TypeArgs::intern(&[Type::intern(TypeKind::Assoc(
                                t_plain,
                                i_custom,
                                TypeArgs::NONE,
                                0,
                            ))]),
                            k: 0,
                            ty: Type::I64,
                        },
                        // `actual_assoc` fails normalize -> continue
                        AssocEq {
                            declarer: i_custom,
                            iargs: TypeArgs::NONE,
                            k: 0,
                            ty: Type::I64,
                        },
                    ],
                }]],
                no_copy: vec![true],
            },
        );

        let interfaces: Vec<Interface> = (0..8)
            .map(|_| Interface {
                name: String::new(),
                methods: Vec::new(),
                assoc: Vec::new(),
                inherits: Vec::new(),
                move_params: Vec::new(),
            })
            .collect();
        let src = Source {
            conformances: &all,
            enums: &EmptyPayloads,
            structs: &EmptyStructs,
            move_only_enums: &[],
            move_only_structs: &[true, false, false],
            lang,
            interfaces: &interfaces,
        };
        let mut cx = Decide::default();

        // Generated `Eq` on `[s_move]` and `s_move` -> No.
        assert_eq!(
            holds(&mut cx, &src, Type::array(t_move), lang.eq, TypeArgs::NONE),
            Holds::No
        );
        assert_eq!(
            holds(&mut cx, &src, t_move, lang.eq, TypeArgs::NONE),
            Holds::No
        );
        // Move-only `Iterator` does not get `Iterable`.
        assert_eq!(
            holds(&mut cx, &src, t_move, lang.iterable, TypeArgs::NONE),
            Holds::No
        );
        // Generic conformance without `NoCopy` rejects `Box<s_move>`.
        assert_eq!(
            holds(&mut cx, &src, t_box(t_move), i_custom, TypeArgs::NONE),
            Holds::No
        );
        // Generic conformance with `NoCopy` and `Display`: fails without written `Display`,
        // succeeds with it.
        assert_eq!(
            holds(&mut cx, &src, t_move, lang.display, TypeArgs::NONE),
            Holds::No
        );
        assert_eq!(
            holds(&mut cx, &src, t_box(t_move), i_tag, TypeArgs::NONE),
            Holds::No
        );
        all.add(
            lang.display,
            Conformance {
                type_params: 0,
                target: t_move,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: Vec::new(),
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let src_with_disp = Source {
            conformances: &all,
            enums: &EmptyPayloads,
            structs: &EmptyStructs,
            move_only_enums: &[],
            move_only_structs: &[true, false, false],
            lang,
            interfaces: &interfaces,
        };
        let mut cx2 = Decide::default();
        assert!(
            holds(
                &mut cx2,
                &src_with_disp,
                t_move,
                lang.display,
                TypeArgs::NONE
            )
            .is_yes()
        );
        assert!(
            holds(
                &mut cx2,
                &src_with_disp,
                t_box(t_move),
                i_tag,
                TypeArgs::NONE
            )
            .is_yes()
        );

        // `normalize` on `Iterable.Item` for move-only `Iterator` and non-iterable struct.
        let mut all_iter = Conformances::default();
        all_iter.set_iterator_iterable(lang.iterator, lang.iterable);
        all_iter.add(
            lang.iterator,
            Conformance {
                type_params: 0,
                target: t_move,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        all_iter.set_move_only(vec![true, false, false], Vec::new());
        let iterable_item =
            |base| Type::intern(TypeKind::Assoc(base, lang.iterable, TypeArgs::NONE, 0));
        assert_eq!(normalize(&all_iter, iterable_item(t_move)), None);
        assert_eq!(normalize(&all_iter, iterable_item(t_plain)), None);

        // `matches_budgeted` on `Function` with same modes / differing arity.
        let fn_pat = Type::function(&[p0], Type::I64, &[ParamMode::Plain]);
        let fn_two = Type::function(
            &[Type::I64, Type::I64],
            Type::I64,
            &[ParamMode::Plain, ParamMode::Plain],
        );
        let mut slots = vec![None];
        assert_eq!(
            matches_budgeted(fn_pat, fn_two, &mut slots, &mut None).expect("unbounded"),
            None
        );

        // `overlap` on `Function`: arity mismatch, param mismatch, and cyclic union-find join.
        let fn_t = Type::function(&[p0], p0, &[ParamMode::Plain]);
        let fn_i = Type::function(&[Type::I64], p0, &[ParamMode::Plain]);
        let fn_b = Type::function(&[Type::BOOL], p0, &[ParamMode::Plain]);
        assert_eq!(overlap(&[fn_pat], 1, &[fn_two], 0), None);
        assert_eq!(overlap(&[fn_i], 1, &[fn_b], 1), None);
        assert_eq!(overlap(&[fn_t, p0], 1, &[p0, fn_t], 1), None);
    }
}
