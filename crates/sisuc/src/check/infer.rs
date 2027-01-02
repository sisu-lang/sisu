//! The inference table of one top-level function. It holds the inference variables
//! (`TypeKind::Infer`) and the checks that wait for the type of one. `write_back` deals with each
//! variable that is left when the function is checked.
//!
//! A variable is a union-find node with a kind on its root. Two variables that unify share a root.
//! A root gets a type once, when it unifies with a type that is no variable. A snapshot marks the
//! undo log. A rollback removes each union, each bind, each queued check and each check made since
//! the mark. A check that waits for a variable sits at that variable, and a bind wakes only the
//! checks of its own set.
//! The ids start at 0 in each table, so a type that holds a variable means something only in the
//! table that made it: no check-wide cache keeps a key that holds one (`Type::holds_infer`).

use std::cell::{Cell, RefCell};

use rustc_hash::{FxHashMap, FxHashSet};

use super::Checked;
use super::generic::OpenEntry;
use crate::diagnostic::Literal;
use crate::number::NumberType;
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, Type, TypeKind};
use crate::types::{InferId, Nominal, intern_nominal, nominal, nominal_of};

mod checker;
mod defaulting;
mod inspect;
mod resolve;
mod sets;
mod shape;
mod unify;
mod write_back;

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests;

pub(super) use defaulting::DefaultingCache;
#[cfg(test)]
use defaulting::{DefaultMatchState, GenericPatTrie, MAX_PAT_TRIE_NODES};
use sets::{LocalKind, Root, Sets};
use shape::push_outside_roots;
pub(super) use shape::{
    AlphaMap, BindingHead, LiveAnyDag, PendingWatches, alpha_eq_args, binding_head, can_fill_clash,
    has_multiple_hole_places, leaf_fits, leaf_part, open_infer_mask, outside_roots,
    strip_optionals, subst_partial_args, subst_sparse,
};
#[cfg(test)]
use shape::{leaf_fits_exact, subst_sparse_in};
#[cfg(test)]
use unify::for_each_open_child_budgeted;
use unify::{UnifyStop, for_each_open_child};
use write_back::sort_work_by_origin_start;
pub(super) use write_back::{WriteBack, Written, dedup_unsettled, float_literals};

#[cfg(test)]
thread_local! {
    /// The obligations that a bind has looked at.
    static OBLIGATION_VISITS: Cell<usize> = const { Cell::new(0) };
    /// The root entries inspected by obligation watch cursors.
    pub(super) static OBLIGATION_ROOT_VISITS: Cell<usize> = const { Cell::new(0) };
    /// The types that `open_roots_in` has walked: the ones that its `seen` set did not hold.
    pub(super) static WALKED: Cell<usize> = const { Cell::new(0) };
    /// The types that `rebuild_in` has rebuilt: the ones that its memo did not hold.
    pub(super) static REBUILDS: Cell<usize> = const { Cell::new(0) };
    /// The types that `rebuild_in` has visited, the ones that its memo held too.
    pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
    /// The snapshots that were taken.
    pub(super) static SNAPSHOTS: Cell<usize> = const { Cell::new(0) };
    /// The variables that `fresh` has made.
    pub(super) static MADE: Cell<usize> = const { Cell::new(0) };
    /// The touched entries that `close_held` has read.
    pub(super) static CLOSE_HELD_ENTRIES: Cell<usize> = const { Cell::new(0) };
    /// The calls to `mark_local` on a type that holds a variable.
    pub(super) static MARK_LOCAL_ENTRIES: Cell<usize> = const { Cell::new(0) };
    /// The distinct types that `mark_local` has walked.
    pub(super) static MARK_LOCAL_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The types that `holds_local` has visited, memo hits included.
    pub(super) static HOLDS_LOCAL_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The types that `substitute_root_in` has visited, memo hits included.
    pub(super) static SUBSTITUTE_ROOT_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type pairs that `find_mismatch_var` has visited, memo hits included.
    pub(super) static FIND_MISMATCH_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The nodes walked around the union-find circle in `Table::bind`.
    pub(super) static BIND_CIRCLE_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The held entries that `drop_held_ranges` has inspected.
    pub(super) static DROP_HELD_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The `Assoc` sides that `normalize_assoc_side` has checked.
    pub(super) static UNIFY_ASSOC_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The waiter edges inserted or inspected by deferred `Assoc` wakeups.
    pub(super) static UNIFY_WAKE_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The work items that `Table::unify_pairs` has popped.
    pub(super) static UNIFY_WORK_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type visits made by `assoc_open` / `open_all_assocs`, memo hits included.
    pub(super) static ASSOC_OPEN_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The recursive calls made by `normalize_place_against_all`, memo hits included.
    pub(super) static NORMALIZE_PLACE_ALL_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The recursive calls made by `mask_place_for_open_assoc_memo`, memo hits included.
    pub(super) static MASK_PLACE_ASSOC_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type nodes visited by deferred `Assoc` watch scans.
    pub(super) static DEFERRED_ASSOC_SCAN_NODES: Cell<usize> = const { Cell::new(0) };
    /// The walk entries made by `open_open_assocs_in`, memo hits included.
    pub(super) static OPEN_ASSOC_REWRITE_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The root hashes and comparisons made by `FinalKahn` root deduplication.
    pub(super) static KAHN_ROOT_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The radix-sort element passes and distinct types walked by `flush_pending_literal_origins`.
    pub(super) static LITERAL_ORIGIN_FLUSH_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The radix-sort element passes walked by `dedup_unsettled`.
    static DEDUP_UNSETTLED_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The recursive entries made by `hole_places_capped`, memo hits included.
    pub(super) static HOLE_PLACES_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The bound conformance checks and open-part unification trials made by `broken_member`.
    pub(super) static BROKEN_MEMBER_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type arguments that `Table::rebuild_args` has inspected.
    pub(super) static REBUILD_ARG_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The direct children that `for_each_open_child` has inspected.
    pub(super) static OPEN_CHILD_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The conformance `MATCH_STEPS` spent inside `Table::unify_speculative`.
    pub(super) static SPECULATIVE_MATCH_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type substitution steps spent inside `Table::unify_speculative`.
    pub(super) static SPECULATIVE_SUBST_STEPS: Cell<usize> = const { Cell::new(0) };
}

/// What a variable stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// An integer literal: it settles to any integer or float type.
    Int,
    /// A closed `Int` (rule J): it settles to an integer type, not a float type.
    Integer,
    /// A float literal: it settles to `f32` or `f64`.
    Float,
    /// An unknown type: the payload of `None`, the element of `[]`, a type parameter of a call.
    Any,
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn test_infer_type(id: u32) -> Type {
    Type::intern(TypeKind::Infer(InferId(id)))
}

/// Number of slots in `Memo::maps`: five fixed `Open` variants plus one per `NumberType`.
const OPEN_SLOTS: usize = 5 + NumberType::COUNT;

/// What `rebuild` makes of an open variable.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    /// The variable of its root.
    Keep,
    /// `i64` for an `Int` or `Integer`; the root for an `Any`.
    Default,
    /// `i64` for a non-local `Int` or `Integer`; the root for a local variable or an `Any`.
    DefaultNonLocal,
    /// One stand-in for each kind (see `Table::key`).
    Key,
    /// `i64` for a closed `Int` (`Kind::Integer`); the root for any other variable.
    Pick,
    /// `alt` for an `Int`; `alt` if integer or `i64` if float for a closed `Integer`; the root for
    /// an `Any`.
    DefaultAs(NumberType),
}

impl Open {
    const fn slot(self) -> usize {
        match self {
            Open::Keep => 0,
            Open::Default => 1,
            Open::DefaultNonLocal => 2,
            Open::Key => 3,
            Open::Pick => 4,
            Open::DefaultAs(alt) => 5 + alt.index(),
        }
    }
}

/// The value and sign of an integer literal in an `Int` variable, which E0040, E0042 and E0104
/// check when the variable gets its type. They report as `integer` and `negated` do for a known
/// type. `value` is signed in `i64::MIN..=u64::MAX`, and `negative` holds the `-` token span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiteralCheck {
    /// The literal, with its parentheses (and `-` when negative): E0040 and E0042 go here.
    pub(super) span: Span,
    /// The digits token, whose text the message names and where E0104 stands.
    pub(super) literal: Span,
    pub(super) value: i128,
    /// The `-` token when the literal is negative: E0042 and negative E0040 text use it.
    pub(super) negative: Option<Span>,
}

/// A place in the list of obligations that `generic.rs` and `conform.rs` own. The table holds it
/// and does not read it.
#[derive(Clone, Copy, Eq)]
struct KahnRootKey(u32);

impl PartialEq for KahnRootKey {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(test)]
        KAHN_ROOT_STEPS.set(KAHN_ROOT_STEPS.get() + 1);
        self.0 == other.0
    }
}

impl std::hash::Hash for KahnRootKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        #[cfg(test)]
        KAHN_ROOT_STEPS.set(KAHN_ROOT_STEPS.get() + 1);
        self.0.hash(state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct ObligationId(pub(super) usize);

/// An entry waiting on an `Int` variable: either a real integer literal or unary `-` on a
/// non-literal operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiteralEntry {
    Literal(LiteralCheck),
    Negation(Span),
    Float { span: Span, f32_bits: u32 },
}

/// A check that was waiting for a type, and can run now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Waiting {
    /// The literal fits `ty`, the type of its variable, or it does not.
    Literal {
        check: LiteralCheck,
        ty: Type,
        /// Later use that settled an open local to `ty`, if any.
        use_at: Option<Span>,
    },
    /// Unary `-` at `at` on a non-literal open `Int` that settled to `ty`.
    Negation {
        at: Span,
        ty: Type,
        /// Later use that settled an open local to `ty`, if any.
        use_at: Option<Span>,
    },
    /// A float literal at `span` with single-rounded `f32` bits that settled to `ty`.
    FloatLiteral {
        span: Span,
        f32_bits: u32,
        ty: Type,
        /// Later use that settled an open local to `ty`, if any.
        use_at: Option<Span>,
    },
    /// The obligation can run on `ty`, the type that held an `Any` variable, which has no open
    /// variable now.
    Obligation { id: ObligationId, ty: Type },
}

/// Source literal (`[]` or `None`) that introduced an open `Any` variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiteralOrigin {
    pub(super) span: Span,
    pub(super) literal: Literal,
}

/// An `Any` variable that no type reached, and that no failed use took: E0050 at `origin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Unsettled {
    pub(super) origin: Span,
    pub(super) literal: Option<Literal>,
}

/// The conflict when a settling use at `at` disagrees with the type of an inference variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct UseConflict {
    /// The variable root whose type disagreed with the use.
    pub(super) var: InferId,
    /// Where the disagreeing use is written.
    pub(super) at: Span,
    /// The type that the use wanted or supplied at `var`.
    pub(super) ty: Type,
}

/// The earliest local binding in source order that holds an inference variable root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocalOwner {
    pub(super) name: Symbol,
    pub(super) decl: Span,
    pub(super) ty: Type,
}

struct Slot {
    /// The next variable of the set, in a circle: two sets join by swapping one `next` of each.
    next: u32,
    origin: Span,
    /// Earliest source literal (`[]` or `None`) that reached this root, if any.
    literal_origin: Option<LiteralOrigin>,
    /// Earliest local declaration holding this root, if any.
    owner: Option<LocalOwner>,
    /// First use that turned an open `Any` root into an `Int` or `Integer`.
    int_use: Option<Span>,
    /// First use that bound this root to a non-variable type.
    bound_use: Option<Span>,
    /// The literal and negation checks made for this variable, not for its set.
    literals: Vec<LiteralEntry>,
    /// The obligations that wait for this variable: each one waits at the one variable that it
    /// needs next. An entry that the obligation has left is stale, and `bind` skips it.
    waiting: Vec<usize>,
}

struct Obligation {
    ty: Type,
    id: ObligationId,
    done: bool,
    /// The variable whose `waiting` list holds this obligation now.
    at: u32,
    /// Cached open roots of `ty`, scanned once by `any_cursor` and once by `int_cursor`.
    roots: Vec<u32>,
    /// Next index in `roots` to scan for an unbound `Kind::Any` root.
    any_cursor: usize,
    /// Next index in `roots` to scan for an unbound `Kind::Int`/`Kind::Integer` root.
    int_cursor: usize,
    /// Whether a root bound to an open type since `roots` was built, requiring one refill.
    dirty_any: bool,
}

/// What `mark_local_as` has already propagated through a cached type.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LocalMark {
    promoted: bool,
    owned: bool,
}

/// How `mark_local_as` updates each reachable open root's `LocalKind`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MarkLocal {
    Deferred,
    Local,
    Promote,
}

/// What a rollback undoes, most recent last.
enum Undo {
    /// `stamps` are the stamps that `child` and `root` had (see `sets`).
    Union {
        child: u32,
        root: u32,
        was: Root,
        stamps: (usize, usize),
    },
    Bind {
        root: u32,
        stamp: usize,
    },
    Poison {
        root: u32,
        stamp: usize,
    },
    Reported {
        root: u32,
        stamp: usize,
    },
    Done {
        obligation: usize,
    },
    /// A literal check was made for the variable `at`.
    Literal {
        at: u32,
    },
    /// An obligation was made, waiting at the variable `at`.
    Obligation {
        at: u32,
    },
    /// The obligation moved from the variable `from` to the variable `to`.
    Move {
        obligation: usize,
        from: u32,
        to: u32,
        was_any: usize,
        was_int: usize,
        was_dirty: bool,
    },
    /// The obligation's watch cursors advanced without moving `at`.
    Cursors {
        obligation: usize,
        was_any: usize,
        was_int: usize,
        was_dirty: bool,
    },
    /// The obligation refilled its cached `roots` list.
    Refill {
        obligation: usize,
        was_roots: Vec<u32>,
        was_any: usize,
        was_int: usize,
        was_dirty: bool,
    },
    /// The open form of the call at `at` settled.
    Settled {
        at: Span,
    },
    /// The argument with `id` was held (see `Table::hold_with_id`).
    Held {
        id: u32,
    },
    /// The open call at `at` was dropped (`added` false) or added at the end of the list (`added`
    /// true). `was` is its index before.
    Open {
        at: Span,
        was: Option<usize>,
        added: bool,
    },
    /// `root` changed its `LocalKind`.
    Local {
        root: u32,
        was: LocalKind,
        stamp: usize,
    },
    /// `ty` entered or updated its earliest owner position in `Table::local_marked`.
    LocalMemo {
        ty: Type,
        was: Option<LocalMark>,
    },
    /// `root` narrowed from `Kind::Int` to `Kind::Integer`.
    Close {
        root: u32,
        stamp: usize,
    },
    /// Appends one entry to `Table::touched`.
    Touch,
    /// Removes entries from the end of `Table::touched`.
    TakeTouched(Vec<u32>),
    /// Appends carried entries to `Table::touched`.
    PushTouched(usize),
    /// `root` changed its owning local.
    Owner {
        root: u32,
        was: Option<LocalOwner>,
    },
    /// `root` changed its first `Int`-narrowing use span.
    IntUse {
        root: u32,
        was: Option<Span>,
    },
    /// `root` changed its first concrete-binding use span.
    BoundUse {
        root: u32,
        was: Option<Span>,
    },
    /// `root` entered the conflicted state after disagreeing uses.
    Conflict {
        root: u32,
        was: Root,
        stamp: usize,
    },
    /// `root` changed its earliest integer literal.
    EarliestLiteral {
        root: u32,
        was: Option<LiteralCheck>,
        stamp: usize,
    },
    /// Appends one entry to `Table::pending_owners`.
    PendingOwner,
    /// `root` changed its earliest literal origin.
    LiteralOrigin {
        root: u32,
        was: Option<LiteralOrigin>,
    },
    /// Appends one entry to `Table::pending_local_origins` or `Table::pending_non_local_origins`.
    PendingLiteralOrigin {
        local: bool,
    },
}

/// A mark in the undo log and in the queue of ready checks.
#[derive(Clone, Copy, Debug)]
pub(super) struct Snapshot {
    open: usize,
    log: usize,
    ready: usize,
    memo: usize,
    local_memo: usize,
    final_bound: usize,
    int_woken: usize,
    final_done: usize,
    final_added: usize,
    final_unions: usize,
}

/// Paired mark for `Table` and `body.hints.candidate_bounds`.
#[derive(Clone, Copy)]
#[must_use = "a candidate snapshot should be kept or rolled back"]
pub(super) struct CandidateMark {
    pub(super) table: Snapshot,
    pub(super) bounds: usize,
}

#[derive(Default)]
pub(super) struct Table {
    /// The parent and the root record of each variable, which `rebuild` reads.
    sets: Sets,
    slots: Vec<Slot>,
    obligations: Vec<Obligation>,
    log: Vec<Undo>,
    /// The checks that became ready inside a snapshot, until the snapshot is kept.
    ready: Vec<Waiting>,
    /// How many snapshots are open: a change is logged, and a check is queued, only while one is.
    open: Cell<usize>,
    /// The generic calls whose closed form is kept and whose open form a join can try. The list
    /// is for the whole function, so a closure's body shares it (see `Checker::open_at`).
    opens: Vec<OpenEntry>,
    /// The index in `opens` of each such call, by the span of its call node.
    open_spans: FxHashMap<Span, usize>,
    /// The span of each call node whose open form settled: its closed form's checks are stale.
    settled: FxHashSet<Span>,
    /// The arguments held out of their calls until a join settles their types (see
    /// `Table::hold_with_id`).
    held: Vec<HeldArgument>,
    /// Monotonic ID counter for held arguments, matched against `BreakStashKind::Held`.
    next_held_id: u32,
    /// Maps each live held argument's ID to its current index in `held`.
    held_index: FxHashMap<u32, usize>,
    /// Interned types that `mark_local_as` walked, storing each type's `(promoted, owned)` state.
    local_marked: FxHashMap<Type, LocalMark>,
    /// Deferred `(ty, owner)` propagations queued when `LocalMark.owned` is already true.
    pending_owners: Vec<(Type, LocalOwner)>,
    /// Deferred `(ty, origin)` propagations whose targets hold only local open variables, flushed
    /// at function end.
    pending_local_origins: Vec<(Type, LiteralOrigin)>,
    /// Deferred `(ty, origin)` propagations whose targets hold at least one non-local open
    /// variable, flushed by `unsettled_non_local`.
    pending_non_local_origins: Vec<(Type, LiteralOrigin)>,
    /// Roots touched in active close segments, truncated by `close_held` or carried by `break`.
    touched: Vec<u32>,
    /// The types that `rebuild` made, one memo for each `Open`. Thus a walk at each level of a
    /// nested type, such as `[[[x]]]`, rebuilds each level once. Without it, the walk rebuilds a
    /// level again for each level above it. An entry is good while no variable that it read has
    /// changed (see `sets`), so a change rebuilds only the types that read the variable.
    rebuilt: RefCell<Memo>,
    /// Stamped memo for `holds_local`, keeping each walk linear in the types the source writes.
    local_holds: RefCell<LocalMemo>,
    /// Whether `settle_final_held` is tracking binds, unions, and obligation transitions.
    track_final: bool,
    /// Nodes whose root bound or transitioned `Any -> Int` while `track_final` is true.
    final_bound: Vec<u32>,
    /// Obligation indices that became `Int`-watching while `track_final` is true.
    int_woken: Vec<usize>,
    /// Obligation indices that finished (`done = true`) while `track_final` is true.
    final_done: Vec<usize>,
    /// Obligation indices added while `track_final` is true.
    final_added: Vec<usize>,
    /// `(small, big)` root merges recorded while `track_final` is true.
    final_unions: Vec<(u32, u32)>,
    /// Single-rounded `f32` values recorded for open float literals by span.
    open_f32_values: FxHashMap<Span, f32>,
}

/// Final-settlement event queues drained together by [`Table::take_final_events`].
pub(super) struct FinalEvents {
    /// `(small, big)` root merges recorded while `track_final` is true.
    pub(super) unions: Vec<(u32, u32)>,
    /// Obligation indices added while `track_final` is true.
    pub(super) added: Vec<usize>,
    /// Obligation indices that finished (`done = true`) while `track_final` is true.
    pub(super) done: Vec<usize>,
    /// Nodes whose root bound or transitioned `Any -> Int` while `track_final` is true.
    pub(super) bound: Vec<u32>,
    /// Obligation indices that became `Int`-watching while `track_final` is true.
    pub(super) int_woken: Vec<usize>,
}

/// The memo of `Table::rebuilt`, and the entries that it held before each write inside a snapshot,
/// which a rollback puts back.
#[derive(Default)]
struct Memo {
    maps: [FxHashMap<Type, Entry>; OPEN_SLOTS],
    log: Vec<(usize, Type, Option<Entry>)>,
}

/// The memo of `Table::local_holds`, with its snapshot rollback log.
#[derive(Default)]
struct LocalMemo {
    map: FxHashMap<Type, LocalEntry>,
    log: Vec<(Type, Option<LocalEntry>)>,
}

/// A cached open-variable flags answer for one interned type, valid while its read range stays
/// unchanged.
#[derive(Clone, Copy)]
struct LocalEntry {
    flags: u8,
    reads: Reads,
    made: usize,
}

const OPEN_LOCAL: u8 = 1;
const OPEN_NON_LOCAL: u8 = 2;
const OPEN_NON_LOCAL_ANY: u8 = 4;
const OPEN_LOCAL_ANY: u8 = 8;

/// A rebuilt type of `Table::rebuilt`: the ids of the variables that its rebuild read, and the
/// count of changes when it was made.
#[derive(Clone, Copy)]
struct Entry {
    done: Type,
    reads: Reads,
    made: usize,
}

/// The least and the largest id of the variables that a rebuild read.
#[derive(Clone, Copy)]
struct Reads {
    lo: u32,
    hi: u32,
}

impl Reads {
    fn of(id: u32) -> Reads {
        Reads { lo: id, hi: id }
    }

    fn or(reads: Option<Reads>, other: Option<Reads>) -> Option<Reads> {
        match (reads, other) {
            (Some(a), Some(b)) => Some(Reads {
                lo: a.lo.min(b.lo),
                hi: a.hi.max(b.hi),
            }),
            (one, None) | (None, one) => one,
        }
    }
}

/// An argument at an associated type of a parameter that only a join decides, as `v` in
/// `put(v) == ob` with `fn put<S: Source>(v: S.Item) -> S?`. It is checked by itself in place,
/// and held out of its call: the call holds a `None` at its span. When a join gives `want` its
/// type, the value meets it and goes back in place (see `Checker::settle_held`).
pub(super) struct HeldArgument {
    pub(super) id: u32,
    pub(super) at: Span,
    pub(super) want: Type,
    pub(super) value: Checked,
}

/// How `Table::take_held_ready` classifies one held argument.
pub(super) enum HeldReady {
    Ready(Type),
    Drop,
    Wait,
}

/// A generic call whose open form a join can try: an index into the table's list of such calls.
#[derive(Clone, Copy)]
pub(super) struct OpenCall(usize);

/// A mark in the touched-roots list for a close segment.
#[derive(Clone, Copy, Debug)]
pub(super) struct CloseMark(usize);

impl Table {
    /// Marks every open root reachable from `ty` as held by the local `name` declared at `decl`.
    pub(super) fn register_local(&mut self, ty: Type, name: Symbol, decl: Span) {
        if !ty.holds_infer() {
            return;
        }
        let owner = (!decl.in_prelude()).then_some(LocalOwner { name, decl, ty });
        self.mark_local_as(ty, MarkLocal::Local, owner, None);
    }

    fn set_owner(&mut self, root: u32, owner: LocalOwner) {
        let was = self.slots[root as usize].owner;
        if was.is_some_and(|existing| existing.decl.start() <= owner.decl.start()) {
            return;
        }
        self.slots[root as usize].owner = Some(owner);
        self.record(Undo::Owner { root, was });
    }

    fn set_int_use(&mut self, root: u32, at: Span) {
        if at == Span::new(0, 0) || self.slots[root as usize].int_use.is_some() {
            return;
        }
        self.slots[root as usize].int_use = Some(at);
        self.record(Undo::IntUse { root, was: None });
    }

    fn set_bound_use(&mut self, root: u32, at: Span) {
        if at == Span::new(0, 0) {
            return;
        }
        debug_assert!(
            self.slots[root as usize].bound_use.is_none(),
            "a freshly bound root should not already record `bound_use`"
        );
        self.slots[root as usize].bound_use = Some(at);
        self.record(Undo::BoundUse { root, was: None });
    }

    /// Whether `root` resolves to an unbound `Kind::Int` or `Kind::Integer` root.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn is_open_int(&self, root: u32) -> bool {
        let root = self.find(root);
        let known = self.sets.root(root);
        known.bound.is_none() && matches!(known.kind, Kind::Int | Kind::Integer)
    }

    /// Default concrete numeric type for an unbound `Kind::Int`, `Kind::Integer`, or `Kind::Float`
    /// root.
    pub(super) fn default_numeric_ty(&self, root: u32) -> Option<Type> {
        let root = self.find(root);
        let known = self.sets.root(root);
        if known.bound.is_some() {
            return None;
        }
        match known.kind {
            Kind::Int | Kind::Integer => Some(Type::I64),
            Kind::Float => Some(Type::F64),
            Kind::Any => None,
        }
    }

    /// Returns the union-find root of `id`.
    pub(super) fn find_root(&self, id: u32) -> u32 {
        self.find(id)
    }

    /// Enables or disables final-settlement event tracking, clearing buffers when disabled.
    pub(super) fn set_track_final(&mut self, on: bool) {
        self.track_final = on;
        if !on {
            self.final_bound.clear();
            self.int_woken.clear();
            self.final_done.clear();
            self.final_added.clear();
            self.final_unions.clear();
        }
    }

    /// Drains all five final-settlement event queues together.
    pub(super) fn take_final_events(&mut self) -> FinalEvents {
        FinalEvents {
            unions: std::mem::take(&mut self.final_unions),
            added: std::mem::take(&mut self.final_added),
            done: std::mem::take(&mut self.final_done),
            bound: std::mem::take(&mut self.final_bound),
            int_woken: std::mem::take(&mut self.int_woken),
        }
    }

    pub(super) fn take_final_unions(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.final_unions)
    }

    pub(super) fn drain_held(&mut self) -> Vec<HeldArgument> {
        self.held_index.clear();
        std::mem::take(&mut self.held)
    }

    pub(super) fn restore_held(&mut self, held: Vec<HeldArgument>) {
        let start = self.held.len();
        self.held.extend(held);
        for (idx, h) in self.held.iter().enumerate().skip(start) {
            self.held_index.insert(h.id, idx);
        }
    }

    pub(super) fn active_obligations(&self) -> Vec<(usize, ObligationId, Type)> {
        self.obligations
            .iter()
            .enumerate()
            .filter(|(_, ob)| !ob.done)
            .map(|(idx, ob)| (idx, ob.id, ob.ty))
            .collect()
    }

    pub(super) fn obligation_info(&self, ob_idx: usize) -> Option<(ObligationId, Type, bool)> {
        self.obligations
            .get(ob_idx)
            .map(|ob| (ob.id, ob.ty, ob.done))
    }

    pub(super) fn mark_obligation_done(&mut self, ob_idx: usize) {
        let ob = &mut self.obligations[ob_idx];
        debug_assert!(!ob.done, "obligation should not be marked done twice");
        ob.done = true;
        self.record(Undo::Done { obligation: ob_idx });
        if self.track_final {
            self.final_done.push(ob_idx);
        }
    }

    /// How many variables this table has allocated so far.
    pub(super) fn var_count(&self) -> usize {
        self.slots.len()
    }

    /// Whether any `Any` variable created at or after `since` is still open and unpoisoned.
    pub(super) fn has_unsettled_since(&self, since: usize) -> bool {
        (since..self.slots.len()).any(|id| {
            let root = self.find(
                u32::try_from(id).expect("a table should not hold more than u32::MAX variables"),
            );
            let known = self.sets.root(root);
            known.bound.is_none() && known.kind == Kind::Any && !known.poisoned && !known.reported
        })
    }

    /// `resolve`, with each closed `Int` read as `i64`, each open `Float` read as `f64`, and each
    /// other open root kept.
    pub(super) fn pick_type(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::Pick)
    }

    /// Marks the current end of the touched-roots list for a close segment.
    pub(super) fn enter_close(&self) -> CloseMark {
        CloseMark(self.touched.len())
    }

    /// Closes each open `Int` root with `of_local` touched since `mark`, and drops the segment.
    pub(super) fn close_held(&mut self, mark: CloseMark) {
        let len = self.touched.len();
        debug_assert!(mark.0 <= len, "a close mark should sit within `touched`");
        if mark.0 == len {
            return;
        }
        #[cfg(test)]
        CLOSE_HELD_ENTRIES.set(CLOSE_HELD_ENTRIES.get() + (len - mark.0));
        for i in mark.0..len {
            let root = self.find(self.touched[i]);
            let known = self.sets.root(root);
            if known.bound.is_none() && known.kind == Kind::Int && known.of_local() {
                let stamp = self.sets.set_root(
                    root,
                    Root {
                        kind: Kind::Integer,
                        ..known
                    },
                );
                self.record(Undo::Close { root, stamp });
            }
        }
        if self.open.get() > 0 {
            let removed = self.touched.split_off(mark.0);
            self.record(Undo::TakeTouched(removed));
        } else {
            self.touched.truncate(mark.0);
        }
    }

    /// Narrows an unbound `Kind::Int` variable `ty` to `Kind::Integer`.
    pub(super) fn narrow_to_integer(&mut self, ty: Type) {
        let TypeKind::Infer(id) = self.resolve(ty).kind() else {
            return;
        };
        let root = self.find(id.0);
        let known = self.sets.root(root);
        if known.kind == Kind::Int {
            let stamp = self.sets.set_root(
                root,
                Root {
                    kind: Kind::Integer,
                    ..known
                },
            );
            self.record(Undo::Close { root, stamp });
        }
    }

    /// Removes and returns the touched roots added since `mark`, to carry across a `break`.
    pub(super) fn take_touched(&mut self, mark: CloseMark) -> Vec<u32> {
        debug_assert!(
            mark.0 <= self.touched.len(),
            "a close mark should sit within `touched`"
        );
        let removed = self.touched.split_off(mark.0);
        if self.open.get() > 0 && !removed.is_empty() {
            self.record(Undo::TakeTouched(removed.clone()));
        }
        removed
    }

    /// Puts carried touched roots back into the active close segment at a loop's join.
    pub(super) fn push_touched(&mut self, entries: Vec<u32>) {
        if entries.is_empty() {
            return;
        }
        let count = entries.len();
        self.touched.extend(entries);
        if self.open.get() > 0 {
            self.record(Undo::PushTouched(count));
        }
    }

    fn touch(&mut self, root: u32) {
        self.touched.push(root);
        self.record(Undo::Touch);
    }

    /// Keeps the open form of the generic call at `at`. A later entry for the same span, from a
    /// check of the call again, takes its place.
    pub(super) fn add_open(&mut self, at: Span, entry: OpenEntry) {
        let was = self.open_spans.insert(at, self.opens.len());
        self.opens.push(entry);
        self.record(Undo::Open {
            at,
            was,
            added: true,
        });
    }

    /// Allocates a fresh monotonic ID for a held argument.
    pub(super) fn fresh_held_id(&mut self) -> u32 {
        let id = self.next_held_id;
        self.next_held_id = id
            .checked_add(1)
            .expect("a function body should not hold more than u32::MAX arguments");
        id
    }

    /// Holds `value`, the argument at `at` with `id`, until `want` has a type. A rollback drops
    /// it, with the check that made it.
    pub(super) fn hold_with_id(&mut self, id: u32, at: Span, want: Type, value: Checked) {
        let idx = self.held.len();
        self.held.push(HeldArgument {
            id,
            at,
            want,
            value,
        });
        self.held_index.insert(id, idx);
        self.record(Undo::Held { id });
    }

    /// Holds `value`, the argument at `at`, until `want` has a type. A rollback drops it, with the
    /// check that made it.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn hold(&mut self, at: Span, want: Type, value: Checked) {
        let id = self.fresh_held_id();
        self.hold_with_id(id, at, want, value);
    }

    /// Re-inserts `held` keeping its original `id` so active `BreakNode` links keep resolving.
    pub(super) fn rehold(&mut self, held: HeldArgument) {
        let id = held.id;
        let idx = self.held.len();
        self.held.push(held);
        self.held_index.insert(id, idx);
        self.record(Undo::Held { id });
    }

    /// Returns the checked result of the live held argument with `id`, in O(1).
    pub(super) fn held_value(&self, id: u32) -> Option<&Checked> {
        let &idx = self.held_index.get(&id)?;
        Some(&self.held[idx].value)
    }

    /// Returns a mutable reference to the `Ok` expression of the held argument with `id`, in O(1).
    pub(super) fn held_expr_mut(&mut self, id: u32) -> Option<&mut tir::Expr> {
        let &idx = self.held_index.get(&id)?;
        self.held[idx].value.as_mut().ok()
    }

    /// Whether no held argument remains unplaced in the table.
    pub(super) fn held_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Whether any held argument still in the table encloses `at`.
    pub(super) fn held_contains_span(&self, at: Span) -> bool {
        self.held
            .iter()
            .any(|held| held.at.start() <= at.start() && at.end() <= held.at.end())
    }

    /// Returns how many held arguments remain in the table.
    pub(super) fn held_len(&self) -> usize {
        self.held.len()
    }

    /// Removes and returns held arguments at the sorted, disjoint index `ranges`.
    pub(super) fn drop_held_ranges(
        &mut self,
        ranges: &[std::ops::Range<usize>],
    ) -> Vec<HeldArgument> {
        let Some(first) = ranges.first().map(|r| r.start) else {
            return Vec::new();
        };
        let mut dropped = Vec::new();
        let mut kept = Vec::new();
        let mut next_range = 0;
        for (offset, held) in self.held.split_off(first).into_iter().enumerate() {
            #[cfg(test)]
            DROP_HELD_STEPS.set(DROP_HELD_STEPS.get() + 1);
            let idx = first + offset;
            if next_range < ranges.len() && idx >= ranges[next_range].end {
                next_range += 1;
            }
            if next_range < ranges.len() && idx >= ranges[next_range].start {
                self.held_index.remove(&held.id);
                dropped.push(held);
            } else {
                kept.push(held);
            }
        }
        let start = self.held.len();
        self.held.extend(kept);
        for (idx, h) in self.held.iter().enumerate().skip(start) {
            self.held_index.insert(h.id, idx);
        }
        dropped
    }

    /// Splits held arguments into ready and dropped batches, keeping waiting entries in the list.
    /// Each `Ready` entry updates its `want` to the returned type. With `within`, this checks
    /// only entries inside that span. A join checks its members just before it, so those are the
    /// last entries in the list.
    pub(super) fn take_held_ready(
        &mut self,
        within: Option<Span>,
        mut ready: impl FnMut(&Self, Type) -> HeldReady,
    ) -> (Vec<HeldArgument>, Vec<HeldArgument>) {
        let inside = |held: &HeldArgument| {
            within.is_none_or(|span| span.start() <= held.at.start() && held.at.end() <= span.end())
        };
        let from = (self.held.iter().rposition(|held| !inside(held))).map_or(0, |i| i + 1);
        if from == self.held.len() {
            return (Vec::new(), Vec::new());
        }
        let mut known = Vec::new();
        let mut dropped = Vec::new();
        let mut open = Vec::new();
        let candidates = self.held.split_off(from);
        for mut held in candidates {
            let resolved = self.resolve(held.want);
            match ready(self, resolved) {
                HeldReady::Ready(want) => {
                    self.held_index.remove(&held.id);
                    held.want = want;
                    known.push(held);
                }
                HeldReady::Drop => {
                    self.held_index.remove(&held.id);
                    dropped.push(held);
                }
                HeldReady::Wait => open.push(held),
            }
        }
        let start = self.held.len();
        self.held.extend(open);
        for (idx, h) in self.held.iter().enumerate().skip(start) {
            self.held_index.insert(h.id, idx);
        }
        (known, dropped)
    }

    /// The open call at `at`, if any.
    pub(super) fn open_at_span(&self, at: Span) -> Option<OpenCall> {
        self.open_spans.get(&at).copied().map(OpenCall)
    }

    /// Drops the open form of the call at `at`: the call is closed only.
    pub(super) fn forget_open(&mut self, at: Span) {
        let was = self.open_spans.remove(&at);
        self.record(Undo::Open {
            at,
            was,
            added: false,
        });
    }

    /// Notes that the open form of the call at `at` settled.
    pub(super) fn settle(&mut self, at: Span) {
        if self.settled.insert(at) {
            self.record(Undo::Settled { at });
        }
    }

    /// Whether the open form of the call at `at` settled.
    pub(super) fn settled(&self, at: Span) -> bool {
        self.settled.contains(&at)
    }

    /// The open call that the call node `e` is, if it has an open form and has not settled.
    pub(super) fn open_call(&self, e: &tir::Expr) -> Option<OpenCall> {
        if self.settled.contains(&e.span) {
            return None;
        }
        let call = matches!(
            e.kind,
            ExprKind::Call { .. } | ExprKind::Struct { .. } | ExprKind::Variant { .. }
        );
        let index = self.open_spans.get(&e.span).copied();
        index.filter(|_| call).map(OpenCall)
    }

    /// What the open form of `call` needs.
    pub(super) fn open_entry(&self, call: OpenCall) -> &OpenEntry {
        &self.opens[call.0]
    }

    /// `open_entry`, to change.
    pub(super) fn open_entry_mut(&mut self, call: OpenCall) -> &mut OpenEntry {
        &mut self.opens[call.0]
    }

    /// Each call that has an open form and has not settled, in source order.
    pub(super) fn unsettled_opens(&self) -> Vec<OpenCall> {
        let mut opens: Vec<(Span, usize)> = (self.open_spans.iter())
            .filter(|(at, _)| !self.settled.contains(at))
            .map(|(&at, &index)| (at, index))
            .collect();
        opens.sort_unstable_by_key(|&(at, _)| (at.start(), at.end()));
        opens
            .into_iter()
            .map(|(_, index)| OpenCall(index))
            .collect()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn fresh_id(&mut self, kind: Kind, origin: Span) -> u32 {
        self.fresh_id_with_local(kind, origin, LocalKind::NonLocal)
    }

    fn fresh_id_with_local(&mut self, kind: Kind, origin: Span, local: LocalKind) -> u32 {
        #[cfg(test)]
        MADE.set(MADE.get() + 1);
        let id = self.sets.push(kind, local);
        self.slots.push(Slot {
            next: id,
            origin,
            literal_origin: None,
            owner: None,
            int_use: None,
            bound_use: None,
            literals: Vec::new(),
            waiting: Vec::new(),
        });
        self.touch(id);
        id
    }

    /// A new variable of `kind`, made at `origin`. Its type is `Infer(id)`.
    pub(super) fn fresh(&mut self, kind: Kind, origin: Span) -> Type {
        Type::intern(TypeKind::Infer(InferId(self.fresh_id(kind, origin))))
    }

    /// A new `Any` variable for a deferred-join placeholder at `origin`.
    pub(super) fn fresh_deferred_join(&mut self, origin: Span) -> Type {
        let id = self.fresh_id_with_local(Kind::Any, origin, LocalKind::DeferredJoin);
        Type::intern(TypeKind::Infer(InferId(id)))
    }

    /// A new `Any` variable from a source literal (`[]` or `None`) at `origin`.
    pub(super) fn fresh_literal(&mut self, literal: Literal, origin: Span) -> Type {
        let id = self.fresh_id(Kind::Any, origin);
        self.slots[id as usize].literal_origin = Some(LiteralOrigin {
            span: origin,
            literal,
        });
        Type::intern(TypeKind::Infer(InferId(id)))
    }

    /// Keeps `check` for the `Int` variable `var`, which has no type yet: it reports when the
    /// variable gets one, and once however many variables unify with it.
    pub(super) fn literal(&mut self, var: Type, check: LiteralCheck) {
        let TypeKind::Infer(id) = var.kind() else {
            debug_assert!(false, "a literal check should wait for a variable");
            return;
        };
        let root = self.find(id.0);
        let known = self.sets.root(root);
        debug_assert!(
            known.bound.is_none(),
            "a literal check should wait for a variable with no type"
        );
        self.slots[id.0 as usize]
            .literals
            .push(LiteralEntry::Literal(check));
        self.record(Undo::Literal { at: id.0 });
        let start = check.negative.unwrap_or(check.span).start();
        if known
            .earliest_literal
            .is_none_or(|cur| start < cur.negative.unwrap_or(cur.span).start())
        {
            let stamp = self.sets.set_root(
                root,
                Root {
                    earliest_literal: Some(check),
                    ..known
                },
            );
            self.record(Undo::EarliestLiteral {
                root,
                was: known.earliest_literal,
                stamp,
            });
        }
    }

    /// Keeps a waiting E0042 check at `at` for unary `-` on the open `Int` variable `var`.
    pub(super) fn negation(&mut self, var: Type, at: Span) {
        let TypeKind::Infer(id) = var.kind() else {
            debug_assert!(false, "a negation check should wait for a variable");
            return;
        };
        let root = self.find(id.0);
        debug_assert!(
            self.sets.root(root).bound.is_none(),
            "a negation check should wait for a variable with no type"
        );
        // Chained negations (`let m = -n; let k = -m`) share one root and report once.
        if self.slots[root as usize]
            .literals
            .iter()
            .any(|entry| matches!(entry, LiteralEntry::Negation(_)))
        {
            return;
        }
        self.slots[root as usize]
            .literals
            .push(LiteralEntry::Negation(at));
        self.record(Undo::Literal { at: root });
    }

    /// Keeps the single-rounded `f32` value for the open `Float` literal at `span`.
    pub(super) fn float_literal(&mut self, var: Type, span: Span, f32_val: f32) {
        // Each span maps to one immutable literal, so overwrites are idempotent without `Undo`.
        self.open_f32_values.insert(span, f32_val);
        let TypeKind::Infer(id) = var.kind() else {
            debug_assert!(false, "a float literal check should wait for a variable");
            return;
        };
        let root = self.find(id.0);
        debug_assert!(
            self.sets.root(root).bound.is_none(),
            "a float literal check should wait for a variable with no type"
        );
        self.slots[id.0 as usize]
            .literals
            .push(LiteralEntry::Float {
                span,
                f32_bits: f32_val.to_bits(),
            });
        self.record(Undo::Literal { at: id.0 });
    }

    /// Returns the single-rounded `f32` value recorded for an open float literal at `span`.
    pub(super) fn open_f32(&self, span: Span) -> Option<f32> {
        self.open_f32_values.get(&span).copied()
    }

    /// Keeps the obligation `id`, which needs `ty` to hold no open variable: it is ready when the
    /// last one gets its type, or now when `ty` holds none.
    pub(super) fn obligation(&mut self, ty: Type, id: ObligationId) {
        let resolved = self.resolve(ty);
        let roots = self.open_roots(resolved);
        if roots.is_empty() {
            self.ready.push(Waiting::Obligation { id, ty: resolved });
            return;
        }
        let ob_idx = self.obligations.len();
        self.obligations.push(Obligation {
            ty,
            id,
            done: false,
            at: 0,
            roots,
            any_cursor: 0,
            int_cursor: 0,
            dirty_any: false,
        });
        // `roots` came fresh from `open_roots(resolved)`, so every entry is unbound and no refill
        // or cursor undo entry is recorded.
        let (at, _) = self.next_watch_root(ob_idx, false);
        let at = at.expect("non-empty open roots should yield a watch root");
        self.obligations[ob_idx].at = at;
        self.slots[at as usize].waiting.push(ob_idx);
        self.record(Undo::Obligation { at });
        if self.track_final {
            self.final_added.push(ob_idx);
        }
    }

    fn inspect_obligation_root(&self, candidate: u32) -> (u32, Root) {
        #[cfg(test)]
        OBLIGATION_ROOT_VISITS.set(OBLIGATION_ROOT_VISITS.get() + 1);
        let root = self.find(candidate);
        (root, self.sets.root(root))
    }

    fn refill_obligation_roots(
        &mut self,
        ob_idx: usize,
        (was_any, was_int, was_dirty): (usize, usize, bool),
    ) {
        let ty = self.obligations[ob_idx].ty;
        let resolved = self.resolve(ty);
        let new_roots = self.open_roots(resolved);
        let ob = &mut self.obligations[ob_idx];
        let was_roots = std::mem::replace(&mut ob.roots, new_roots);
        ob.any_cursor = 0;
        ob.int_cursor = 0;
        ob.dirty_any = false;
        self.record(Undo::Refill {
            obligation: ob_idx,
            was_roots,
            was_any,
            was_int,
            was_dirty,
        });
    }

    /// Scans `any_cursor` for an unbound `Kind::Any` root, refilling once if `dirty_any` is set.
    fn scan_any_cursor(
        &mut self,
        ob_idx: usize,
        saved: &mut (usize, usize, bool),
        refilled: &mut bool,
    ) -> Option<u32> {
        loop {
            while self.obligations[ob_idx].any_cursor < self.obligations[ob_idx].roots.len() {
                let idx = self.obligations[ob_idx].any_cursor;
                self.obligations[ob_idx].any_cursor = idx + 1;
                let candidate = self.obligations[ob_idx].roots[idx];
                let (root, known) = self.inspect_obligation_root(candidate);
                if known.bound.is_none() {
                    if known.kind == Kind::Any {
                        return Some(root);
                    }
                } else if known.bound.is_some_and(Type::holds_infer) {
                    self.obligations[ob_idx].dirty_any = true;
                }
            }
            if !*refilled && self.obligations[ob_idx].dirty_any {
                self.refill_obligation_roots(ob_idx, *saved);
                *saved = (0, 0, false);
                *refilled = true;
                continue;
            }
            return None;
        }
    }

    /// Advances only `any_cursor` on `ob_idx` looking for an unbound `Kind::Any` root.
    fn advance_any_cursor(&mut self, ob_idx: usize) -> (Option<u32>, (usize, usize, bool)) {
        let mut saved = {
            let ob = &self.obligations[ob_idx];
            (ob.any_cursor, ob.int_cursor, ob.dirty_any)
        };
        let mut refilled = false;
        let found = self.scan_any_cursor(ob_idx, &mut saved, &mut refilled);
        (found, saved)
    }

    /// Advances watch cursors on `ob_idx`, preferring unbound `Kind::Any` roots before `Int` roots.
    fn next_watch_root(
        &mut self,
        ob_idx: usize,
        introduced_open: bool,
    ) -> (Option<u32>, (usize, usize, bool)) {
        let mut saved = {
            let ob = &self.obligations[ob_idx];
            (ob.any_cursor, ob.int_cursor, ob.dirty_any)
        };
        if introduced_open {
            self.obligations[ob_idx].dirty_any = true;
        }
        let mut refilled = false;
        loop {
            if let Some(root) = self.scan_any_cursor(ob_idx, &mut saved, &mut refilled) {
                return (Some(root), saved);
            }
            while self.obligations[ob_idx].int_cursor < self.obligations[ob_idx].roots.len() {
                let idx = self.obligations[ob_idx].int_cursor;
                self.obligations[ob_idx].int_cursor = idx + 1;
                let candidate = self.obligations[ob_idx].roots[idx];
                let (root, known) = self.inspect_obligation_root(candidate);
                if known.bound.is_none() {
                    return (Some(root), saved);
                }
                debug_assert!(
                    !known.bound.is_some_and(Type::holds_infer),
                    "any_cursor should already have refilled any open-bound root"
                );
            }
            if !refilled {
                self.refill_obligation_roots(ob_idx, saved);
                saved = (0, 0, false);
                refilled = true;
                continue;
            }
            return (None, saved);
        }
    }

    /// The obligations that still wait for a variable, in the order that they were made.
    pub(super) fn left_waiting(&self) -> Vec<ObligationId> {
        (self.obligations.iter())
            .filter(|obligation| !obligation.done)
            .map(|obligation| obligation.id)
            .collect()
    }

    /// The checks that became ready since `from`, which is still open.
    pub(super) fn ready_since(&self, from: Snapshot) -> Vec<Waiting> {
        self.ready[from.ready..].to_vec()
    }

    /// A mark to `rollback` to, or to `keep`. Each snapshot ends with one of the two.
    pub(super) fn snapshot(&self) -> Snapshot {
        #[cfg(test)]
        SNAPSHOTS.set(SNAPSHOTS.get() + 1);
        let open = self.open.get() + 1;
        self.open.set(open);
        Snapshot {
            open,
            log: self.log.len(),
            ready: self.ready.len(),
            memo: self.rebuilt.borrow().log.len(),
            local_memo: self.local_holds.borrow().log.len(),
            final_bound: self.final_bound.len(),
            int_woken: self.int_woken.len(),
            final_done: self.final_done.len(),
            final_added: self.final_added.len(),
            final_unions: self.final_unions.len(),
        }
    }

    /// Removes each union, bind and queued check since `to`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per undo entry, so rollback reads in one place"
    )]
    pub(super) fn rollback(&mut self, to: Snapshot) {
        let unchanged = self.log.len() == to.log;
        while self.log.len() > to.log {
            match self
                .log
                .pop()
                .expect("the log should hold an entry above the mark")
            {
                Undo::Union {
                    child,
                    root,
                    was,
                    stamps,
                } => {
                    self.sets.restore_root(root, was, stamps.1);
                    self.sets.unlink(child, stamps.0);
                    self.swap_next(root, child);
                }
                Undo::Bind { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        bound: None,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Poison { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        poisoned: false,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Reported { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        reported: false,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Done { obligation } => self.obligations[obligation].done = false,
                Undo::Literal { at } => {
                    self.slots[at as usize].literals.pop();
                }
                Undo::Obligation { at } => {
                    self.slots[at as usize].waiting.pop();
                    self.obligations.pop();
                }
                Undo::Move {
                    obligation,
                    from,
                    to,
                    was_any,
                    was_int,
                    was_dirty,
                } => {
                    self.slots[to as usize].waiting.pop();
                    let ob = &mut self.obligations[obligation];
                    ob.at = from;
                    ob.any_cursor = was_any;
                    ob.int_cursor = was_int;
                    ob.dirty_any = was_dirty;
                }
                Undo::Cursors {
                    obligation,
                    was_any,
                    was_int,
                    was_dirty,
                } => {
                    let ob = &mut self.obligations[obligation];
                    ob.any_cursor = was_any;
                    ob.int_cursor = was_int;
                    ob.dirty_any = was_dirty;
                }
                Undo::Refill {
                    obligation,
                    was_roots,
                    was_any,
                    was_int,
                    was_dirty,
                } => {
                    let ob = &mut self.obligations[obligation];
                    ob.roots = was_roots;
                    ob.any_cursor = was_any;
                    ob.int_cursor = was_int;
                    ob.dirty_any = was_dirty;
                }
                Undo::Settled { at } => {
                    self.settled.remove(&at);
                }
                Undo::Held { id } => {
                    if let Some(i) = self.held_index.remove(&id) {
                        self.held.remove(i);
                        for (idx, h) in self.held.iter().enumerate().skip(i) {
                            self.held_index.insert(h.id, idx);
                        }
                    }
                }
                Undo::Open { at, was, added } => {
                    if added {
                        self.opens.pop();
                    }
                    match was {
                        Some(index) => self.open_spans.insert(at, index),
                        None => self.open_spans.remove(&at),
                    };
                }
                Undo::Local { root, was, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        local: was,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::LocalMemo { ty, was } => match was {
                    Some(prev) => {
                        self.local_marked.insert(ty, prev);
                    }
                    None => {
                        self.local_marked.remove(&ty);
                    }
                },
                Undo::Close { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        kind: Kind::Int,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Touch => {
                    self.touched.pop();
                }
                Undo::TakeTouched(removed) => {
                    self.touched.extend(removed);
                }
                Undo::PushTouched(count) => {
                    self.touched.truncate(self.touched.len() - count);
                }
                Undo::Owner { root, was } => {
                    self.slots[root as usize].owner = was;
                }
                Undo::IntUse { root, was } => {
                    self.slots[root as usize].int_use = was;
                }
                Undo::BoundUse { root, was } => {
                    self.slots[root as usize].bound_use = was;
                }
                Undo::Conflict { root, was, stamp } => {
                    self.sets.restore_root(root, was, stamp);
                }
                Undo::EarliestLiteral { root, was, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        earliest_literal: was,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::PendingOwner => {
                    self.pending_owners.pop();
                }
                Undo::LiteralOrigin { root, was } => {
                    self.slots[root as usize].literal_origin = was;
                }
                Undo::PendingLiteralOrigin { local } => {
                    if local {
                        self.pending_local_origins.pop();
                    } else {
                        self.pending_non_local_origins.pop();
                    }
                }
            }
        }
        self.ready.truncate(to.ready);
        self.final_bound.truncate(to.final_bound);
        self.int_woken.truncate(to.int_woken);
        self.final_done.truncate(to.final_done);
        self.final_added.truncate(to.final_added);
        self.final_unions.truncate(to.final_unions);
        let memo = &mut *self.rebuilt.borrow_mut();
        if unchanged && to.open == 1 {
            // Nothing changed since the outermost snapshot opened, so every cached rebuild stays
            // valid at this table state.
            memo.log.clear();
        } else if unchanged {
            // Keep these entries in `memo.log` so an enclosing snapshot still undoes them if it
            // rolls back after mutating the table.
        } else {
            for (open, ty, was) in memo.log.drain(to.memo..).rev() {
                match was {
                    Some(entry) => memo.maps[open].insert(ty, entry),
                    None => memo.maps[open].remove(&ty),
                };
            }
        }
        let local_memo = &mut *self.local_holds.borrow_mut();
        for (ty, was) in local_memo.log.drain(to.local_memo..).rev() {
            match was {
                Some(entry) => local_memo.map.insert(ty, entry),
                None => local_memo.map.remove(&ty),
            };
        }
        self.close(to.open);
    }

    /// Ends the snapshot `to` and keeps what happened since. The checks that became ready are
    /// returned when no outer snapshot is open, and stay queued for the outer one otherwise.
    #[must_use = "a check that was waiting for a type must be reported"]
    fn keep(&mut self, to: Snapshot) -> Vec<Waiting> {
        debug_assert!(to.log <= self.log.len(), "a snapshot should end once");
        self.close(to.open);
        if self.open.get() == 0 {
            self.log.clear();
            self.rebuilt.borrow_mut().log.clear();
            self.local_holds.borrow_mut().log.clear();
            std::mem::take(&mut self.ready)
        } else {
            Vec::new()
        }
    }

    fn close(&self, to_open: usize) {
        let open = self.open.get();
        debug_assert!(open > 0, "a snapshot should be open to end it");
        debug_assert_eq!(
            open, to_open,
            "a nested snapshot should end before its outer snapshot"
        );
        self.open.set(open.saturating_sub(1));
    }

    /// Each variable in `ty` reports nothing more: a failed use reached it.
    pub(super) fn poison(&mut self, ty: Type) {
        for root in self.open_roots(ty) {
            self.poison_root(root);
        }
    }

    /// Marks each open `Any` variable in `ty` as poisoned, skipping types in `seen`.
    /// Calls `on_poisoned` for each previously unreported and unpoisoned `Any` root.
    pub(super) fn poison_any_in(
        &mut self,
        ty: Type,
        seen: &mut FxHashSet<Type>,
        mut on_poisoned: impl FnMut(u32),
    ) {
        for root in self.open_roots_in(ty, seen) {
            let known = self.sets.root(root);
            if known.kind == Kind::Any {
                let was_live = !known.poisoned && !known.reported;
                self.poison_root(root);
                if was_live {
                    on_poisoned(root);
                }
            }
        }
    }

    /// Each open `Any` variable in `ty` reports nothing more.
    pub(super) fn poison_any(&mut self, ty: Type) {
        self.poison_any_in(ty, &mut FxHashSet::default(), |_| {});
    }

    /// Each non-local variable in `ty` reports nothing more.
    pub(super) fn poison_non_local(&mut self, ty: Type) {
        if !self.holds_non_local(ty) {
            return;
        }
        for root in self.open_roots(ty) {
            if !self.sets.root(root).of_local() {
                self.poison_root(root);
            }
        }
    }

    /// Each non-local or deferred-join variable in `ty` reports nothing more; user locals keep
    /// reporting.
    pub(super) fn poison_deferred_join(&mut self, ty: Type) {
        for root in self.open_roots(ty) {
            if self.sets.root(root).local != LocalKind::UserLocal {
                self.poison_root(root);
            }
        }
    }

    /// `unsettled_roots`, excluding variables that belong to an open local.
    pub(super) fn unsettled_non_local_roots(&self, ty: Type) -> Vec<u32> {
        if !self.holds_non_local_any(ty) {
            return Vec::new();
        }
        let mut roots = self.open_roots(ty);
        roots.retain(|&root| {
            let known = self.sets.root(root);
            known.kind == Kind::Any && !known.poisoned && !known.reported && !known.of_local()
        });
        roots
    }

    /// The first source of each open `Any` variable in `ty` that no failed use reached, which
    /// `write_back` would report, in source order. Each one is poisoned, so that it reports once.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn unsettled(&mut self, ty: Type) -> Vec<Unsettled> {
        self.collect_unsettled(ty, false)
    }

    /// `unsettled`, excluding variables that belong to an open local.
    pub(super) fn unsettled_non_local(&mut self, ty: Type) -> Vec<Unsettled> {
        if !self.holds_non_local_any(ty) {
            return Vec::new();
        }
        self.collect_unsettled(ty, true)
    }

    /// Returns the first source of each unsettled `Any` variable on an open local that
    /// `write_back_with_locals` did not visit, in source order. A failed expression can drop its
    /// TIR subtree before write-back. Each returned variable is poisoned so that it reports once.
    pub(super) fn drain_unsettled_locals(&mut self) -> Vec<Unsettled> {
        let mut found = Vec::new();
        let count = u32::try_from(self.slots.len()).expect("variable count should fit in u32");
        for id in 0..count {
            let root = self.find(id);
            if root != id {
                continue;
            }
            let known = self.sets.root(root);
            if known.bound.is_none()
                && known.kind == Kind::Any
                && known.of_local()
                && !known.poisoned
                && !known.reported
            {
                found.push(self.unsettled_entry(root, true));
                self.poison_root(root);
            }
        }
        dedup_unsettled(&mut found);
        found
    }

    fn collect_unsettled(&mut self, ty: Type, skip_local: bool) -> Vec<Unsettled> {
        let mut found = Vec::new();
        for root in self.open_roots(ty) {
            let known = self.sets.root(root);
            let skip = skip_local && known.of_local();
            if known.kind == Kind::Any && !known.poisoned && !known.reported && !skip {
                found.push(self.unsettled_entry(root, !skip_local));
                self.poison_root(root);
            }
        }
        dedup_unsettled(&mut found);
        found
    }

    /// Builds the `Unsettled` entry for `root`, preferring its earliest source literal origin.
    fn unsettled_entry(&mut self, root: u32, include_local: bool) -> Unsettled {
        self.flush_pending_literal_origins(include_local);
        if let Some(lit) = self.slots[self.find(root) as usize].literal_origin {
            Unsettled {
                origin: lit.span,
                literal: Some(lit.literal),
            }
        } else {
            Unsettled {
                origin: self.first_origin(root),
                literal: None,
            }
        }
    }

    /// The roots of the open non-local variables in `ty`, each once, in walk order.
    pub(super) fn non_local_open_roots(&self, ty: Type) -> Vec<u32> {
        if !self.holds_non_local(ty) {
            return Vec::new();
        }
        let mut roots = self.open_roots(ty);
        roots.retain(|&root| !self.sets.root(root).of_local());
        roots
    }

    /// Whether each open `Any` variable in `ty` (or each open variable when `ty` holds no open
    /// `Any`) was already reported or poisoned. `false` when `ty` holds no open variable.
    pub(super) fn reported_open(&self, ty: Type) -> bool {
        let roots = self.open_roots(ty);
        if roots.is_empty() {
            return false;
        }
        let mut has_any = false;
        let mut all_any_done = true;
        let mut all_poisoned = true;
        for &root in &roots {
            let known = self.sets.root(root);
            if known.kind == Kind::Any {
                has_any = true;
                all_any_done &= known.poisoned || known.reported;
            }
            all_poisoned &= known.poisoned;
        }
        if has_any { all_any_done } else { all_poisoned }
    }

    /// Whether any type in `tys` holds an open variable that already reported an error.
    pub(super) fn slice_reported_open(&self, tys: &[Type]) -> bool {
        tys.iter().any(|&ty| self.reported_open(ty))
    }

    /// Whether either type holds an open variable that already reported an error.
    pub(super) fn pair_reported_open(&self, a: Type, b: Type) -> bool {
        self.slice_reported_open(&[a, b])
    }

    /// Marks each open `Any` variable in `ty` as reported without poisoning it against later
    /// settling uses.
    pub(super) fn mark_reported(&mut self, ty: Type) {
        if !ty.holds_infer() {
            return;
        }
        for root in self.open_roots(ty) {
            let known = self.sets.root(root);
            if known.kind == Kind::Any && !known.reported {
                let stamp = self.sets.set_root(
                    root,
                    Root {
                        reported: true,
                        ..known
                    },
                );
                self.record(Undo::Reported { root, stamp });
            }
        }
    }

    /// First unreported, unpoisoned open `Any` root in `ty` that belongs to a local, with its
    /// earliest `LocalOwner`.
    pub(super) fn first_open_any_owner(&mut self, ty: Type) -> Option<(u32, LocalOwner)> {
        self.flush_pending_owners();
        for root in self.open_roots(ty) {
            let known = self.sets.root(root);
            if known.kind == Kind::Any
                && !known.reported
                && !known.poisoned
                && let Some(owner) = self.slots[root as usize].owner
            {
                return Some((root, owner));
            }
        }
        None
    }

    /// Propagates deferred `(ty, owner)` pairs in ascending declaration order so every reachable
    /// root holds the earliest local owner while visiting each type at most once.
    fn flush_pending_owners(&mut self) {
        if self.pending_owners.is_empty() {
            return;
        }
        let pending = if self.open.get() == 0 {
            std::mem::take(&mut self.pending_owners)
        } else {
            self.pending_owners.clone()
        };
        let mut earliest: FxHashMap<Type, LocalOwner> = FxHashMap::default();
        for (ty, owner) in pending {
            earliest
                .entry(ty)
                .and_modify(|prev| {
                    if owner.decl.start() < prev.decl.start() {
                        *prev = owner;
                    }
                })
                .or_insert(owner);
        }
        let mut work: Vec<(Type, LocalOwner)> = earliest.into_iter().collect();
        work.sort_by_key(|&(_, owner)| owner.decl.start());
        let mut visited: FxHashSet<Type> = FxHashSet::default();
        let mut stack: Vec<Type> = Vec::new();
        for (ty, owner) in work {
            stack.push(ty);
            while let Some(cur) = stack.pop() {
                if !cur.holds_infer() || !visited.insert(cur) {
                    continue;
                }
                if let TypeKind::Infer(id) = cur.kind() {
                    let root = self.find(id.0);
                    self.set_owner(root, owner);
                    if let Some(bound) = self.sets.root(root).bound {
                        stack.push(bound);
                    }
                } else {
                    for_each_open_child(cur, |child| stack.push(child));
                }
            }
        }
    }

    /// Updates `root`'s earliest literal origin when `origin` starts earlier in the source.
    /// Returns `true` when `root` changed.
    fn set_literal_origin(&mut self, root: u32, origin: LiteralOrigin) -> bool {
        let slot = &mut self.slots[root as usize];
        if slot
            .literal_origin
            .is_some_and(|existing| existing.span.start() <= origin.span.start())
        {
            return false;
        }
        let was = slot.literal_origin;
        slot.literal_origin = Some(origin);
        self.record(Undo::LiteralOrigin { root, was });
        true
    }

    /// Propagates deferred `(ty, origin)` pairs in ascending source order so every reachable root
    /// holds the earliest literal origin while visiting each type at most once.
    fn flush_pending_literal_origins(&mut self, include_local: bool) {
        if self.pending_non_local_origins.is_empty()
            && (!include_local || self.pending_local_origins.is_empty())
        {
            return;
        }
        let mut pending = if self.open.get() == 0 {
            std::mem::take(&mut self.pending_non_local_origins)
        } else {
            self.pending_non_local_origins.clone()
        };
        if include_local {
            if self.open.get() == 0 {
                pending.append(&mut self.pending_local_origins);
            } else {
                pending.extend_from_slice(&self.pending_local_origins);
            }
        }
        let mut earliest: FxHashMap<Type, LiteralOrigin> = FxHashMap::default();
        for (ty, origin) in pending {
            earliest
                .entry(ty)
                .and_modify(|prev| {
                    if origin.span.start() < prev.span.start() {
                        *prev = origin;
                    }
                })
                .or_insert(origin);
        }
        let mut work: Vec<(Type, LiteralOrigin)> = earliest.into_iter().collect();
        sort_work_by_origin_start(&mut work);
        let mut visited: FxHashSet<Type> = FxHashSet::default();
        let mut stack: Vec<Type> = Vec::new();
        for (ty, origin) in work {
            stack.push(ty);
            while let Some(cur) = stack.pop() {
                if !cur.holds_infer() || !visited.insert(cur) {
                    continue;
                }
                #[cfg(test)]
                LITERAL_ORIGIN_FLUSH_STEPS.set(LITERAL_ORIGIN_FLUSH_STEPS.get() + 1);
                if !include_local && !self.holds_non_local(cur) {
                    self.pending_local_origins.push((cur, origin));
                    self.record(Undo::PendingLiteralOrigin { local: true });
                    continue;
                }
                if let TypeKind::Infer(id) = cur.kind() {
                    let root = self.find(id.0);
                    if self.set_literal_origin(root, origin)
                        && let Some(bound) = self.sets.root(root).bound
                    {
                        stack.push(bound);
                    }
                } else {
                    for_each_open_child(cur, |child| stack.push(child));
                }
            }
        }
    }

    /// The earliest literal origin of `root`, if any.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn literal_origin(&mut self, root: u32) -> Option<LiteralOrigin> {
        self.flush_pending_literal_origins(true);
        self.slots[self.find(root) as usize].literal_origin
    }

    /// Whether the set of `root` is already poisoned.
    pub(super) fn is_root_poisoned(&self, root: u32) -> bool {
        self.sets.root(self.find(root)).poisoned
    }

    /// Placeholder type spelling for `ty` in an E0050-at-use help message.
    pub(super) fn open_placeholder(&self, ty: Type) -> &'static str {
        match self.shallow(ty).kind() {
            TypeKind::Array(_) => "[...]",
            TypeKind::Optional(_) => "...?",
            TypeKind::Infer(_)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..) => "...",
        }
    }

    /// Literal hint (`[]` or `None`) from an open type's outer shape or tracked literal origin.
    pub(super) fn open_literal_hint(&mut self, ty: Type) -> Option<Literal> {
        match self.shallow(ty).kind() {
            TypeKind::Array(_) => Some(Literal::EmptyArray),
            TypeKind::Optional(_) => Some(Literal::None),
            TypeKind::Infer(_)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..) => {
                self.flush_pending_literal_origins(self.holds_local(ty));
                self.open_roots(ty)
                    .into_iter()
                    .filter_map(|root| self.slots[root as usize].literal_origin)
                    .min_by_key(|origin| origin.span.start())
                    .map(|origin| origin.literal)
            }
        }
    }

    /// Whether `ty` holds at least one non-local open variable and each one is poisoned.
    pub(super) fn reported_open_non_local(&self, ty: Type) -> bool {
        if !self.holds_non_local(ty) {
            return false;
        }
        let roots = self.non_local_open_roots(ty);
        (roots.iter()).all(|&root| self.sets.root(root).poisoned)
    }

    fn poison_root(&mut self, root: u32) {
        let known = self.sets.root(root);
        if !known.poisoned {
            let stamp = self.sets.set_root(
                root,
                Root {
                    poisoned: true,
                    ..known
                },
            );
            self.record(Undo::Poison { root, stamp });
        }
    }

    /// The root of `id`'s set. Outside a snapshot it halves the path as it goes; inside one, a
    /// halved path could outlive the union it went through, so it only reads: the union by size
    /// keeps the paths short.
    fn find(&self, mut id: u32) -> u32 {
        let halving = self.open.get() == 0;
        loop {
            let parent = self.sets.parent(id);
            if parent == id {
                return id;
            }
            if halving {
                let grand = self.sets.parent(parent);
                self.sets.halve(id, grand);
                id = grand;
            } else {
                id = parent;
            }
        }
    }

    fn swap_next(&mut self, a: u32, b: u32) {
        let (next_a, next_b) = (self.slots[a as usize].next, self.slots[b as usize].next);
        self.slots[a as usize].next = next_b;
        self.slots[b as usize].next = next_a;
    }

    fn record(&mut self, undo: Undo) {
        if self.open.get() > 0 {
            self.log.push(undo);
        }
    }

    /// The type of `ty` when it is a variable with a type. Else `ty` as it stands, where an open
    /// variable is the variable of its root.
    pub(super) fn shallow(&self, mut ty: Type) -> Type {
        while let TypeKind::Infer(id) = ty.kind() {
            let root = self.find(id.0);
            match self.sets.root(root).bound {
                Some(bound) => ty = bound,
                None => return Type::intern(TypeKind::Infer(InferId(root))),
            }
        }
        ty
    }

    /// The first origin in the source of the variables in the set of `root`.
    fn first_origin(&self, root: u32) -> Span {
        let mut at = root;
        let mut first = self.slots[root as usize].origin;
        loop {
            let slot = &self.slots[at as usize];
            if slot.origin.start() < first.start() {
                first = slot.origin;
            }
            at = slot.next;
            if at == root {
                return first;
            }
        }
    }

    /// The earliest local holding `root`, if any.
    pub(super) fn root_owner(&mut self, root: u32) -> Option<LocalOwner> {
        self.flush_pending_owners();
        self.slots[self.find(root) as usize].owner
    }

    /// The first settling use span for `ty` when `ty` is an inference variable, if any.
    pub(super) fn first_use_of(&self, ty: Type) -> Option<Span> {
        let TypeKind::Infer(id) = ty.kind() else {
            return None;
        };
        self.root_first_use(self.find(id.0))
    }

    /// The first use that gave `root` its current type or `Int` kind, if any.
    pub(super) fn root_first_use(&self, root: u32) -> Option<Span> {
        let root = self.find(root);
        let known = self.sets.root(root);
        let slot = &self.slots[root as usize];
        if let Some(bound) = known.bound {
            if bound == Type::I64 || bound == Type::F64 {
                slot.int_use.or(slot.bound_use)
            } else {
                slot.bound_use.or(slot.int_use)
            }
        } else if matches!(known.kind, Kind::Int | Kind::Integer | Kind::Float) {
            slot.int_use
        } else {
            None
        }
    }

    /// Earliest integer literal of a closed `Int` local root that no earlier use settled or
    /// narrowed. Used when an operator, comparison, or compound assignment mixes it with `f64`.
    pub(super) fn closed_int_literal(&self, ty: Type) -> Option<LiteralCheck> {
        let TypeKind::Infer(id) = self.shallow(ty).kind() else {
            return None;
        };
        let root = id.0;
        let known = self.sets.root(root);
        if known.kind != Kind::Integer || !known.of_local() || self.root_first_use(root).is_some() {
            return None;
        }
        known.earliest_literal
    }

    /// The conflict record index of `root`, if its uses have already disagreed.
    pub(super) fn root_conflict(&self, root: u32) -> Option<u32> {
        self.sets.root(self.find(root)).conflict
    }

    /// Transitions `root` to the conflicted state, unbinding it so later uses stay quiet or append
    /// groups to conflict record `id`.
    pub(super) fn set_conflict(&mut self, root: u32, id: u32) {
        let root = self.find(root);
        let was = self.sets.root(root);
        if let Some(old) = was.bound {
            self.poison(old);
        }
        let stamp = self.sets.set_root(
            root,
            Root {
                kind: Kind::Any,
                bound: None,
                poisoned: true,
                conflict: Some(id),
                ..was
            },
        );
        self.record(Undo::Conflict { root, was, stamp });
    }

    /// First conflicted open root reachable from `ty`, with its conflict record index.
    pub(super) fn first_conflict_in(&self, ty: Type) -> Option<(u32, u32)> {
        for root in self.open_roots(ty) {
            if let Some(id) = self.sets.root(root).conflict {
                return Some((root, id));
            }
        }
        None
    }
}
