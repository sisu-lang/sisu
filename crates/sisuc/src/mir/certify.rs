//! The certifier: it checks every function after the ownership pass, in debug builds, against
//! the spec's six rules. Each counted local has a set of states at each point: owned, empty,
//! borrowed or ended. A forward dataflow over blocks joins the sets by union.
//!
//! The dataflow is sparse, per local. Dominators come from Lengauer and Tarjan's algorithm.
//! A local's region is the blocks its scope block dominates, and its nodes are the blocks
//! that mention it, its `None` edge targets, its scope block and their iterated dominance
//! frontier within the region. Every other block of the region holds the set of its nearest
//! dominating node, so a node answers for the returns, the exits, the root's kills and, for a
//! local that borrows through a field or an element, the clobbers of the blocks it covers, with
//! range queries over the dominator tree's pre-order. The work per local is its nodes and their
//! edges, not the blocks between them.
//!
//! An owned or borrowed value that leaves its region is an error, so a cycle that leaks is
//! caught whether or not `Function::loops` records it.
//!
//! Rule 3 ends a borrow through an unstable place at any clobber (`Statement::clobbers`): one
//! through a `mut` field or an element (`Projection::stable`). Weak fields come in milestone 9,
//! and will be unstable.
//!
//! A borrowed parameter starts borrowed, and stays borrowed to the end: its root is the caller.
//! A call's arguments follow its own flags: a borrowed one is read in place, an owned one is
//! consumed.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::fmt;

use crate::tir;
use rustc_hash::{FxHashMap, FxHashSet};

pub(super) use self::graph::Graph;
use self::range::RangeMin;
pub(super) use self::tree::Tree;
use self::wavelet::Wavelet;
use super::effects::{self, Effect, MirState, borrowed_place, counted_value, root};
use super::{
    BinaryOp, BlockId, Const, Function, LocalId, Operand, Place, Projection, Rvalue, Statement,
    Terminator,
};

/// The first point where a function breaks a rule, and the local that breaks it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Violation {
    pub(crate) block: BlockId,
    pub(crate) local: LocalId,
    pub(crate) rule: Rule,
}

/// One variant per rule of the spec, and per region check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    /// A block that its scope block does not dominate mentions the local.
    Scope,
    /// Rule 1: a scope release of a local that may be borrowed or ended, another consume of
    /// one that may not be owned, or a consuming operand that reads a whole local in place and
    /// so hands on a reference the local keeps.
    Consume,
    /// Rule 2: a read of a local that may be empty or ended.
    Read,
    /// Rule 3: the root of the local's borrow is consumed, assigned, released or written while it
    /// is borrowed. A clobber (`Statement::clobbers`) happens while it borrows through a `mut`
    /// field or an element. Or a statement reads a root in place and then consumes, assigns or
    /// releases it.
    Borrow,
    /// Rule 4: a `return` where the local may be owned.
    Return,
    /// Rule 5: an assignment to a local that may be owned.
    Assign,
    /// Rule 3: a `take`, a store, a `push` or a `make_unique` writes through a local that may be
    /// borrowed and is not an object. An array or a string with a second holder is copied on
    /// write. A borrow holds no count, so the write would go into its root's value.
    WriteBorrowed,
    /// A `push` or a `make_unique` whose path holds a `Some` that no test proves: each needs a
    /// `TestPresent` of the path up to it, on a chain of present edges back from the write.
    Unproved,
    /// Rule 6: a `take` and the store to its place are not one pair in one block.
    Take,
    /// The borrow of a local that may be owned ends.
    End,
    /// A borrow reaches a `return`, or leaves the local's region, still borrowed. The check is
    /// by region: a missing `End` inside the region shows later, as `Borrow` at the root's
    /// kill (the scrutinee's scope release), and not at all before a `panic`.
    Unended,
    /// An owned value leaves the local's region: it can never be consumed.
    Escape,
    /// A token is released, consumed or read, or freed where it may be ended or borrowed; or a
    /// local that is not a token is freed or built into.
    Token,
    /// An `out` whose nearest call before it in the block, past only `release`s, `end`s and other
    /// `out`s, does not take its destination as the argument that the `out` names.
    Out,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Rule::Scope => "mentioned where its scope block does not dominate",
            Rule::Consume => "consumed where it may not own a reference",
            Rule::Read => "read where it may be empty or ended",
            Rule::Borrow => {
                "its borrow's root is consumed, assigned, released or written while it is \
                 borrowed, or a call, a counted write or a `make_unique` happens while it \
                 borrows through a `mut` field or an element"
            }
            Rule::Return => "may still own a reference at `return`",
            Rule::Assign => "assigned where it may own a reference",
            Rule::WriteBorrowed => {
                "a write goes into it while it is borrowed, and it is not an object"
            }
            Rule::Unproved => {
                "a write through `Some` that no presence test on a chain of present edges proves"
            }
            Rule::Take => "a `take` without exactly one store to its place in its block",
            Rule::End => "its borrow ends where it may own a reference",
            Rule::Unended => "still borrowed outside its arm",
            Rule::Escape => "may still own a reference where its scope ends",
            Rule::Token => {
                "a reuse token released, moved, read or freed twice, or a value that is not a \
                 token freed or built into"
            }
            Rule::Out => {
                "an `out` that does not follow the call that took its destination as a `mut` \
                 argument"
            }
        })
    }
}

/// The states a local may be in at a point, as bits; no bit is a point not reached yet.
pub(super) type States = u8;
pub(super) const OWNED: States = 1;
pub(super) const EMPTY: States = 2;
const BORROWED: States = 4;
/// The slot holds a pointer the local does not own: a borrow that ended, or a value that
/// `release x` or `release? x` freed. Unlike an empty slot, which holds the zero value wherever a
/// `release?` can read it (a flagged local), a scope release would free it.
const ENDED: States = 8;

/// No block, or no number.
const NONE: usize = usize::MAX;

/// Checks `function` after the ownership pass: the first violation, if any. Rule 6 is checked
/// first, then the statements that read a root in place and then kill it, then each counted
/// local in order.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn certify(function: &Function) -> Result<(), Violation> {
    certify_in(function, &[])
}

/// `certify` with the program's `functions`, which give the flags of a direct call's callee for
/// the `out` rule. With none, a direct call's `out` is not checked against its callee's flags.
pub(crate) fn certify_in(function: &Function, functions: &[Function]) -> Result<(), Violation> {
    outs(function, functions)?;
    regions(
        function,
        |_| true,
        true,
        true,
        |_, region, scratch, dfs| region.check(scratch, dfs, &mut |_, _| {}),
    )?;
    Ok(())
}

/// Each `out` marks the returned ownership of a `mut` argument of the call just before it. The
/// nearest call in its block must pass the `out`'s destination at the index that the `out` names.
/// Only `release`s, `end`s and other `out`s may come between them. Codegen tracks the in-out
/// slots of that call, so no other call may come between. The call must also flag that index, a
/// `DynCall` or `CallValue` in its `modes` and a direct call in its callee's `muts`: codegen
/// records an in-out slot for a flagged argument only.
fn outs(function: &Function, functions: &[Function]) -> Result<(), Violation> {
    for (b, block) in function.blocks.iter().enumerate() {
        // The arguments of the nearest call, and its `mut` flags when they are known.
        let mut call: Option<(&[Operand], Option<CallMuts<'_>>)> = None;
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign {
                    value:
                        Rvalue::Call {
                            func, args: passed, ..
                        },
                    ..
                } => {
                    call = Some((
                        passed,
                        functions
                            .get(func.0)
                            .map(|f| CallMuts::Flags(f.muts.as_slice())),
                    ));
                }
                Statement::Assign {
                    value:
                        Rvalue::DynCall {
                            args: passed,
                            modes,
                            ..
                        }
                        | Rvalue::CallValue {
                            args: passed,
                            modes,
                            ..
                        },
                    ..
                } => call = Some((passed, Some(CallMuts::Modes(modes.as_slice())))),
                Statement::Assign {
                    dest: Some(dest),
                    value: Rvalue::Out { index },
                } => {
                    let passed = call
                        .filter(|(_, muts)| muts.is_none_or(|muts| muts.is_mut(*index)))
                        .and_then(|(args, _)| args.get(*index))
                        .and_then(operand_place);
                    if passed != Some((*dest, &[])) {
                        return Err(Violation {
                            block: BlockId(b),
                            local: *dest,
                            rule: Rule::Out,
                        });
                    }
                }
                Statement::Release(_) | Statement::End(_) => {}
                _ => call = None,
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum CallMuts<'a> {
    Flags(&'a [bool]),
    Modes(&'a [tir::DynArgMode]),
}

impl CallMuts<'_> {
    fn is_mut(self, index: usize) -> bool {
        match self {
            CallMuts::Flags(flags) => flags.get(index) == Some(&true),
            CallMuts::Modes(modes) => modes.get(index) == Some(&tir::DynArgMode::Mut),
        }
    }
}

/// The set that reaches each scope release of a `named` local (one a `release?` names), keyed by
/// its block and its statement's index there, for the elaboration. A local whose region breaks a
/// rule is left out, and so is every local when the function breaks rule 6 or a statement reads a
/// root in place and then kills it.
///
/// A region's sets only grow while its fixpoint runs, so the union of every set observed at a
/// scope release is the set the fixpoint ends with there.
pub(super) fn scope_release_states(
    function: &Function,
    named: &[bool],
) -> FxHashMap<(BlockId, usize), States> {
    let mut states = FxHashMap::default();
    if !named.contains(&true) {
        return states;
    }
    let mut seen = FxHashMap::default();
    let mut deferred = Vec::new();
    // `takes` and `mentions` fail only on mir the certifier rejects; then no region runs, and
    // every `release?` would stay unelaborated without a sign.
    let built = regions(
        function,
        |local| named[local.0],
        false,
        false,
        |local, region, scratch, dfs| {
            seen.clear();
            let has_dfs = dfs.is_some();
            let observed = region.check(scratch, dfs, &mut |event, set| {
                if matches!(event.effect, Effect::ScopeRelease | Effect::Free) {
                    *seen.entry((BlockId(event.block), event.at)).or_insert(0) |= set;
                }
            });
            if observed.is_ok() {
                if has_dfs {
                    deferred.push((local, std::mem::take(&mut seen)));
                } else {
                    states.extend(seen.drain());
                }
            }
            observed
        },
    );
    debug_assert!(
        built.is_ok(),
        "the elaboration should see mir that breaks no rule of `takes` or `mentions`: {built:?}"
    );
    if let Ok(dfs_violations) = built {
        for (local, local_seen) in deferred {
            if !dfs_violations.contains_key(&local) {
                states.extend(local_seen);
            }
        }
    }
    states
}

/// Builds what the regions share, then runs `each` on the region of each counted local that
/// `wanted` takes, in order. Only with `clobbers` does a region check rule 3's clobbers, and
/// does `regions` check the proofs of the writes through `Some`. Only `certify` asks for them,
/// so the elaboration, which runs in release builds too, skips their cost.
fn regions(
    function: &Function,
    wanted: impl Fn(LocalId) -> bool,
    clobbers: bool,
    stop_on_err: bool,
    mut each: impl FnMut(
        LocalId,
        &Region<'_>,
        &mut Scratch,
        Option<&mut Vec<BorrowQuery>>,
    ) -> Result<(), CheckError>,
) -> Result<FxHashMap<LocalId, (usize, BlockId)>, Violation> {
    let graph = Graph::new(function);
    let tree = Tree::new(&graph);
    if clobbers {
        proved(function, &tree)?;
    }
    takes(function, &graph, &tree)?;
    let mentions = mentions(function, &tree)?;
    let shape = Shape::new(function, &graph, &tree);
    let clobbers = clobbers.then(|| Clobbers::new(function, &tree));
    let env_mask = function.env_mask();
    let mut roots: FxHashMap<LocalId, RootKills> = FxHashMap::default();
    let mut root_kills_buf = Vec::new();
    let mut dfs_targets: Vec<(TrieKind, CursorPos)> = Vec::new();
    let mut all_queries: Vec<BorrowQuery> = Vec::new();
    let mut scratch = Scratch::new(function.blocks.len());
    let mut first_inline_err: Option<CheckError> = None;
    for (i, local) in function.locals.iter().enumerate() {
        if local.counted && wanted(LocalId(i)) {
            let local_id = LocalId(i);
            root_kills_buf.clear();
            dfs_targets.clear();
            let root_id = root(function, local_id);
            let root = root_id.map(|root_id| {
                let entry = roots.entry(root_id).or_insert_with(|| {
                    RootKills::new(
                        &mentions.events[root_id.0],
                        &mentions.writes[root_id.0],
                        function.locals[root_id.0].move_only,
                        &tree,
                    )
                });
                let move_only_ancestors = local.move_only && function.locals[root_id.0].move_only;
                entry.matching(
                    local_id,
                    root_id,
                    &mentions.direct_borrows,
                    move_only_ancestors,
                    &mut root_kills_buf,
                    &mut dfs_targets,
                );
                (&*entry, root_kills_buf.as_slice())
            });
            let query_start = all_queries.len();
            let region = Region {
                function,
                graph: &graph,
                tree: &tree,
                shape: &shape,
                local: local_id,
                scope: function.locals[i].scope.0,
                events: &mentions.events[i],
                env_mask: env_mask.as_deref(),
                root,
                clobbers: clobbers.as_ref().filter(|clobbers| clobbers.unstable[i]),
            };
            let dfs_buf = (!dfs_targets.is_empty()).then_some(&mut all_queries);
            let res = each(local_id, &region, &mut scratch, dfs_buf);
            let query_end = all_queries.len();
            let attach = res.is_ok() || stop_on_err;
            if attach
                && query_end > query_start
                && let Some(root_id) = root_id
            {
                let entry = roots
                    .get_mut(&root_id)
                    .expect("a root resolved before region check should exist in `roots`");
                let slice = LocalQuerySlice {
                    local: local_id,
                    start: query_start,
                    end: query_end,
                };
                for &(kind, pos) in &dfs_targets {
                    entry.attach_dfs(kind, pos, slice);
                }
            } else if !attach {
                all_queries.truncate(query_start);
            }
            if let Err(err) = res
                && stop_on_err
            {
                first_inline_err = Some(err);
                break;
            }
        }
    }
    let mut dfs_violations: FxHashMap<LocalId, (usize, BlockId)> = FxHashMap::default();
    if !all_queries.is_empty() {
        for root_kills in roots.values_mut() {
            root_kills.run_dfs(&all_queries, &tree, &mut dfs_violations);
        }
    }
    if !stop_on_err {
        return Ok(dfs_violations);
    }
    first_violation(&dfs_violations, first_inline_err)?;
    Ok(dfs_violations)
}

fn first_violation(
    dfs_violations: &FxHashMap<LocalId, (usize, BlockId)>,
    first_inline_err: Option<CheckError>,
) -> Result<(), Violation> {
    let earliest_dfs = dfs_violations
        .iter()
        .min_by_key(|&(&local, &(seq, _))| (local.0, seq))
        .map(|(&local, &(seq, block))| (local, seq, block));
    match (earliest_dfs, first_inline_err) {
        (Some((local, dfs_seq, block)), Some(inline)) => {
            if local.0 < inline.violation.local.0
                || (local.0 == inline.violation.local.0 && dfs_seq <= inline.seq)
            {
                Err(Violation {
                    block,
                    local,
                    rule: Rule::Borrow,
                })
            } else {
                Err(inline.violation)
            }
        }
        (Some((local, _, block)), None) => Err(Violation {
            block,
            local,
            rule: Rule::Borrow,
        }),
        (None, Some(inline)) => Err(inline.violation),
        (None, None) => Ok(()),
    }
}

/// Where a binding's root is consumed, assigned, released or written.
#[derive(Default)]
struct Kills {
    /// In block and statement order.
    events: Vec<Event>,
    /// The pre-order numbers of their blocks, sorted.
    pres: Vec<usize>,
}

impl Kills {
    fn from_events(events: Vec<Event>, tree: &Tree) -> Self {
        let mut kills = Kills {
            events,
            pres: Vec::new(),
        };
        kills.finalize(tree);
        kills
    }

    fn finalize(&mut self, tree: &Tree) {
        if self.events.is_empty() {
            return;
        }
        self.pres.clear();
        self.pres
            .extend(self.events.iter().map(|event| tree.pre(event.block)));
        self.pres.sort_unstable();
        self.pres.dedup();
    }
}

/// One step along a projection path for borrow-kill overlap checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PathStep {
    Field(usize),
    ConstIndex(i64),
    AnyIndex,
    Some,
    Box,
    Payload,
}

#[deny(clippy::wildcard_enum_match_arm)]
fn path_step(projection: &Projection) -> PathStep {
    match projection {
        Projection::StructField { index } => PathStep::Field(*index),
        Projection::Index { index, .. } => match index_atom(index) {
            Some(IndexAtom::Const(value)) => PathStep::ConstIndex(value),
            Some(IndexAtom::Local(_)) | None => PathStep::AnyIndex,
        },
        Projection::Some => PathStep::Some,
        Projection::Box => PathStep::Box,
        Projection::Payload { .. } => PathStep::Payload,
    }
}

fn path_steps(projections: &[Projection]) -> Vec<PathStep> {
    projections.iter().map(path_step).collect()
}

/// Stops before the first `Index`, `Box`, or `Some` because `prepare_unique` copies that
/// container when shared.
#[deny(clippy::wildcard_enum_match_arm)]
fn make_unique_steps(projections: &[Projection]) -> Vec<PathStep> {
    let mut steps = Vec::new();
    for projection in projections {
        match projection {
            Projection::StructField { index } => steps.push(PathStep::Field(*index)),
            Projection::Payload { .. } => steps.push(PathStep::Payload),
            Projection::Index { .. } | Projection::Box | Projection::Some => break,
        }
    }
    steps
}

/// Direct borrow definition recorded for one local.
#[derive(Clone, Copy)]
enum DirectBorrow<'a> {
    None,
    One {
        parent: LocalId,
        projections: &'a [Projection],
        len: usize,
        merged: bool,
    },
    Whole,
}

#[derive(Clone, Copy)]
enum BorrowQuery {
    /// Same-block check: any kill in `block` with `lo <= kill.at <= hi` violates `Rule::Borrow`.
    Interval {
        seq: usize,
        block: usize,
        lo: usize,
        hi: usize,
    },
    /// Dominated-block cover check: any kill with `from <= pre <= to` violates `Rule::Borrow`.
    Cover { seq: usize, from: usize, to: usize },
}

#[derive(Clone, Copy)]
struct LocalQuerySlice {
    local: LocalId,
    start: usize,
    end: usize,
}

#[derive(Clone, Copy)]
enum CursorPos {
    Whole,
    At(usize),
    OffPlain(usize),
    OffConst(usize),
    OffAny(usize),
}

#[derive(Clone, Copy)]
struct TrieCursor {
    pos: CursorPos,
    fixed: bool,
}

#[derive(Clone, Copy)]
enum CursorState {
    Visiting,
    Done(TrieCursor),
}

struct PendingDfs {
    at_and_plain: Vec<Vec<LocalQuerySlice>>,
    off_const: Vec<Vec<LocalQuerySlice>>,
    off_any: Vec<Vec<LocalQuerySlice>>,
}

#[derive(Default)]
struct KillNode {
    /// Writes ending at this node.
    exact: Kills,
    /// Writes ending strictly below this node.
    below: Kills,
    children: FxHashMap<PathStep, usize>,
    /// Leaf summary of every write under any `ConstIndex` child.
    // shortcut: mixed constant and dynamic array indexes stop before later fields, upgrade if
    // real code hits ps[i].a?.step(mut ps[0].b).
    any_const_index: Option<usize>,
}

/// Per-root trie of write events keyed by projection path.
struct KillTrie {
    nodes: Vec<KillNode>,
    cursors: FxHashMap<LocalId, CursorState>,
    pending: Option<PendingDfs>,
}

enum DfsStep {
    Enter(usize),
    ExitRemoveExact(usize),
    EnterConstGroup(usize),
    EnterAnyGroup(usize),
    ExitRemoveWild {
        node: usize,
        exact: bool,
        below: bool,
    },
}

fn add_kills(
    kills: &Kills,
    active_by_block: &mut BTreeMap<(usize, usize), usize>,
    active_pres: &mut BTreeMap<usize, usize>,
) {
    count(kills.events.len() + kills.pres.len());
    for event in &kills.events {
        *active_by_block.entry((event.block, event.at)).or_insert(0) += 1;
    }
    for &pre in &kills.pres {
        *active_pres.entry(pre).or_insert(0) += 1;
    }
}

fn remove_kills(
    kills: &Kills,
    active_by_block: &mut BTreeMap<(usize, usize), usize>,
    active_pres: &mut BTreeMap<usize, usize>,
) {
    count(kills.events.len() + kills.pres.len());
    for event in &kills.events {
        let key = (event.block, event.at);
        if let std::collections::btree_map::Entry::Occupied(mut entry) = active_by_block.entry(key)
        {
            if *entry.get() == 1 {
                entry.remove();
            } else {
                *entry.get_mut() -= 1;
            }
        } else {
            unreachable!("`KillTrie::check_dfs` should remove only kill events it added");
        }
    }
    for &pre in &kills.pres {
        if let std::collections::btree_map::Entry::Occupied(mut entry) = active_pres.entry(pre) {
            if *entry.get() == 1 {
                entry.remove();
            } else {
                *entry.get_mut() -= 1;
            }
        } else {
            unreachable!(
                "`KillTrie::check_dfs` should remove only kill pre-order numbers it added"
            );
        }
    }
}

fn run_queries(
    slices: &[LocalQuerySlice],
    queries: &[BorrowQuery],
    active_by_block: &BTreeMap<(usize, usize), usize>,
    active_pres: &BTreeMap<usize, usize>,
    tree: &Tree,
    violations: &mut FxHashMap<LocalId, (usize, BlockId)>,
) {
    for slice in slices {
        for &query in &queries[slice.start..slice.end] {
            count(1);
            let hit = match query {
                BorrowQuery::Interval { seq, block, lo, hi } => active_by_block
                    .range((block, lo)..=(block, hi))
                    .next()
                    .map(|_| (seq, BlockId(block))),
                BorrowQuery::Cover { seq, from, to } => active_pres
                    .range(from..=to)
                    .next()
                    .map(|(&pre, _)| (seq, BlockId(tree.at(pre)))),
            };
            if let Some((seq, block)) = hit {
                match violations.entry(slice.local) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert((seq, block));
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        if seq < entry.get().0 {
                            *entry.get_mut() = (seq, block);
                        }
                    }
                }
                // `queries[slice.start..slice.end]` is emitted in ascending `seq` order, so
                // the first hit for `slice.local` gives its least `seq` in this trie.
                break;
            }
        }
    }
}

impl KillTrie {
    fn new() -> Self {
        KillTrie {
            nodes: vec![KillNode::default()],
            cursors: FxHashMap::default(),
            pending: None,
        }
    }

    fn new_node(&mut self) -> usize {
        let id = self.nodes.len();
        self.nodes.push(KillNode::default());
        id
    }

    fn child_or_insert(&mut self, node: usize, step: PathStep) -> usize {
        if let Some(&child) = self.nodes[node].children.get(&step) {
            child
        } else {
            let child = self.new_node();
            self.nodes[node].children.insert(step, child);
            child
        }
    }

    fn insert(&mut self, steps: &[PathStep], event: Event) {
        let mut node = 0;
        for (idx, &step) in steps.iter().enumerate() {
            count(1);
            self.nodes[node].below.events.push(event);
            if let PathStep::ConstIndex(_) = step {
                let summary = if let Some(id) = self.nodes[node].any_const_index {
                    id
                } else {
                    let id = self.new_node();
                    self.nodes[node].any_const_index = Some(id);
                    id
                };
                if idx + 1 < steps.len() {
                    self.nodes[summary].below.events.push(event);
                } else {
                    self.nodes[summary].exact.events.push(event);
                }
            }
            node = self.child_or_insert(node, step);
        }
        self.nodes[node].exact.events.push(event);
    }

    fn finish(&mut self, tree: &Tree) {
        for node in &mut self.nodes {
            node.exact.finalize(tree);
            node.below.finalize(tree);
        }
    }

    #[deny(clippy::wildcard_enum_match_arm)]
    fn advance(
        &self,
        mut cursor: TrieCursor,
        projections: &[Projection],
        merged: bool,
    ) -> TrieCursor {
        if cursor.fixed || !matches!(cursor.pos, CursorPos::At(_)) {
            return cursor;
        }
        for projection in projections {
            count(1);
            let CursorPos::At(node) = cursor.pos else {
                break;
            };
            let step = path_step(projection);
            cursor.pos = match self.nodes[node].children.get(&step).copied() {
                Some(child) => CursorPos::At(child),
                None => match step {
                    PathStep::ConstIndex(_) => CursorPos::OffConst(node),
                    PathStep::AnyIndex => CursorPos::OffAny(node),
                    PathStep::Field(_) | PathStep::Some | PathStep::Box | PathStep::Payload => {
                        CursorPos::OffPlain(node)
                    }
                },
            };
            if step == PathStep::Payload {
                cursor.fixed = true;
                break;
            }
            if !matches!(cursor.pos, CursorPos::At(_)) {
                break;
            }
        }
        if merged {
            cursor.fixed = true;
        }
        cursor
    }

    fn cursor(&mut self, local: LocalId, root: LocalId, direct: &[DirectBorrow<'_>]) -> TrieCursor {
        if let Some(CursorState::Done(done)) = self.cursors.get(&local) {
            count(1);
            return *done;
        }
        let mut chain = Vec::new();
        let mut cur = local;
        let mut resolved = loop {
            count(1);
            if cur == root {
                break TrieCursor {
                    pos: CursorPos::At(0),
                    fixed: false,
                };
            }
            match self.cursors.get(&cur) {
                Some(CursorState::Done(done)) => break *done,
                Some(CursorState::Visiting) => {
                    break TrieCursor {
                        pos: CursorPos::Whole,
                        fixed: true,
                    };
                }
                None => {}
            }
            match direct[cur.0] {
                DirectBorrow::One {
                    parent,
                    projections,
                    len,
                    merged,
                } => {
                    self.cursors.insert(cur, CursorState::Visiting);
                    chain.push((cur, &projections[..len], merged));
                    cur = parent;
                }
                DirectBorrow::None | DirectBorrow::Whole => {
                    let whole = TrieCursor {
                        pos: CursorPos::Whole,
                        fixed: true,
                    };
                    self.cursors.insert(cur, CursorState::Done(whole));
                    break whole;
                }
            }
        };
        while let Some((node_local, projections, merged)) = chain.pop() {
            resolved = self.advance(resolved, projections, merged);
            self.cursors.insert(node_local, CursorState::Done(resolved));
        }
        resolved
    }

    #[deny(clippy::wildcard_enum_match_arm)]
    fn collect(
        &mut self,
        local: LocalId,
        root: LocalId,
        direct: &[DirectBorrow<'_>],
        kind: TrieKind,
        out: &mut Vec<KillRef>,
        dfs_targets: &mut Vec<(TrieKind, CursorPos)>,
    ) {
        let cursor = self.cursor(local, root, direct);
        count(1);
        match cursor.pos {
            CursorPos::Whole => {
                if !self.nodes[0].exact.events.is_empty() {
                    out.push(KillRef::Exact(kind, 0));
                }
                if !self.nodes[0].below.events.is_empty() {
                    out.push(KillRef::Below(kind, 0));
                }
            }
            CursorPos::At(node) => {
                if !self.nodes[node].below.events.is_empty() {
                    out.push(KillRef::Below(kind, node));
                }
                dfs_targets.push((kind, cursor.pos));
            }
            CursorPos::OffPlain(_) | CursorPos::OffConst(_) | CursorPos::OffAny(_) => {
                dfs_targets.push((kind, cursor.pos));
            }
        }
    }

    #[deny(clippy::wildcard_enum_match_arm)]
    fn attach_dfs(&mut self, pos: CursorPos, slice: LocalQuerySlice) {
        let node_count = self.nodes.len();
        let pending = self.pending.get_or_insert_with(|| PendingDfs {
            at_and_plain: vec![Vec::new(); node_count],
            off_const: vec![Vec::new(); node_count],
            off_any: vec![Vec::new(); node_count],
        });
        match pos {
            CursorPos::Whole => {}
            CursorPos::At(node) | CursorPos::OffPlain(node) => {
                pending.at_and_plain[node].push(slice);
            }
            CursorPos::OffConst(node) => {
                pending.off_const[node].push(slice);
            }
            CursorPos::OffAny(node) => {
                pending.off_any[node].push(slice);
            }
        }
    }

    fn active_subtrees(&self, pending: &PendingDfs) -> Vec<bool> {
        let mut has_queries = vec![false; self.nodes.len()];
        for node in (0..self.nodes.len()).rev() {
            let mut active = !pending.at_and_plain[node].is_empty()
                || !pending.off_const[node].is_empty()
                || !pending.off_any[node].is_empty();
            if !active {
                for &child in self.nodes[node].children.values() {
                    debug_assert!(
                        child > node,
                        "trie children should have larger ids than their parents"
                    );
                    if has_queries[child] {
                        active = true;
                        break;
                    }
                }
            }
            has_queries[node] = active;
        }
        has_queries
    }

    fn push_wild_kills(
        &self,
        wild: usize,
        skip_ancestors: bool,
        active_by_block: &mut BTreeMap<(usize, usize), usize>,
        active_pres: &mut BTreeMap<usize, usize>,
        stack: &mut Vec<DfsStep>,
    ) {
        let add_exact = !skip_ancestors && !self.nodes[wild].exact.events.is_empty();
        let add_below = !self.nodes[wild].below.events.is_empty();
        if add_exact {
            add_kills(&self.nodes[wild].exact, active_by_block, active_pres);
        }
        if add_below {
            add_kills(&self.nodes[wild].below, active_by_block, active_pres);
        }
        if add_exact || add_below {
            stack.push(DfsStep::ExitRemoveWild {
                node: wild,
                exact: add_exact,
                below: add_below,
            });
        }
    }

    /// Runs one iterative DFS over `self` while maintaining ref-counted active kills.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps the five iterative DFS state transitions together in one loop"
    )]
    fn check_dfs(
        &self,
        skip_ancestors: bool,
        queries: &[BorrowQuery],
        tree: &Tree,
        violations: &mut FxHashMap<LocalId, (usize, BlockId)>,
    ) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let has_queries = self.active_subtrees(pending);
        if !has_queries[0] {
            return;
        }
        let mut active_by_block: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let mut active_pres: BTreeMap<usize, usize> = BTreeMap::new();
        let mut stack = vec![DfsStep::Enter(0)];
        while let Some(step) = stack.pop() {
            match step {
                DfsStep::Enter(node) => {
                    if !skip_ancestors && !self.nodes[node].exact.events.is_empty() {
                        add_kills(
                            &self.nodes[node].exact,
                            &mut active_by_block,
                            &mut active_pres,
                        );
                        stack.push(DfsStep::ExitRemoveExact(node));
                    }
                    run_queries(
                        &pending.at_and_plain[node],
                        queries,
                        &active_by_block,
                        &active_pres,
                        tree,
                        violations,
                    );
                    let any_child_active = self.nodes[node]
                        .children
                        .get(&PathStep::AnyIndex)
                        .is_some_and(|&ai| has_queries[ai]);
                    if !pending.off_any[node].is_empty() || any_child_active {
                        stack.push(DfsStep::EnterAnyGroup(node));
                    }
                    let const_child_active =
                        self.nodes[node].children.iter().any(|(&st, &child)| {
                            matches!(st, PathStep::ConstIndex(_)) && has_queries[child]
                        });
                    if !pending.off_const[node].is_empty() || const_child_active {
                        stack.push(DfsStep::EnterConstGroup(node));
                    }
                    for (&st, &child) in &self.nodes[node].children {
                        if matches!(
                            st,
                            PathStep::Field(_) | PathStep::Some | PathStep::Box | PathStep::Payload
                        ) && has_queries[child]
                        {
                            stack.push(DfsStep::Enter(child));
                        }
                    }
                }
                DfsStep::EnterConstGroup(node) => {
                    if let Some(&ai) = self.nodes[node].children.get(&PathStep::AnyIndex) {
                        self.push_wild_kills(
                            ai,
                            skip_ancestors,
                            &mut active_by_block,
                            &mut active_pres,
                            &mut stack,
                        );
                    }
                    run_queries(
                        &pending.off_const[node],
                        queries,
                        &active_by_block,
                        &active_pres,
                        tree,
                        violations,
                    );
                    for (&st, &child) in &self.nodes[node].children {
                        if matches!(st, PathStep::ConstIndex(_)) && has_queries[child] {
                            stack.push(DfsStep::Enter(child));
                        }
                    }
                }
                DfsStep::EnterAnyGroup(node) => {
                    if let Some(summary) = self.nodes[node].any_const_index {
                        self.push_wild_kills(
                            summary,
                            skip_ancestors,
                            &mut active_by_block,
                            &mut active_pres,
                            &mut stack,
                        );
                    }
                    run_queries(
                        &pending.off_any[node],
                        queries,
                        &active_by_block,
                        &active_pres,
                        tree,
                        violations,
                    );
                    if let Some(&ai) = self.nodes[node].children.get(&PathStep::AnyIndex)
                        && has_queries[ai]
                    {
                        stack.push(DfsStep::Enter(ai));
                    }
                }
                DfsStep::ExitRemoveWild { node, exact, below } => {
                    if below {
                        remove_kills(
                            &self.nodes[node].below,
                            &mut active_by_block,
                            &mut active_pres,
                        );
                    }
                    if exact {
                        remove_kills(
                            &self.nodes[node].exact,
                            &mut active_by_block,
                            &mut active_pres,
                        );
                    }
                }
                DfsStep::ExitRemoveExact(node) => {
                    remove_kills(
                        &self.nodes[node].exact,
                        &mut active_by_block,
                        &mut active_pres,
                    );
                }
            }
        }
        debug_assert!(
            active_by_block.is_empty() && active_pres.is_empty(),
            "`KillTrie::check_dfs` should leave active kill maps empty after DFS"
        );
    }
}

#[derive(Clone, Copy)]
enum TrieKind {
    Writes,
    Unique,
    UniqueFull,
}

#[derive(Clone, Copy)]
enum KillRef {
    Flat,
    Whole,
    Exact(TrieKind, usize),
    Below(TrieKind, usize),
}

struct TrieKills {
    whole_kills: Kills,
    writes: KillTrie,
    make_unique: Option<KillTrie>,
    make_unique_full: Option<KillTrie>,
}

enum RootKills {
    Flat(Kills),
    Trie(Box<TrieKills>),
}

impl RootKills {
    fn new(
        events: &[Event],
        write_events: &[WriteEvent<'_>],
        move_only: bool,
        tree: &Tree,
    ) -> Self {
        let needs_trie = write_events.iter().any(|write| {
            if write.is_make_unique {
                move_only
                    || matches!(
                        write.place.projections.first(),
                        Some(Projection::StructField { .. } | Projection::Payload { .. })
                    )
            } else {
                !write.place.projections.is_empty()
            }
        });
        if !needs_trie {
            let flat: Vec<Event> = events
                .iter()
                .filter(|event| event.effect.kills() || event.effect == Effect::Write)
                .copied()
                .collect();
            return RootKills::Flat(Kills::from_events(flat, tree));
        }
        let whole_events: Vec<Event> = events
            .iter()
            .filter(|event| event.effect.kills())
            .copied()
            .collect();
        let whole_kills = Kills::from_events(whole_events, tree);
        let mut writes = KillTrie::new();
        let mut make_unique: Option<KillTrie> = None;
        let mut make_unique_full: Option<KillTrie> = None;
        for write in write_events {
            if write.is_make_unique {
                let steps = make_unique_steps(&write.place.projections);
                make_unique
                    .get_or_insert_with(KillTrie::new)
                    .insert(&steps, write.event);
                if move_only {
                    let full_steps = path_steps(&write.place.projections);
                    make_unique_full
                        .get_or_insert_with(KillTrie::new)
                        .insert(&full_steps, write.event);
                }
            } else {
                let steps = path_steps(&write.place.projections);
                writes.insert(&steps, write.event);
            }
        }
        writes.finish(tree);
        if let Some(unique) = &mut make_unique {
            unique.finish(tree);
        }
        if let Some(unique_full) = &mut make_unique_full {
            unique_full.finish(tree);
        }
        RootKills::Trie(Box::new(TrieKills {
            whole_kills,
            writes,
            make_unique,
            make_unique_full,
        }))
    }

    fn matching(
        &mut self,
        local: LocalId,
        root: LocalId,
        direct: &[DirectBorrow<'_>],
        move_only_ancestors: bool,
        out: &mut Vec<KillRef>,
        dfs_targets: &mut Vec<(TrieKind, CursorPos)>,
    ) {
        match self {
            RootKills::Flat(kills) => {
                count(1);
                if !kills.events.is_empty() {
                    out.push(KillRef::Flat);
                }
            }
            RootKills::Trie(trie) => {
                count(1);
                if !trie.whole_kills.events.is_empty() {
                    out.push(KillRef::Whole);
                }
                trie.writes
                    .collect(local, root, direct, TrieKind::Writes, out, dfs_targets);
                if move_only_ancestors {
                    if let Some(unique_full) = &mut trie.make_unique_full {
                        unique_full.collect(
                            local,
                            root,
                            direct,
                            TrieKind::UniqueFull,
                            out,
                            dfs_targets,
                        );
                    }
                } else if let Some(unique) = &mut trie.make_unique {
                    unique.collect(local, root, direct, TrieKind::Unique, out, dfs_targets);
                }
            }
        }
    }

    fn attach_dfs(&mut self, kind: TrieKind, pos: CursorPos, slice: LocalQuerySlice) {
        let RootKills::Trie(kills) = self else {
            unreachable!(
                "`RootKills::matching` should only queue DFS targets for `RootKills::Trie`"
            );
        };
        match kind {
            TrieKind::Writes => kills.writes.attach_dfs(pos, slice),
            TrieKind::Unique => kills
                .make_unique
                .as_mut()
                .expect("`RootKills::matching` should only queue `Unique` when present")
                .attach_dfs(pos, slice),
            TrieKind::UniqueFull => kills
                .make_unique_full
                .as_mut()
                .expect("`RootKills::matching` should only queue `UniqueFull` when present")
                .attach_dfs(pos, slice),
        }
    }

    fn run_dfs(
        &self,
        queries: &[BorrowQuery],
        tree: &Tree,
        violations: &mut FxHashMap<LocalId, (usize, BlockId)>,
    ) {
        let RootKills::Trie(kills) = self else {
            return;
        };
        kills.writes.check_dfs(false, queries, tree, violations);
        if let Some(unique) = &kills.make_unique {
            unique.check_dfs(false, queries, tree, violations);
        }
        if let Some(unique_full) = &kills.make_unique_full {
            unique_full.check_dfs(true, queries, tree, violations);
        }
    }

    fn trie(&self, kind: TrieKind) -> &KillTrie {
        let RootKills::Trie(trie) = self else {
            unreachable!("`RootKills::matching` should only push trie refs for `RootKills::Trie`");
        };
        match kind {
            TrieKind::Writes => &trie.writes,
            TrieKind::Unique => trie
                .make_unique
                .as_ref()
                .expect("`RootKills::matching` should only push `Unique` refs when present"),
            TrieKind::UniqueFull => trie
                .make_unique_full
                .as_ref()
                .expect("`RootKills::matching` should only push `UniqueFull` refs when present"),
        }
    }

    fn get(&self, kref: KillRef) -> &Kills {
        match (self, kref) {
            (RootKills::Flat(kills), KillRef::Flat) => kills,
            (RootKills::Trie(trie), KillRef::Whole) => &trie.whole_kills,
            (_, KillRef::Exact(kind, node)) => &self.trie(kind).nodes[node].exact,
            (_, KillRef::Below(kind, node)) => &self.trie(kind).nodes[node].below,
            _ => unreachable!("`RootKills::matching` should only push refs valid for `self`"),
        }
    }
}

/// Rule 3's clobbers (`Statement::clobbers`): statements that may free or change what a borrow
/// through an unstable place reads. A call that is not quiet can replace any field or element,
/// and a counted `take` or store can free one. A `make_unique` or `push` decides on a count that
/// a borrow does not hold.
struct Clobbers {
    /// Whether each local borrows through an unstable place, or from a local that does.
    unstable: Vec<bool>,
    /// The pre-order numbers of the clobbers' blocks, sorted.
    pres: Vec<usize>,
    /// Per block, the clobbers before each statement: `prefix[block][at]` for statement `at`,
    /// and the terminator's at the block's length.
    prefix: Vec<Vec<usize>>,
}

impl Clobbers {
    fn new(function: &Function, tree: &Tree) -> Self {
        let locals = function.locals.len();
        // Each local is marked as it is queued, so it is queued, and its edges walked, once.
        let mut unstable = vec![false; locals];
        let mut work = Vec::new();
        // Each borrow, as the local it reads to the local it assigns.
        let mut edges = Vec::new();
        let mut pres = Vec::new();
        let mut prefix = Vec::with_capacity(function.blocks.len());
        for (b, block) in function.blocks.iter().enumerate() {
            if !tree.reachable(b) {
                prefix.push(Vec::new());
                continue;
            }
            let mut before = Vec::with_capacity(block.stmts.len() + 1);
            let mut so_far = 0;
            for stmt in &block.stmts {
                before.push(so_far);
                if let Statement::Assign {
                    dest: Some(dest),
                    value,
                } = stmt
                    && let Some(place) = borrowed_place(value)
                {
                    let exempt = function.locals[dest.0].move_only
                        || function.locals[place.local.0].move_only;
                    if !exempt
                        && !place.projections.iter().all(Projection::stable)
                        && !unstable[dest.0]
                    {
                        unstable[dest.0] = true;
                        work.push(dest.0);
                    }
                    if !exempt {
                        edges.push((place.local.0, dest.0));
                    }
                }
                so_far += usize::from(stmt.clobbers(function));
            }
            before.push(so_far);
            if so_far > 0 {
                pres.push(tree.pre(b));
            }
            prefix.push(before);
        }
        pres.sort_unstable();
        // Instability flows along borrows in any block order, so from the seeds over the edges.
        let (mut at, mut next) = (Vec::new(), Vec::new());
        group(&edges, locals, &mut at, &mut next);
        while let Some(local) = work.pop() {
            for &to in &next[at[local]..at[local + 1]] {
                count(1);
                if !unstable[to] {
                    unstable[to] = true;
                    work.push(to);
                }
            }
        }
        Clobbers {
            unstable,
            pres,
            prefix,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How much of the function's structure the certifier has touched on this thread.
    /// Counts each control-flow edge, dominator tree read, range table entry, and wavelet step.
    /// Also counts each trie insert, cursor step, DFS map insert or remove, DFS query, and
    /// `return` read.
    /// Reads of `Shape` vectors (`component`, `join_at`) that pair with a counted edge are not
    /// counted again.
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many open-take lookups or entries Rule 6 checks on this thread.
    pub(super) static TAKE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts one open-take lookup or entry that Rule 6 checks.
#[cfg_attr(
    not(test),
    expect(clippy::missing_const_for_fn, reason = "counts only in tests")
)]
fn tick_take() {
    #[cfg(test)]
    TAKE_STEPS.set(TAKE_STEPS.get() + 1);
}

/// Counts `n` reads of the function's structure.
#[cfg_attr(
    not(test),
    expect(clippy::missing_const_for_fn, reason = "counts only in tests")
)]
fn count(n: usize) {
    #[cfg(test)]
    READS.set(READS.get() + n);
    #[cfg(not(test))]
    let _ = n;
}

/// The control-flow graph. Its fields are private, so every edge read is counted.
mod graph {
    use super::Function;

    pub(in crate::mir) struct Graph {
        succs: Vec<Vec<usize>>,
        preds: Vec<Vec<usize>>,
    }

    /// Counts `edges` edges handed out.
    fn handed(edges: &[usize]) -> &[usize] {
        super::count(edges.len());
        edges
    }

    impl Graph {
        pub(in crate::mir) fn new(function: &Function) -> Self {
            let succs: Vec<Vec<usize>> = function
                .blocks
                .iter()
                .map(|block| block.term.successors().map(|to| to.0).collect())
                .collect();
            let mut preds = vec![Vec::new(); succs.len()];
            for (from, tos) in succs.iter().enumerate() {
                for &to in tos {
                    preds[to].push(from);
                }
            }
            Self { succs, preds }
        }

        pub(super) fn len(&self) -> usize {
            self.succs.len()
        }

        pub(super) fn succs(&self, block: usize) -> &[usize] {
            handed(&self.succs[block])
        }

        pub(super) fn preds(&self, block: usize) -> &[usize] {
            handed(&self.preds[block])
        }
    }
}

/// The dominator tree of the blocks reachable from `bb0`, numbered in pre-order: `a`
/// dominates `b` when `pre(a) <= pre(b) <= last(a)`. An unreachable block has `pre` `NONE`.
/// Its fields are private, so every read is counted.
mod tree {
    use super::{Graph, NONE, count, dominators};

    pub(in crate::mir) struct Tree {
        idom: Vec<usize>,
        pre: Vec<usize>,
        /// The largest pre-order number in each block's subtree.
        last: Vec<usize>,
        depth: Vec<usize>,
        /// The block at each pre-order number.
        at: Vec<usize>,
    }

    impl Tree {
        pub(in crate::mir) fn new(graph: &Graph) -> Self {
            let n = graph.len();
            let idom = dominators(graph);
            let mut children = vec![Vec::new(); n];
            for (block, &parent) in idom.iter().enumerate() {
                if parent != NONE {
                    children[parent].push(block);
                }
            }
            count(n);
            let mut tree = Tree {
                idom,
                pre: vec![NONE; n],
                last: vec![NONE; n],
                depth: vec![0; n],
                at: Vec::new(),
            };
            let mut stack = vec![(0, 0)];
            tree.pre[0] = 0;
            tree.at.push(0);
            while let Some((block, next)) = stack.pop() {
                count(1);
                if let Some(&child) = children[block].get(next) {
                    stack.push((block, next + 1));
                    tree.pre[child] = tree.len();
                    tree.depth[child] = tree.depth[block] + 1;
                    tree.at.push(child);
                    stack.push((child, 0));
                } else {
                    tree.last[block] = tree.len() - 1;
                }
            }
            tree
        }

        /// How many blocks are reachable.
        pub(super) fn len(&self) -> usize {
            self.at.len()
        }

        /// `block`'s immediate dominator.
        pub(super) fn parent(&self, block: usize) -> usize {
            count(1);
            self.idom[block]
        }

        pub(in crate::mir) fn pre(&self, block: usize) -> usize {
            count(1);
            self.pre[block]
        }

        /// The largest pre-order number in `block`'s subtree.
        pub(in crate::mir) fn last(&self, block: usize) -> usize {
            count(1);
            self.last[block]
        }

        pub(super) fn depth(&self, block: usize) -> usize {
            count(1);
            self.depth[block]
        }

        /// The block at pre-order number `pre`.
        pub(super) fn at(&self, pre: usize) -> usize {
            count(1);
            self.at[pre]
        }

        pub(in crate::mir) fn reachable(&self, block: usize) -> bool {
            self.pre(block) != NONE
        }

        /// Whether `a` dominates `b`, which must be reachable.
        pub(super) fn dominates(&self, a: usize, b: usize) -> bool {
            let pre = self.pre(b);
            self.pre(a) <= pre && pre <= self.last(a)
        }
    }
}

/// Each reachable block's immediate dominator, by Lengauer and Tarjan's algorithm, the simple
/// version with path compression; `NONE` for `bb0` and an unreachable block. Both walks are
/// iterative, since a `match` of many arms nests as deep as it has arms.
fn dominators(graph: &Graph) -> Vec<usize> {
    let n = graph.len();
    // Depth-first numbering from bb0.
    let mut number = vec![NONE; n];
    let mut vertex = Vec::new();
    let mut parent = Vec::new();
    // Each block's successors are fetched once, so a switch of many arms costs its arms once.
    number[0] = 0;
    vertex.push(0);
    parent.push(NONE);
    let mut stack = vec![(0, graph.succs(0), 0)];
    while let Some(&mut (block, succs, ref mut next)) = stack.last_mut() {
        if let Some(&to) = succs.get(*next) {
            *next += 1;
            if number[to] == NONE {
                number[to] = vertex.len();
                vertex.push(to);
                parent.push(number[block]);
                stack.push((to, graph.succs(to), 0));
            }
        } else {
            stack.pop();
        }
    }
    let count = vertex.len();
    let mut semi: Vec<usize> = (0..count).collect();
    let mut label: Vec<usize> = (0..count).collect();
    let mut ancestor = vec![NONE; count];
    let mut dom = vec![NONE; count];
    let mut bucket = vec![Vec::new(); count];
    let mut path = Vec::new();
    for w in (1..count).rev() {
        for &pred in graph.preds(vertex[w]) {
            if number[pred] != NONE {
                let u = eval(number[pred], &mut ancestor, &mut label, &semi, &mut path);
                semi[w] = semi[w].min(semi[u]);
            }
        }
        bucket[semi[w]].push(w);
        ancestor[w] = parent[w];
        for v in std::mem::take(&mut bucket[parent[w]]) {
            let u = eval(v, &mut ancestor, &mut label, &semi, &mut path);
            dom[v] = if semi[u] < semi[v] { u } else { parent[w] };
        }
    }
    for w in 1..count {
        if dom[w] != semi[w] {
            dom[w] = dom[dom[w]];
        }
    }
    let mut idom = vec![NONE; n];
    for w in 1..count {
        idom[vertex[w]] = vertex[dom[w]];
    }
    idom
}

/// The vertex of least semi-dominator on `v`'s path in the forest, compressing the path.
fn eval(
    v: usize,
    ancestor: &mut [usize],
    label: &mut [usize],
    semi: &[usize],
    path: &mut Vec<usize>,
) -> usize {
    if ancestor[v] == NONE {
        return v;
    }
    let mut x = v;
    while ancestor[ancestor[x]] != NONE {
        count(1);
        path.push(x);
        x = ancestor[x];
    }
    // From the top of the path down, as the recursive `compress` returns.
    while let Some(x) = path.pop() {
        let a = ancestor[x];
        if semi[label[a]] < semi[label[x]] {
            label[x] = label[a];
        }
        ancestor[x] = ancestor[a];
    }
    label[v]
}

/// One effect of statement `at` of `block` (the block's length for its terminator).
#[derive(Clone, Copy)]
struct Event {
    block: usize,
    at: usize,
    effect: Effect,
}

/// The local an operand names, and the projections it reads through.
fn operand_place(op: &Operand) -> Option<(LocalId, &[Projection])> {
    match op {
        Operand::Read(place) => Some((place.local, &place.projections)),
        Operand::Move(local) | Operand::Use(local) | Operand::Guarded(local) => Some((*local, &[])),
        Operand::Const(_) => None,
    }
}

/// Whether two operands read the same storage: the same local and projections, or the same
/// constant. A move and a read of one local match; no span counts.
fn same_operand(a: &Operand, b: &Operand) -> bool {
    match (operand_place(a), operand_place(b)) {
        (Some((a, pa)), Some((b, pb))) => a == b && same_projections(pa, pb),
        (None, None) => a == b,
        _ => false,
    }
}

/// Whether two projection lists reach the same storage. An index matches by its operand, not
/// by the span where it panics.
fn same_projections(a: &[Projection], b: &[Projection]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (Projection::Index { index: a, .. }, Projection::Index { index: b, .. }) => {
                same_operand(a, b)
            }
            (Projection::Index { .. }, _) | (_, Projection::Index { .. }) => false,
            (a, b) => a == b,
        })
}

/// Whether `stmt` keeps every optional proof along `write`'s path. A `check` only panics. A
/// `cover` writes only the coverage bitmap. A `make_unique` copies a shared block and changes no
/// value; its own `Some`s have their own proofs. A `release` or `free` of another local cannot
/// change `write`'s root or index locals. An assignment of a copy or a use changes only its
/// destination local. That local is neither the root of the path nor an index local of it.
fn keeps_proofs(stmt: &Statement, write: &Place, last: usize) -> bool {
    match stmt {
        Statement::Check(_) | Statement::MakeUnique { .. } | Statement::Cover(_) => true,
        Statement::Release(local) | Statement::Free(local) => {
            *local != write.local && !indexed_by(write, *local)
        }
        Statement::Assign {
            dest: Some(dest),
            value:
                Rvalue::Use(_)
                | Rvalue::Copy(_)
                | Rvalue::Binary { .. }
                | Rvalue::Concat { .. }
                | Rvalue::Trim(_),
        } => *dest != write.local && !indexed_by(write, *dest),
        Statement::Take { dest, place } => {
            *dest != write.local
                && !indexed_by(write, *dest)
                && (place.local != write.local
                    || (place.projections.len() > last
                        && same_projections(
                            &place.projections[..=last],
                            &write.projections[..=last],
                        )))
        }
        _ => false,
    }
}

/// Whether the access to `write` at statement `at` of block `b` proves each `Some` of its path.
/// Each level walks back over empty single-entry `TestPresent` blocks to the matching test.
/// Intervening statements must satisfy `keeps_proofs`. A `make_unique` matching `write` up to its
/// last `Some` stops the walk, because it checks its own proof.
fn proves(
    function: &Function,
    entries: &[(usize, usize)],
    b: usize,
    at: usize,
    write: &Place,
) -> bool {
    let last = write
        .projections
        .iter()
        .rposition(|projection| *projection == Projection::Some)
        .expect("a write with a proof to check should hold a `Some`");
    let levels = (0..write.projections.len())
        .rev()
        .filter(|&k| write.projections[k] == Projection::Some);
    let (mut block, mut end) = (b, at);
    // A `Store` restoring a `Take` of the same local-rooted place is already proved.
    // The intervening `Call` or `Out` cannot touch that local value.
    if let Some(Statement::Store { place: stored, .. }) = function.blocks[b].stmts.get(at)
        && restores_proved_take(function, b, at, stored)
    {
        return true;
    }
    for k in levels {
        count(1);
        for stmt in function.blocks[block].stmts[..end].iter().rev() {
            count(1);
            match stmt {
                Statement::MakeUnique { place, .. }
                    if place.local == write.local
                        && place.projections.len() > last
                        && same_projections(
                            &place.projections[..=last],
                            &write.projections[..=last],
                        ) =>
                {
                    return true;
                }
                stmt if keeps_proofs(stmt, write, last) => {}
                _ => return false,
            }
        }
        loop {
            // The entry block is also entered from outside, so no edge proves anything there.
            if block == 0 {
                return false;
            }
            let (1, from) = entries[block] else {
                return false;
            };
            count(1);
            match &function.blocks[from].term {
                Terminator::TestPresentChain { place, some, .. }
                    if some.0 == block
                        && place.local == write.local
                        && k <= place.projections.len()
                        && same_projections(&place.projections[..k], &write.projections[..k])
                        && (k == place.projections.len()
                            || place.projections[k] == Projection::Some) =>
                {
                    return true;
                }
                Terminator::TestPresent { place, some, .. }
                    if some.0 == block
                        && place.local == write.local
                        && same_projections(&place.projections, &write.projections[..k]) =>
                {
                    (block, end) = (from, function.blocks[from].stmts.len());
                    break;
                }
                Terminator::TestPresent { some, .. }
                | Terminator::TestPresentChain { some, .. }
                    if function.blocks[from].stmts.is_empty() && some.0 == block =>
                {
                    block = from;
                }
                Terminator::Goto(_)
                | Terminator::Branch { .. }
                | Terminator::IfPresent { .. }
                | Terminator::TestPresent { .. }
                | Terminator::TestPresentChain { .. }
                | Terminator::SwitchTag { .. }
                | Terminator::SwitchValue { .. }
                | Terminator::Return(_)
                | Terminator::Panic { .. }
                | Terminator::AssertPanic { .. }
                | Terminator::Unreachable => return false,
            }
        }
    }
    true
}

/// Whether a `Store` restores a `Take` of the same local-rooted place earlier in the block.
/// Returns false when any intervening statement writes `stored.local` or its index locals.
#[deny(clippy::wildcard_enum_match_arm)]
fn restores_proved_take(function: &Function, block: usize, at: usize, stored: &Place) -> bool {
    for stmt in function.blocks[block].stmts[..at].iter().rev() {
        count(1);
        match stmt {
            Statement::Take { place, .. }
                if place.local == stored.local
                    && same_projections(&place.projections, &stored.projections) =>
            {
                return true;
            }
            Statement::Take { dest, place }
            | Statement::MoveOut { dest, place }
            | Statement::Pop { dest, place } => {
                if *dest == stored.local
                    || indexed_by(stored, *dest)
                    || overlaps(stored, place.local, Some(place))
                {
                    return false;
                }
            }
            Statement::Store { place, .. }
            | Statement::Push { place, .. }
            | Statement::MakeUnique { place, .. } => {
                if overlaps(stored, place.local, Some(place)) {
                    return false;
                }
            }
            Statement::Assign { dest, .. } => {
                if let Some(dest) = dest
                    && (*dest == stored.local || indexed_by(stored, *dest))
                {
                    return false;
                }
            }
            Statement::Release(local) => {
                if *local == stored.local || indexed_by(stored, *local) {
                    return false;
                }
            }
            Statement::ScopeRelease(_) | Statement::Free(_) | Statement::TakeApart { .. } => {
                return false;
            }
            Statement::Check(_)
            | Statement::End(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => {}
        }
    }
    false
}

/// Checks the proof of every `push`, `make_unique`, `store`, and `take` through `Some` in the
/// reachable blocks, and reports the first that has none.
fn proved(function: &Function, tree: &Tree) -> Result<(), Violation> {
    // The number of edges into each block, and the block the last one comes from.
    let mut entries = vec![(0, NONE); function.blocks.len()];
    for (b, block) in function.blocks.iter().enumerate() {
        if tree.reachable(b) {
            for to in block.term.successors() {
                entries[to.0] = (entries[to.0].0 + 1, b);
            }
        }
    }
    for (b, block) in function.blocks.iter().enumerate() {
        if !tree.reachable(b) {
            continue;
        }
        for (at, stmt) in block.stmts.iter().enumerate() {
            let (Statement::Push { place, .. }
            | Statement::Pop { place, .. }
            | Statement::MakeUnique { place, .. }
            | Statement::Store { place, .. }
            | Statement::Take { place, .. }
            | Statement::Assign {
                value: Rvalue::Copy(place) | Rvalue::Use(Operand::Read(place)),
                ..
            }) = stmt
            else {
                continue;
            };
            if place.projections.contains(&Projection::Some)
                && !proves(function, &entries, b, at, place)
            {
                return Err(Violation {
                    block: BlockId(b),
                    local: place.local,
                    rule: Rule::Unproved,
                });
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct WriteEvent<'a> {
    event: Event,
    place: &'a Place,
    is_make_unique: bool,
}

struct Mentions<'a> {
    events: Vec<Vec<Event>>,
    writes: Vec<Vec<WriteEvent<'a>>>,
    direct_borrows: Vec<DirectBorrow<'a>>,
}

fn record_direct_borrow<'a>(direct_borrows: &mut [DirectBorrow<'a>], stmt: &'a Statement) {
    let Statement::Assign {
        dest: Some(dest),
        value,
    } = stmt
    else {
        return;
    };
    let Some(place) = borrowed_place(value) else {
        return;
    };
    match &mut direct_borrows[dest.0] {
        slot @ DirectBorrow::None => {
            *slot = DirectBorrow::One {
                parent: place.local,
                projections: &place.projections,
                len: place.projections.len(),
                merged: false,
            };
        }
        DirectBorrow::One {
            parent,
            projections,
            len,
            merged,
        } if *parent == place.local => {
            let common = projections[..*len]
                .iter()
                .zip(&place.projections)
                .take_while(|(lhs, rhs)| path_step(lhs) == path_step(rhs))
                .count();
            if common != *len || common != place.projections.len() {
                *len = common;
                *merged = true;
            }
        }
        slot @ DirectBorrow::One { .. } => *slot = DirectBorrow::Whole,
        DirectBorrow::Whole => {}
    }
}

/// Each counted local's effects, in block and statement order, over the reachable blocks.
/// A statement that reads a local in place and then kills it is an error here.
fn mentions<'a>(function: &'a Function, tree: &Tree) -> Result<Mentions<'a>, Violation> {
    let track_borrows = !function.owners.is_empty();
    let mut events = vec![Vec::new(); function.locals.len()];
    let mut writes = if track_borrows {
        vec![Vec::new(); function.locals.len()]
    } else {
        Vec::new()
    };
    let mut direct_borrows = if track_borrows {
        vec![DirectBorrow::None; function.locals.len()]
    } else {
        Vec::new()
    };
    let mut in_place = Vec::new();
    for (b, block) in function.blocks.iter().enumerate() {
        if !tree.reachable(b) {
            continue;
        }
        let mut found = None;
        let mut note = |at: usize,
                        local: LocalId,
                        effect: Effect,
                        place: Option<&'a Place>,
                        is_make_unique: bool,
                        in_place: &mut Vec<LocalId>| {
            if !function.locals[local.0].counted {
                return;
            }
            let rule = if effect == Effect::ReadConsumed {
                Some(Rule::Consume)
            } else if effect.kills() && in_place.contains(&local) {
                Some(Rule::Borrow)
            } else {
                None
            };
            if let Some(rule) = rule
                && found.is_none()
            {
                found = Some(Violation {
                    block: BlockId(b),
                    local,
                    rule,
                });
            }
            if matches!(effect, Effect::ReadInPlace | Effect::Write) {
                in_place.push(local);
            }
            let event = Event {
                block: b,
                at,
                effect,
            };
            events[local.0].push(event);
            if track_borrows && effect == Effect::Write {
                let place = place.expect("an `Effect::Write` should carry its place");
                writes[local.0].push(WriteEvent {
                    event,
                    place,
                    is_make_unique,
                });
            }
        };
        for (at, stmt) in block.stmts.iter().enumerate() {
            if track_borrows {
                record_direct_borrow(&mut direct_borrows, stmt);
            }
            let is_make_unique = matches!(stmt, Statement::MakeUnique { .. });
            in_place.clear();
            effects::statement(stmt, MirState::Placed, &mut |local, effect, place| {
                note(at, local, effect, place, is_make_unique, &mut in_place);
            });
        }
        in_place.clear();
        effects::terminator(
            &block.term,
            MirState::Placed,
            &mut |local, effect, place| {
                note(
                    block.stmts.len(),
                    local,
                    effect,
                    place,
                    false,
                    &mut in_place,
                );
            },
        );
        if let Some(violation) = found {
            return Err(violation);
        }
    }
    Ok(Mentions {
        events,
        writes,
        direct_borrows,
    })
}

/// Rule 6, per reachable block: a `take` marks its place taken until the store to the same
/// place. A store of a counted value needs its place taken, and a read of a taken place, a
/// second `take` of it, a change to a local its indexes read, or the end of the block while
/// it is taken is an error. The last keeps the store's place the one the `take` addressed.
#[expect(
    clippy::too_many_lines,
    reason = "keeps Rule 6 open-take tracking and closing checks in one loop"
)]
fn takes(function: &Function, graph: &Graph, tree: &Tree) -> Result<(), Violation> {
    for (b, block) in function.blocks.iter().enumerate() {
        if !tree.reachable(b) {
            continue;
        }
        let mut state = BlockTakes {
            by_root: FxHashMap::default(),
            index_users: FxHashMap::default(),
            guard: None,
            killed_before: None,
            and_killed: false,
        };
        let mut found = None;
        for (stmt_idx, stmt) in block.stmts.iter().enumerate() {
            let (store_target, take_target) = match stmt {
                Statement::Store { place, .. } => (Some(place), None),
                Statement::Take { place, .. } => (None, Some(place)),
                Statement::Assign { .. }
                | Statement::Release(_)
                | Statement::ScopeRelease(_)
                | Statement::MakeUnique { .. }
                | Statement::Check(_)
                | Statement::End(_)
                | Statement::TakeApart { .. }
                | Statement::Push { .. }
                | Statement::Pop { .. }
                | Statement::MoveOut { .. }
                | Statement::Free(_)
                | Statement::RecordAssert
                | Statement::Cover(_) => (None, None),
            };
            effects::statement(stmt, MirState::Placed, &mut |local, effect, at| {
                let own = at
                    .zip(store_target)
                    .is_some_and(|(at, target)| std::ptr::eq(at, target));
                let is_take = at
                    .zip(take_target)
                    .is_some_and(|(at, target)| std::ptr::eq(at, target));
                if found.is_none() {
                    if !own
                        && state.conflicts(
                            function,
                            graph,
                            (b, block, stmt_idx),
                            (local, at, is_take),
                        )
                    {
                        found = Some(local);
                    }
                    if found.is_none() && (own || effect.kills()) {
                        tick_take();
                        if state.index_users.get(&local).copied().unwrap_or(0) > 0 {
                            found = Some(local);
                        }
                    }
                }
            });
            state.note_stmt(stmt);
            if let Statement::Store {
                place,
                value,
                reuse,
            } = stmt
            {
                let closed = state.by_root.get_mut(&place.local).and_then(|open| {
                    let i = open.iter().position(|t| *t == place)?;
                    Some(open.swap_remove(i))
                });
                if let Some(closed) = closed {
                    if state.by_root.get(&place.local).is_some_and(Vec::is_empty) {
                        state.by_root.remove(&place.local);
                    }
                    update_index_users(&mut state.index_users, closed, false);
                } else if reuse.is_some()
                    || counted_value(function, value)
                    || overlapping(state.by_root.get(&place.local).map(Vec::as_slice), place)
                {
                    found = found.or(Some(place.local));
                }
            } else if let Statement::Take { place, .. } = stmt {
                state.by_root.entry(place.local).or_default().push(place);
                update_index_users(&mut state.index_users, place, true);
            }
        }
        effects::terminator(&block.term, MirState::Placed, &mut |local, _, at| {
            if found.is_none() {
                tick_take();
                if let Some(open) = state.by_root.get(&local)
                    && open.iter().any(|t| {
                        tick_take();
                        overlaps(t, local, at)
                    })
                {
                    found = Some(local);
                }
            }
        });
        if let Some(local) = found.or_else(|| state.by_root.keys().copied().min_by_key(|id| id.0)) {
            return Err(Violation {
                block: BlockId(b),
                local,
                rule: Rule::Take,
            });
        }
    }
    Ok(())
}

/// Per-block tracking state for Rule 6's open takes and lazy branch guard.
struct BlockTakes<'a> {
    by_root: FxHashMap<LocalId, Vec<&'a Place>>,
    index_users: FxHashMap<LocalId, usize>,
    guard: Option<TakeGuard>,
    killed_before: Option<FxHashSet<LocalId>>,
    and_killed: bool,
}

impl BlockTakes<'_> {
    fn note_stmt(&mut self, stmt: &Statement) {
        if let Some(killed) = self.killed_before.as_mut() {
            let guard = self.guard.as_ref();
            effects::statement(stmt, MirState::Placed, &mut |local, effect, _| {
                if effect.kills() || effect == Effect::Write {
                    killed.insert(local);
                    if guard.is_some_and(|g| g.and_locals.contains(&local)) {
                        self.and_killed = true;
                    }
                }
            });
        }
    }

    /// Checks whether a mention of `(local, at)` conflicts with an open take on `local`.
    fn conflicts(
        &mut self,
        function: &Function,
        graph: &Graph,
        (block_idx, block, stmt_idx): (usize, &super::Block, usize),
        (local, at, is_take): (LocalId, Option<&Place>, bool),
    ) -> bool {
        tick_take();
        let Some(open) = self.by_root.get(&local) else {
            return false;
        };
        open.iter().any(|taken| {
            tick_take();
            if !overlaps(taken, local, at) {
                return false;
            }
            if !is_take {
                return true;
            }
            let Some(place) = at else {
                return true;
            };
            let guard = self
                .guard
                .get_or_insert_with(|| TakeGuard::parse(function, graph, block_idx));
            if guard.is_empty() {
                return true;
            }
            if self.killed_before.is_none() {
                let mut set = FxHashSet::default();
                for prev in &block.stmts[..stmt_idx] {
                    effects::statement(prev, MirState::Placed, &mut |killed_local, eff, _| {
                        if eff.kills() || eff == Effect::Write {
                            set.insert(killed_local);
                            if guard.and_locals.contains(&killed_local) {
                                self.and_killed = true;
                            }
                        }
                    });
                }
                self.killed_before = Some(set);
            }
            if self.and_killed {
                return true;
            }
            let killed = self
                .killed_before
                .as_ref()
                .expect("`killed_before` should be initialized before checking a guard");
            !guard.separates(taken, place, killed)
        })
    }
}

/// An index operand that Rule 6 can compare: a whole local or an integer constant.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum IndexAtom {
    Local(LocalId),
    Const(i64),
}

impl Ord for IndexAtom {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (*self, *other) {
            (Self::Local(lhs), Self::Local(rhs)) => lhs.0.cmp(&rhs.0),
            (Self::Const(lhs), Self::Const(rhs)) => lhs.cmp(&rhs),
            (Self::Local(_), Self::Const(_)) => std::cmp::Ordering::Less,
            (Self::Const(_), Self::Local(_)) => std::cmp::Ordering::Greater,
        }
    }
}

impl PartialOrd for IndexAtom {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn canonical_pair(lhs: IndexAtom, rhs: IndexAtom) -> (IndexAtom, IndexAtom) {
    if lhs <= rhs { (lhs, rhs) } else { (rhs, lhs) }
}

fn index_atom(op: &Operand) -> Option<IndexAtom> {
    match op {
        Operand::Const(Const::Int(n, _)) => Some(IndexAtom::Const(*n)),
        Operand::Read(place) if place.projections.is_empty() => Some(IndexAtom::Local(place.local)),
        _ => None,
    }
}

/// The inequality clauses proven by the single predecessor's `Branch` into a block.
///
/// A multi-pair `Or` clause must match the full set of differing index steps between the two
/// places, while a single-pair clause matches any step.
struct TakeGuard {
    by_exact: FxHashSet<Vec<(IndexAtom, IndexAtom)>>,
    by_single: FxHashSet<(IndexAtom, IndexAtom)>,
    and_locals: FxHashSet<LocalId>,
}

impl TakeGuard {
    fn is_empty(&self) -> bool {
        self.by_exact.is_empty() && self.by_single.is_empty()
    }

    fn parse(function: &Function, graph: &Graph, block_idx: usize) -> Self {
        let empty = Self {
            by_exact: FxHashSet::default(),
            by_single: FxHashSet::default(),
            and_locals: FxHashSet::default(),
        };
        // Walk back past empty single-entry `TestPresent` blocks (from `rewalk_optional_place`)
        // so a `Branch` guard emitted before step 3 stays visible to Rule 6.
        let mut cur = block_idx;
        let (pred, cond_place) = loop {
            if cur == 0 {
                return empty;
            }
            let [p] = graph.preds(cur) else {
                return empty;
            };
            let p_block = &function.blocks[*p];
            match &p_block.term {
                Terminator::TestPresent { some, .. }
                | Terminator::TestPresentChain { some, .. }
                    if p_block.stmts.is_empty() && some.0 == cur =>
                {
                    cur = *p;
                }
                Terminator::Branch {
                    cond: Operand::Read(cond_place),
                    then,
                    else_,
                } if cond_place.projections.is_empty() && then.0 == cur && else_.0 != cur => {
                    break (*p, cond_place);
                }
                Terminator::Goto(_)
                | Terminator::Branch { .. }
                | Terminator::IfPresent { .. }
                | Terminator::TestPresent { .. }
                | Terminator::TestPresentChain { .. }
                | Terminator::SwitchTag { .. }
                | Terminator::SwitchValue { .. }
                | Terminator::Return(_)
                | Terminator::Panic { .. }
                | Terminator::AssertPanic { .. }
                | Terminator::Unreachable => return empty,
            }
        };
        let pred_block = &function.blocks[pred];
        let mut last_write: FxHashMap<LocalId, usize> = FxHashMap::default();
        let mut last_assign: FxHashMap<LocalId, (usize, &Rvalue)> = FxHashMap::default();
        for (idx, stmt) in pred_block.stmts.iter().enumerate() {
            tick_take();
            effects::statement(stmt, MirState::Placed, &mut |local, effect, _| {
                if effect.kills() || effect == Effect::Write {
                    last_write.insert(local, idx);
                }
            });
            if let Statement::Assign {
                dest: Some(dest),
                value,
            } = stmt
            {
                last_assign.insert(*dest, (idx, value));
            }
        }
        let mut parser = GuardParser {
            last_write: &last_write,
            last_assign: &last_assign,
            and_locals: FxHashSet::default(),
            seen_and: FxHashSet::default(),
            clause_roots: Vec::new(),
            visited_or: FxHashSet::default(),
            bad_or: FxHashSet::default(),
            by_exact: FxHashSet::default(),
            by_single: FxHashSet::default(),
        };
        parser.collect_and(cond_place.local, pred_block.stmts.len());
        parser.parse_clauses();
        Self {
            by_exact: parser.by_exact,
            by_single: parser.by_single,
            and_locals: parser.and_locals,
        }
    }

    fn separates(&self, first: &Place, second: &Place, killed_before: &FxHashSet<LocalId>) -> bool {
        let mut step_pairs = Vec::new();
        for pair in first.projections.iter().zip(&second.projections) {
            tick_take();
            if let (Projection::Index { index: ia, .. }, Projection::Index { index: ib, .. }) = pair
                && let (Some(xa), Some(xb)) = (index_atom(ia), index_atom(ib))
                && xa != xb
            {
                let killed = |atom| matches!(atom, IndexAtom::Local(local) if killed_before.contains(&local));
                if killed(xa) || killed(xb) {
                    continue;
                }
                step_pairs.push(canonical_pair(xa, xb));
            }
        }
        if step_pairs.is_empty() {
            return false;
        }
        step_pairs.sort_unstable();
        step_pairs.dedup();
        if step_pairs.len() > 1 {
            tick_take();
            if self.by_exact.contains(&step_pairs) {
                return true;
            }
        }
        step_pairs.iter().any(|key| {
            tick_take();
            self.by_single.contains(key)
        })
    }
}

struct GuardParser<'a> {
    last_write: &'a FxHashMap<LocalId, usize>,
    last_assign: &'a FxHashMap<LocalId, (usize, &'a Rvalue)>,
    and_locals: FxHashSet<LocalId>,
    seen_and: FxHashSet<usize>,
    clause_roots: Vec<(usize, &'a Rvalue)>,
    visited_or: FxHashSet<usize>,
    bad_or: FxHashSet<usize>,
    by_exact: FxHashSet<Vec<(IndexAtom, IndexAtom)>>,
    by_single: FxHashSet<(IndexAtom, IndexAtom)>,
}

impl<'a> GuardParser<'a> {
    /// Returns `local`'s last assignment strictly before `before` when no later write or kill
    /// touches `local`.
    fn last_unmodified_assign(&self, local: LocalId, before: usize) -> Option<(usize, &'a Rvalue)> {
        let &(pos, value) = self.last_assign.get(&local)?;
        if pos >= before {
            return None;
        }
        if self
            .last_write
            .get(&local)
            .is_some_and(|&write| write > pos)
        {
            return None;
        }
        Some((pos, value))
    }

    fn collect_and(&mut self, local: LocalId, before: usize) {
        tick_take();
        let Some((pos, value)) = self.last_unmodified_assign(local, before) else {
            return;
        };
        if !self.seen_and.insert(pos) {
            return;
        }
        if let Rvalue::Binary {
            op: BinaryOp::And,
            lhs,
            rhs,
            ..
        } = value
        {
            self.and_locals.insert(local);
            if let Some(lhs) = whole_local(lhs) {
                self.collect_and(lhs, pos);
            }
            if let Some(rhs) = whole_local(rhs) {
                self.collect_and(rhs, pos);
            }
        } else {
            self.clause_roots.push((pos, value));
        }
    }

    fn parse_clauses(&mut self) {
        let roots = std::mem::take(&mut self.clause_roots);
        for (pos, value) in roots {
            let mut pairs = Vec::new();
            let mut seen_or = FxHashSet::default();
            if self.collect_or(pos, pos, value, &mut seen_or, &mut pairs) {
                pairs.sort_unstable();
                pairs.dedup();
                tick_take();
                if let [only] = pairs.as_slice() {
                    self.by_single.insert(*only);
                } else {
                    self.by_exact.insert(pairs);
                }
            }
        }
    }

    fn collect_or(
        &mut self,
        root_pos: usize,
        pos: usize,
        value: &'a Rvalue,
        seen_or: &mut FxHashSet<usize>,
        pairs: &mut Vec<(IndexAtom, IndexAtom)>,
    ) -> bool {
        tick_take();
        // Skip `Or` children that are already collected as stronger `And` clauses.
        // Reject cross-clause shared `Or` nodes so the walk stays linear in the block size.
        if (pos != root_pos && self.seen_and.contains(&pos)) || self.bad_or.contains(&pos) {
            return false;
        }
        if !seen_or.insert(pos) {
            return true;
        }
        if matches!(
            value,
            Rvalue::Binary {
                op: BinaryOp::Or,
                ..
            }
        ) && !self.visited_or.insert(pos)
        {
            return false;
        }
        let ok = match value {
            Rvalue::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
                ..
            } => {
                let (Some(lhs), Some(rhs)) = (whole_local(lhs), whole_local(rhs)) else {
                    return self.mark_bad_or(pos);
                };
                let Some((lpos, lval)) = self.last_unmodified_assign(lhs, pos) else {
                    return self.mark_bad_or(pos);
                };
                if !self.collect_or(root_pos, lpos, lval, seen_or, pairs) {
                    return self.mark_bad_or(pos);
                }
                let Some((rpos, rval)) = self.last_unmodified_assign(rhs, pos) else {
                    return self.mark_bad_or(pos);
                };
                self.collect_or(root_pos, rpos, rval, seen_or, pairs)
            }
            Rvalue::Equal {
                negated: true,
                lhs,
                rhs,
                calls: false,
                none: None,
            } => {
                let (Some(xa), Some(xb)) = (index_atom(lhs), index_atom(rhs)) else {
                    return self.mark_bad_or(pos);
                };
                if xa == xb {
                    return self.mark_bad_or(pos);
                }
                for atom in [xa, xb] {
                    if let IndexAtom::Local(id) = atom {
                        // Reject self-clobbering comparisons such as `i = (i != j)`.
                        if self.last_write.get(&id).is_some_and(|&write| write >= pos) {
                            return self.mark_bad_or(pos);
                        }
                    }
                }
                pairs.push(canonical_pair(xa, xb));
                true
            }
            _ => false,
        };
        if !ok {
            self.bad_or.insert(pos);
        }
        ok
    }

    fn mark_bad_or(&mut self, pos: usize) -> bool {
        self.bad_or.insert(pos);
        false
    }
}

fn whole_local(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Read(place) if place.projections.is_empty() => Some(place.local),
        _ => None,
    }
}

/// Whether an index of `t` reads `local`.
fn indexed_by(t: &Place, local: LocalId) -> bool {
    let mut found = false;
    for_each_index_local(t, |read| found |= read == local);
    found
}

/// Counts or removes each local that an index of `place` reads.
fn update_index_users(index_users: &mut FxHashMap<LocalId, usize>, place: &Place, add: bool) {
    for_each_index_local(place, |read| {
        if add {
            *index_users.entry(read).or_default() += 1;
        } else {
            let prev = index_users[&read];
            if prev == 1 {
                index_users.remove(&read);
            } else {
                index_users.insert(read, prev - 1);
            }
        }
    });
}

/// Calls `f` for each local read by an index projection of `place`.
fn for_each_index_local(place: &Place, mut f: impl FnMut(LocalId)) {
    for projection in &place.projections {
        match projection {
            Projection::Index { index, .. } => {
                effects::operand(index, MirState::Placed, &mut |read, _, _| f(read));
            }
            Projection::Payload { .. }
            | Projection::Some
            | Projection::StructField { .. }
            | Projection::Box => {}
        }
    }
}

fn overlapping(taken: Option<&[&Place]>, place: &Place) -> bool {
    taken.is_some_and(|open| {
        open.iter().any(|t| {
            tick_take();
            overlaps(t, place.local, Some(place))
        })
    })
}

/// Whether a mention of `local`, through `place` or whole, may touch the taken place `t`:
/// the same root, and one path a prefix of the other. Two different constant indexes are apart;
/// any other two indexes may be equal.
fn overlaps(taken: &Place, local: LocalId, place: Option<&Place>) -> bool {
    taken.local == local
        && place.is_none_or(|place| {
            taken
                .projections
                .iter()
                .zip(&place.projections)
                .all(|pair| match pair {
                    (
                        Projection::Index { index: lhs_idx, .. },
                        Projection::Index { index: rhs_idx, .. },
                    ) => !matches!(
                        (index_atom(lhs_idx), index_atom(rhs_idx)),
                        (Some(IndexAtom::Const(lhs_val)), Some(IndexAtom::Const(rhs_val)))
                            if lhs_val != rhs_val
                    ),
                    (lhs, rhs) => lhs == rhs,
                })
        })
}

/// Per function, what each local's region queries, over the dominator tree's pre-order.
struct Shape {
    /// Per block, the least depth in the dominator tree where an edge from it meets its
    /// target's dominators: the target's when it dominates the block, else its immediate
    /// dominator's. An edge from `S`'s subtree leaves it exactly when that depth is less than
    /// `S`'s.
    meet: RangeMin,
    /// The same over the edges whose ends share a strongly connected component. A path from
    /// `S` that leaves its subtree comes back to `S` exactly along such an edge.
    back: RangeMin,
    /// Each block's strongly connected component.
    component: Vec<usize>,
    /// The target of each edge `y -> z` where `y` is not `z`'s immediate dominator, by `y`'s
    /// pre-order number, with `z`'s depth as its value. `z` is then in the dominance frontier
    /// of each block from `y` up to the one below `z`'s immediate dominator: of `x` when `y`
    /// is in `x`'s subtree and `z` is no deeper than `x`.
    joins: Wavelet,
    /// The edges from the block at pre-order `i`, at `join_at[i]..join_at[i + 1]`.
    join_at: Vec<usize>,
    /// The `return` blocks before each pre-order number.
    returns: Vec<usize>,
}

impl Shape {
    fn new(function: &Function, graph: &Graph, tree: &Tree) -> Self {
        let component = components(graph, tree);
        let depth = |block: usize| u32::try_from(tree.depth(block)).unwrap_or(u32::MAX);
        let mut meet = Vec::with_capacity(tree.len());
        let mut back = Vec::with_capacity(tree.len());
        let mut joins = Vec::new();
        let mut join_to = Vec::new();
        let mut join_at = Vec::with_capacity(tree.len() + 1);
        let mut returns = Vec::with_capacity(tree.len() + 1);
        returns.push(0);
        for pre in 0..tree.len() {
            let block = tree.at(pre);
            let (mut least, mut least_back) = (u32::MAX, u32::MAX);
            join_at.push(joins.len());
            for &to in graph.succs(block) {
                let meets = if tree.dominates(to, block) {
                    depth(to)
                } else {
                    depth(to) - 1
                };
                least = least.min(meets);
                if component[to] == component[block] {
                    least_back = least_back.min(meets);
                }
                if tree.parent(to) != block {
                    joins.push(depth(to));
                    join_to.push(to);
                }
            }
            meet.push(least);
            back.push(least_back);
            let ends = matches!(function.blocks[block].term, Terminator::Return(_));
            returns.push(returns[returns.len() - 1] + usize::from(ends));
        }
        join_at.push(joins.len());
        Shape {
            meet: RangeMin::new(meet),
            back: RangeMin::new(back),
            component,
            joins: Wavelet::new(&joins, &join_to),
            join_at,
            returns,
        }
    }

    fn returns(&self, from: usize, to: usize) -> bool {
        count(2);
        self.returns[to + 1] > self.returns[from]
    }
}

/// Each reachable block's strongly connected component, by Kosaraju's two walks: a block's
/// post-order along the edges from `bb0`, then backwards along them from each block in reverse
/// post-order. An unreachable block's is `NONE`.
fn components(graph: &Graph, tree: &Tree) -> Vec<usize> {
    let n = graph.len();
    let mut order = Vec::with_capacity(tree.len());
    let mut seen = vec![false; n];
    seen[0] = true;
    let mut stack = vec![(0, graph.succs(0), 0)];
    while let Some(&mut (block, succs, ref mut next)) = stack.last_mut() {
        if let Some(&to) = succs.get(*next) {
            *next += 1;
            if !seen[to] {
                seen[to] = true;
                stack.push((to, graph.succs(to), 0));
            }
        } else {
            order.push(block);
            stack.pop();
        }
    }
    let mut component = vec![NONE; n];
    let mut flood = Vec::new();
    for &root in order.iter().rev() {
        if component[root] != NONE {
            continue;
        }
        component[root] = root;
        flood.push(root);
        while let Some(block) = flood.pop() {
            for &pred in graph.preds(block) {
                if tree.reachable(pred) && component[pred] == NONE {
                    component[pred] = root;
                    flood.push(pred);
                }
            }
        }
    }
    component
}

/// Values at positions, as a wavelet matrix: one bit level per value bit, high to low, each
/// level's bits in the order the levels above sorted the positions by. It reports the items at
/// a range of positions whose values lie in a range, each query in time proportional to its
/// answers and the bits of a value, and the whole in a bit and an item per position.
pub(in crate::mir) mod wavelet {
    use self::matrix::{Level, Matrix};

    /// The levels and items. Their fields are private, so every read, `report`'s too, is
    /// counted.
    mod matrix {
        pub(super) struct Matrix {
            levels: Vec<Level>,
            /// The items in the order the last level sorted them.
            items: Vec<usize>,
        }

        pub(super) struct Level {
            words: Vec<u64>,
            /// The ones before each word.
            ones: Vec<usize>,
            zeros: usize,
        }

        impl Level {
            pub(super) fn new(words: Vec<u64>, zeros: usize) -> Self {
                let mut ones = Vec::with_capacity(words.len() + 1);
                ones.push(0);
                for &word in &words {
                    ones.push(ones[ones.len() - 1] + word.count_ones() as usize);
                }
                Level { words, ones, zeros }
            }
        }

        impl Matrix {
            pub(super) fn new(levels: Vec<Level>, items: Vec<usize>) -> Self {
                super::super::count((levels.len() + 1) * items.len());
                Matrix { levels, items }
            }

            /// How many bit levels there are.
            pub(super) fn levels(&self) -> usize {
                self.levels.len()
            }

            /// The zeros of level `level`.
            pub(super) fn zeros(&self, level: usize) -> usize {
                super::super::count(1);
                self.levels[level].zeros
            }

            /// The zeros of level `level` before position `at`.
            pub(super) fn zeros_before(&self, level: usize, at: usize) -> usize {
                super::super::count(1);
                let this = &self.levels[level];
                let (word, bit) = (at / 64, at % 64);
                let below = this
                    .words
                    .get(word)
                    .map_or(0, |&w| (w & ((1 << bit) - 1)).count_ones() as usize);
                at - this.ones[word] - below
            }

            pub(super) fn item(&self, at: usize) -> usize {
                super::super::count(1);
                self.items[at]
            }
        }
    }

    pub(in crate::mir) struct Wavelet {
        matrix: Matrix,
    }

    impl Wavelet {
        pub(in crate::mir) fn new(values: &[u32], items: &[usize]) -> Self {
            let bits = 32 - values.iter().max().map_or(0, |max| max.leading_zeros());
            let mut order: Vec<usize> = (0..values.len()).collect();
            let mut levels = Vec::with_capacity(bits as usize);
            for bit in (0..bits).rev() {
                let one = |at: usize| values[at] >> bit & 1 == 1;
                let mut words = vec![0u64; values.len().div_ceil(64)];
                for (i, &at) in order.iter().enumerate() {
                    if one(at) {
                        words[i / 64] |= 1 << (i % 64);
                    }
                }
                let (mut low, high): (Vec<usize>, Vec<usize>) =
                    order.iter().partition(|&&at| !one(at));
                let zeros = low.len();
                low.extend(high);
                order = low;
                levels.push(Level::new(words, zeros));
            }
            let items = order.iter().map(|&at| items[at]).collect();
            Wavelet {
                matrix: Matrix::new(levels, items),
            }
        }

        /// Calls `f` with the item at each position of `from..to` whose value lies in
        /// `low..=high`.
        pub(in crate::mir) fn report(
            &self,
            from: usize,
            to: usize,
            low: u32,
            high: u32,
            stack: &mut Vec<(usize, usize, usize, u64)>,
            mut f: impl FnMut(usize),
        ) {
            let bits = self.matrix.levels();
            stack.clear();
            stack.push((0, from, to, 0));
            while let Some((level, from, to, base)) = stack.pop() {
                super::count(1);
                let width = 1u64 << (bits - level);
                if from >= to || base > u64::from(high) || base + width <= u64::from(low) {
                    continue;
                }
                if level == bits {
                    for at in from..to {
                        f(self.matrix.item(at));
                    }
                    continue;
                }
                let (from0, to0) = (
                    self.matrix.zeros_before(level, from),
                    self.matrix.zeros_before(level, to),
                );
                let zeros = self.matrix.zeros(level);
                stack.push((level + 1, from0, to0, base));
                stack.push((
                    level + 1,
                    zeros + from - from0,
                    zeros + to - to0,
                    base + width / 2,
                ));
            }
        }
    }
}

/// The least of fixed values over a range of positions, each query in constant time and the
/// whole in linear memory: per block of 64 positions, each position's mask of the minima of
/// its block so far, and over the blocks a sparse table of their least positions.
pub(in crate::mir) mod range {
    use self::tables::Tables;

    /// The tables. Their fields are private, so every read, `argmin`'s too, is counted.
    mod tables {
        pub(super) struct Tables {
            values: Vec<u32>,
            /// Bit `j` of `masks[i]`: the position `j` of `i`'s block holds a value less than
            /// every one after it up to `i`.
            masks: Vec<u64>,
            /// `table[k][b]`: the position of the least value in blocks `b..b + 2^k`.
            table: Vec<Vec<usize>>,
        }

        impl Tables {
            pub(super) fn new(values: Vec<u32>, masks: Vec<u64>, table: Vec<Vec<usize>>) -> Self {
                super::super::count(
                    values.len() + masks.len() + table.iter().map(Vec::len).sum::<usize>(),
                );
                Tables {
                    values,
                    masks,
                    table,
                }
            }

            pub(super) fn value(&self, at: usize) -> u32 {
                super::super::count(1);
                self.values[at]
            }

            pub(super) fn mask(&self, at: usize) -> u64 {
                super::super::count(1);
                self.masks[at]
            }

            pub(super) fn table(&self, k: usize, block: usize) -> usize {
                super::super::count(1);
                self.table[k][block]
            }
        }
    }

    pub(in crate::mir) struct RangeMin {
        tables: Tables,
    }

    impl RangeMin {
        pub(in crate::mir) fn new(values: Vec<u32>) -> Self {
            let mut masks = vec![0; values.len()];
            let mut least = Vec::with_capacity(values.len().div_ceil(64));
            for (b, chunk) in values.chunks(64).enumerate() {
                let mut mask: u64 = 0;
                for (j, &value) in chunk.iter().enumerate() {
                    while mask != 0 {
                        let top = 63 - mask.leading_zeros() as usize;
                        if chunk[top] < value {
                            break;
                        }
                        mask &= !(1 << top);
                    }
                    mask |= 1 << j;
                    masks[b * 64 + j] = mask;
                }
                least.push(b * 64 + mask.trailing_zeros() as usize);
            }
            let less = |a: usize, b: usize| if values[b] < values[a] { b } else { a };
            let mut table = vec![least];
            while 1 << table.len() <= table[0].len() {
                let half = 1 << (table.len() - 1);
                let below = &table[table.len() - 1];
                let next = (0..below.len() - half)
                    .map(|b| less(below[b], below[b + half]))
                    .collect();
                table.push(next);
            }
            RangeMin {
                tables: Tables::new(values, masks, table),
            }
        }

        pub(in crate::mir) fn get(&self, at: usize) -> u32 {
            self.tables.value(at)
        }

        /// The position of a least value at `from..=to`.
        pub(in crate::mir) fn argmin(&self, from: usize, to: usize) -> usize {
            let (first, last) = (from / 64, to / 64);
            if first == last {
                return self.within(from, to);
            }
            let mut best = self.less(
                self.within(from, first * 64 + 63),
                self.within(last * 64, to),
            );
            if first + 1 < last {
                let (a, b) = (first + 1, last - 1);
                let k = (b - a + 1).ilog2() as usize;
                let blocks = self.less(
                    self.tables.table(k, a),
                    self.tables.table(k, b + 1 - (1 << k)),
                );
                best = self.less(best, blocks);
            }
            best
        }

        pub(in crate::mir) fn min(&self, from: usize, to: usize) -> u32 {
            self.get(self.argmin(from, to))
        }

        /// The least at `from..=to`, both in one block: the first minimum at or after `from`
        /// that is still one at `to`.
        fn within(&self, from: usize, to: usize) -> usize {
            let mask = self.tables.mask(to) & (u64::MAX << (from % 64));
            (to & !63) + mask.trailing_zeros() as usize
        }

        fn less(&self, a: usize, b: usize) -> usize {
            if self.get(b) < self.get(a) { b } else { a }
        }
    }
}

/// The buffers of one local's region, kept for the next local. Per block, the last region
/// stamped there, so nothing is cleared between locals.
struct Scratch {
    stamp: Vec<usize>,
    next: usize,
    /// Each node block's events, at `events[from[block]..to[block]]`.
    from: Vec<usize>,
    to: Vec<usize>,
    /// The node blocks, in pre-order: the scope block first.
    blocks: Vec<usize>,
    /// The nodes whose frontier is still to search, deepest first.
    work: BinaryHeap<(usize, usize)>,
    /// The subtrees searched, as pre-order ranges keyed by their first number.
    searched: BTreeMap<usize, usize>,
    /// Ranges of positions in `Shape::joins` to search, and the search's own stack.
    ranges: Vec<(usize, usize)>,
    found: Vec<usize>,
    levels: Vec<(usize, usize, usize, u64)>,
    /// Each predecessor of a node inside the region: its pre-order number, the block and the
    /// node.
    queries: Vec<(usize, usize, usize)>,
    /// Each node's inputs, as the node whose set it reads and the predecessor block, grouped
    /// by node: node `i`'s are at `inputs[input_at[i]..input_at[i + 1]]`.
    links: Vec<(usize, (usize, usize))>,
    inputs: Vec<(usize, usize)>,
    input_at: Vec<usize>,
    /// The nodes that read each node's set, grouped as the inputs are.
    fed: Vec<(usize, usize)>,
    feeds: Vec<usize>,
    feed_at: Vec<usize>,
    /// One past the last node in each node's subtree.
    end: Vec<usize>,
    stack: Vec<usize>,
    out: Vec<States>,
    queued: Vec<bool>,
    queue: BinaryHeap<Reverse<usize>>,
    /// Active `(slice, start, end)` ranges of root kills in the current block.
    kill_ranges: Vec<(KillRef, usize, usize)>,
}

impl Scratch {
    fn new(blocks: usize) -> Self {
        Scratch {
            stamp: vec![0; blocks],
            next: 0,
            from: vec![0; blocks],
            to: vec![0; blocks],
            blocks: Vec::new(),
            work: BinaryHeap::new(),
            searched: BTreeMap::new(),
            ranges: Vec::new(),
            found: Vec::new(),
            levels: Vec::new(),
            queries: Vec::new(),
            links: Vec::new(),
            inputs: Vec::new(),
            input_at: Vec::new(),
            fed: Vec::new(),
            feeds: Vec::new(),
            feed_at: Vec::new(),
            end: Vec::new(),
            stack: Vec::new(),
            out: Vec::new(),
            queued: Vec::new(),
            queue: BinaryHeap::new(),
            kill_ranges: Vec::new(),
        }
    }

    /// Adds `block` to the region's nodes, unless it is one already.
    fn add(&mut self, block: usize) -> bool {
        let new = self.stamp[block] != self.next;
        if new {
            self.stamp[block] = self.next;
            self.from[block] = 0;
            self.to[block] = 0;
            self.blocks.push(block);
        }
        new
    }
}

/// Groups `pairs` by key: key `k`'s values go to `values[at[k]..at[k + 1]]`, in order.
fn group<T: Copy + Default>(
    pairs: &[(usize, T)],
    keys: usize,
    at: &mut Vec<usize>,
    values: &mut Vec<T>,
) {
    at.clear();
    at.resize(keys + 1, 0);
    for &(key, _) in pairs {
        at[key + 1] += 1;
    }
    for key in 0..keys {
        at[key + 1] += at[key];
    }
    values.clear();
    values.resize(pairs.len(), T::default());
    for &(key, value) in pairs {
        values[at[key]] = value;
        at[key] += 1;
    }
    // Each `at[k]` now ends key `k`, which is where key `k + 1` starts.
    at.rotate_right(1);
    at[0] = 0;
}

struct CheckError {
    violation: Violation,
    seq: usize,
}

/// One local's region.
struct Region<'a> {
    function: &'a Function,
    graph: &'a Graph,
    tree: &'a Tree,
    shape: &'a Shape,
    local: LocalId,
    scope: usize,
    events: &'a [Event],
    /// Borrowed closure environment slots, allocated only for capturing closures.
    env_mask: Option<&'a [bool]>,
    /// Where the root of a borrow is killed.
    root: Option<(&'a RootKills, &'a [KillRef])>,
    /// The function's clobbers, when the local is unstable.
    clobbers: Option<&'a Clobbers>,
}

impl Region<'_> {
    fn violation(&self, block: usize, rule: Rule) -> Violation {
        Violation {
            block: BlockId(block),
            local: self.local,
            rule,
        }
    }

    /// Runs the region's fixpoint. `observe` sees each event with the set it is applied to.
    fn check(
        &self,
        scratch: &mut Scratch,
        mut dfs_queries: Option<&mut Vec<BorrowQuery>>,
        observe: &mut impl FnMut(&Event, States),
    ) -> Result<(), CheckError> {
        let param = self.local.0 < self.function.params;
        if self.events.is_empty() && !param {
            // Lowering never reached the local: dead code after a `return`.
            return Ok(());
        }
        for event in self.events {
            if !self.tree.reachable(self.scope) || !self.tree.dominates(self.scope, event.block) {
                return Err(CheckError {
                    violation: self.violation(event.block, Rule::Scope),
                    seq: 0,
                });
            }
        }
        let outside = self.nodes(scratch);
        let s = scratch;
        let count = s.blocks.len();
        let init = if self.borrowed_param() {
            BORROWED
        } else if param {
            OWNED
        } else {
            EMPTY
        };
        // What reaches the scope block from outside the region: empty, and ended once a
        // borrow's end or a release leaves it ended along a path that comes back.
        let mut from_outside = if outside { EMPTY } else { 0 };
        s.out.clear();
        s.out.resize(count, 0);
        s.queued.clear();
        s.queued.resize(count, false);
        s.queue.clear();
        s.queue.push(Reverse(0));
        s.queued[0] = true;
        let mut seq = 0;
        while let Some(Reverse(i)) = s.queue.pop() {
            s.queued[i] = false;
            let block = s.blocks[i];
            let mut states = if block == 0 { init } else { 0 };
            if i == 0 {
                states |= from_outside;
            }
            for &(from, pred) in &s.inputs[s.input_at[i]..s.input_at[i + 1]] {
                states |= self.edge(s.blocks[from], s.out[from], pred, block);
            }
            let (out, back) =
                self.transfer(s, i, states, &mut seq, dfs_queries.as_deref_mut(), observe)?;
            if back & ENDED != 0 && from_outside & ENDED == 0 {
                from_outside |= ENDED;
                // The queue takes the least node first, so the scope block is never queued here.
                s.queued[0] = true;
                s.queue.push(Reverse(0));
            }
            if out != s.out[i] {
                s.out[i] = out;
                for &next in &s.feeds[s.feed_at[i]..s.feed_at[i + 1]] {
                    if !s.queued[next] {
                        s.queued[next] = true;
                        s.queue.push(Reverse(next));
                    }
                }
            }
        }
        Ok(())
    }

    /// Fills `scratch` with the region's nodes in pre-order, the scope block first, their
    /// inputs and their subtrees. Whether the scope block has a predecessor outside the region.
    fn nodes(&self, s: &mut Scratch) -> bool {
        let tree = self.tree;
        let scope = self.scope;
        let inside = |block: usize| tree.reachable(block) && tree.dominates(scope, block);
        s.next += 1;
        s.blocks.clear();
        s.add(scope);
        for (at, event) in self.events.iter().enumerate() {
            if s.add(event.block) || s.to[event.block] == 0 {
                s.from[event.block] = at;
            }
            s.to[event.block] = at + 1;
            if let Terminator::IfPresent { optional, none, .. } =
                self.function.blocks[event.block].term
                && optional == self.local
                && inside(none.0)
            {
                s.add(none.0);
            }
        }
        self.frontier(s);
        s.blocks.sort_unstable_by_key(|&block| tree.pre(block));
        let mut outside = false;
        s.queries.clear();
        for (i, &block) in s.blocks.iter().enumerate() {
            for &pred in self.graph.preds(block) {
                if inside(pred) {
                    s.queries.push((tree.pre(pred), pred, i));
                } else if tree.reachable(pred) {
                    outside = true;
                }
            }
        }
        s.queries.sort_unstable();
        // Each predecessor's nearest dominating node, by one sweep in pre-order with the
        // nodes that dominate the current point on a stack.
        let count = s.blocks.len();
        s.end.clear();
        s.end.resize(count, count);
        s.stack.clear();
        s.links.clear();
        let mut next = 0;
        let mut query = 0;
        while next < count || query < s.queries.len() {
            let node_pre = s.blocks.get(next).map_or(NONE, |&block| tree.pre(block));
            let query_pre = s.queries.get(query).map_or(NONE, |query| query.0);
            let pre = node_pre.min(query_pre);
            while let Some(&top) = s.stack.last()
                && tree.last(s.blocks[top]) < pre
            {
                s.end[top] = next;
                s.stack.pop();
            }
            if node_pre <= query_pre {
                s.stack.push(next);
                next += 1;
            } else {
                let (_, pred, to) = s.queries[query];
                let from = *s
                    .stack
                    .last()
                    .expect("the scope block should dominate every block of the region");
                s.links.push((to, (from, pred)));
                query += 1;
            }
        }
        group(&s.links, count, &mut s.input_at, &mut s.inputs);
        s.fed.clear();
        s.fed
            .extend(s.links.iter().map(|&(to, (from, _))| (from, to)));
        group(&s.fed, count, &mut s.feed_at, &mut s.feeds);
        outside
    }

    /// Adds the iterated dominance frontier of the nodes, within the region, deepest node
    /// first. A node's frontier within the region is the targets of the join edges from its
    /// subtree that are deeper than the scope block and no deeper than the node. A subtree
    /// searched already holds no other such edge, since a node below the one searching is
    /// deeper, so each edge is found at most once. The scope block's frontier within the
    /// region is at most itself.
    ///
    /// The query is two-sided because a one-sided one, all edges no deeper than the node,
    /// also finds the edges that leave the region. With `n` locals each mentioned in an `if`
    /// whose body holds many `break`s, every local would find every `break`: `O(n * breaks)`.
    fn frontier(&self, s: &mut Scratch) {
        let (tree, shape) = (self.tree, self.shape);
        let low = u32::try_from(tree.depth(self.scope) + 1).unwrap_or(u32::MAX);
        s.work.clear();
        s.searched.clear();
        for &block in &s.blocks[1..] {
            s.work.push((tree.depth(block), block));
        }
        while let Some((depth, block)) = s.work.pop() {
            let (first, last) = (tree.pre(block), tree.last(block));
            let mut from = first;
            while let Some((&inner, &end)) = s.searched.range(first..=last).next() {
                s.ranges.push((shape.join_at[from], shape.join_at[inner]));
                s.searched.remove(&inner);
                from = end + 1;
            }
            s.ranges
                .push((shape.join_at[from], shape.join_at[last + 1]));
            s.searched.insert(first, last);
            let high = u32::try_from(depth).unwrap_or(u32::MAX);
            while let Some((a, b)) = s.ranges.pop() {
                let found = &mut s.found;
                shape
                    .joins
                    .report(a, b, low, high, &mut s.levels, |join| found.push(join));
            }
            for at in 0..s.found.len() {
                let join = s.found[at];
                if s.add(join) {
                    s.work.push((tree.depth(join), join));
                }
            }
            s.found.clear();
        }
    }

    /// The set on the edge from `pred`, which holds the set `out` of node `from`, to `to`.
    fn edge(&self, from: usize, out: States, pred: usize, to: usize) -> States {
        if from == pred
            && let Terminator::IfPresent {
                optional,
                some,
                none,
            } = self.function.blocks[pred].term
            && optional == self.local
        {
            let mut states = 0;
            if none.0 == to {
                states |= EMPTY;
            }
            if some.0 == to {
                states |= out;
            }
            return states;
        }
        out
    }

    /// Node `i`'s set at its end, and the states that leave the region from it or from the
    /// blocks it covers (those of its subtree outside its node children's) along a path back
    /// to the scope block. Checks the rules on the way.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps one block's event loop, kill checks, and subtree covers together"
    )]
    fn transfer(
        &self,
        s: &mut Scratch,
        i: usize,
        mut states: States,
        seq: &mut usize,
        mut dfs_queries: Option<&mut Vec<BorrowQuery>>,
        observe: &mut impl FnMut(&Event, States),
    ) -> Result<(States, States), CheckError> {
        let block = s.blocks[i];
        s.kill_ranges.clear();
        if let Some((root, refs)) = self.root {
            for &kref in refs {
                let (start, end) = by_block_range(&root.get(kref).events, block);
                if start < end {
                    s.kill_ranges.push((kref, start, end));
                }
            }
        }
        let events = &self.events[s.from[block]..s.to[block]];
        // Whether a clobber lies in statements `from..to`, one test per gap between events.
        let prefix = self.clobbers.map(|clobbers| &clobbers.prefix[block]);
        let clobbered = |from: usize, to: usize| {
            prefix.is_some_and(|prefix| {
                count(1);
                prefix[to] != prefix[from]
            })
        };
        let mut previous = 0;
        let mut prev_checked_end: Option<usize> = None;
        for event in events {
            let gap = match prev_checked_end {
                None => Some((0, event.at)),
                Some(prev) if prev < event.at => Some((prev + 1, event.at)),
                Some(_) => None,
            };
            prev_checked_end = Some(event.at);
            if states & BORROWED != 0
                && let Some((lo, hi)) = gap
                && let Some(queries) = dfs_queries.as_deref_mut()
            {
                queries.push(BorrowQuery::Interval {
                    seq: *seq,
                    block,
                    lo,
                    hi,
                });
                *seq += 1;
            }
            // The root's kills in a statement come before the statement's own effects, and its
            // clobber after them: a call reads its arguments first.
            if let Some((root, _)) = self.root {
                let mut killed = false;
                for &mut (kref, ref mut start, end) in &mut s.kill_ranges {
                    if *start < end {
                        count(1);
                        let kills = &root.get(kref).events[*start..end];
                        let gap = kills.partition_point(|kill| kill.at <= event.at);
                        if gap > 0 {
                            killed = true;
                            *start += gap;
                        }
                    }
                }
                if killed && states & BORROWED != 0 {
                    return Err(CheckError {
                        violation: self.violation(block, Rule::Borrow),
                        seq: *seq,
                    });
                }
            }
            if clobbered(previous, event.at) && states & BORROWED != 0 {
                return Err(CheckError {
                    violation: self.violation(block, Rule::Borrow),
                    seq: *seq,
                });
            }
            previous = event.at;
            observe(event, states);
            states = self
                .apply(block, event, states)
                .map_err(|violation| CheckError {
                    violation,
                    seq: *seq,
                })?;
        }
        if states & BORROWED != 0
            && let Some(queries) = dfs_queries.as_deref_mut()
        {
            let lo = prev_checked_end.map_or(0, |prev| prev + 1);
            queries.push(BorrowQuery::Interval {
                seq: *seq,
                block,
                lo,
                hi: usize::MAX,
            });
            *seq += 1;
        }
        let end = self.function.blocks[block].stmts.len();
        let remaining_kill = s.kill_ranges.iter().any(|&(_, start, end)| start < end);
        if (remaining_kill || clobbered(previous, end)) && states & BORROWED != 0 {
            return Err(CheckError {
                violation: self.violation(block, Rule::Borrow),
                seq: *seq,
            });
        }
        if let Terminator::Return(_) = self.function.blocks[block].term {
            self.at_return(block, states)
                .map_err(|violation| CheckError {
                    violation,
                    seq: *seq,
                })?;
        }
        let mut back = 0;
        for &to in self.graph.succs(block) {
            if !self.tree.dominates(self.scope, to) {
                let states = self.edge(block, states, block, to);
                self.leave(block, states).map_err(|violation| CheckError {
                    violation,
                    seq: *seq,
                })?;
                if self.shape.component[to] == self.shape.component[block] {
                    back |= states;
                }
            }
        }
        let tree = self.tree;
        let mut from = tree.pre(block) + 1;
        let mut child = i + 1;
        while from <= tree.last(block) {
            let to = if child < s.end[i] {
                tree.pre(s.blocks[child])
            } else {
                tree.last(block) + 1
            };
            if from < to {
                back |= self.cover(from, to - 1, states, seq, dfs_queries.as_deref_mut())?;
            }
            if child >= s.end[i] {
                break;
            }
            from = tree.last(s.blocks[child]) + 1;
            child = s.end[child];
        }
        Ok((states, back))
    }

    /// Checks the blocks at pre-order `from..=to`, which hold `states` throughout: the root's
    /// kills, the returns and the exits. The states that leave the region from them along a
    /// path back to the scope block.
    fn cover(
        &self,
        from: usize,
        to: usize,
        states: States,
        seq: &mut usize,
        dfs_queries: Option<&mut Vec<BorrowQuery>>,
    ) -> Result<States, CheckError> {
        if states & BORROWED != 0 {
            if let Some((root, refs)) = self.root {
                for &kref in refs {
                    let kills = &root.get(kref).pres;
                    count(1);
                    let at = kills.partition_point(|&pre| pre < from);
                    if kills.get(at).is_some_and(|&pre| pre <= to) {
                        return Err(CheckError {
                            violation: self.violation(self.tree.at(kills[at]), Rule::Borrow),
                            seq: *seq,
                        });
                    }
                }
            }
            if let Some(queries) = dfs_queries {
                queries.push(BorrowQuery::Cover {
                    seq: *seq,
                    from,
                    to,
                });
                *seq += 1;
            }
            if let Some(clobbers) = self.clobbers {
                let kills = &clobbers.pres;
                count(1);
                let at = kills.partition_point(|&pre| pre < from);
                if kills.get(at).is_some_and(|&pre| pre <= to) {
                    return Err(CheckError {
                        violation: self.violation(self.tree.at(kills[at]), Rule::Borrow),
                        seq: *seq,
                    });
                }
            }
        }
        // Only a violation needs its block, which a search over the range finds.
        let owes = states & (OWNED | BORROWED) != 0;
        if owes && self.shape.returns(from, to) {
            let at = (from..=to)
                .find(|&pre| self.shape.returns(pre, pre))
                .expect("a range with a return should hold a return block");
            self.at_return(self.tree.at(at), states)
                .map_err(|violation| CheckError {
                    violation,
                    seq: *seq,
                })?;
        }
        let depth = self.tree.depth(self.scope);
        let at = self.shape.meet.argmin(from, to);
        if self.shape.meet.get(at) as usize >= depth {
            return Ok(0);
        }
        self.leave(self.tree.at(at), states)
            .map_err(|violation| CheckError {
                violation,
                seq: *seq,
            })?;
        if (self.shape.back.min(from, to) as usize) < depth {
            Ok(states)
        } else {
            Ok(0)
        }
    }

    /// One effect on the set, checked against rules 1, 2, 5, a write while borrowed and the end
    /// of a borrow.
    fn apply(&self, block: usize, event: &Event, states: States) -> Result<States, Violation> {
        let effect = event.effect;
        let token = self.function.locals[self.local.0].token;
        let misused = match effect {
            Effect::Read
            | Effect::ReadInPlace
            | Effect::Consume
            | Effect::Release
            | Effect::ScopeRelease => token,
            Effect::Free | Effect::Reuse => !token,
            Effect::ReadConsumed
            | Effect::Write
            | Effect::Assign
            | Effect::AssignBorrowed
            | Effect::End => false,
        };
        if misused {
            return Err(self.violation(block, Rule::Token));
        }
        let (bad, rule, after) = match effect {
            // `mentions` rejects a counted `ReadConsumed` before any region is checked.
            Effect::Read | Effect::ReadInPlace | Effect::ReadConsumed | Effect::Write => {
                (EMPTY | ENDED, Rule::Read, states)
            }
            // A construction built into a token consumes it as a move does.
            Effect::Consume | Effect::Reuse => (EMPTY | BORROWED | ENDED, Rule::Consume, EMPTY),
            Effect::Release => (EMPTY | BORROWED | ENDED, Rule::Consume, ENDED),
            // An empty slot holds the zero value where a `release?` can read it; only an owned
            // value is freed and left in the slot.
            Effect::ScopeRelease => (
                BORROWED | ENDED,
                Rule::Consume,
                states & EMPTY | if states & OWNED == 0 { 0 } else { ENDED },
            ),
            // A free has a scope release's transfer: a second one sees the token ended.
            Effect::Free => (
                BORROWED | ENDED,
                Rule::Token,
                states & EMPTY | if states & OWNED == 0 { 0 } else { ENDED },
            ),
            Effect::Assign => (OWNED, Rule::Assign, OWNED),
            Effect::AssignBorrowed => (OWNED, Rule::Assign, BORROWED),
            Effect::End => (OWNED, Rule::End, ENDED),
        };
        if states & bad != 0 {
            return Err(self.violation(block, rule));
        }
        if effect == Effect::Write && states & BORROWED != 0 {
            return Err(self.violation(block, Rule::WriteBorrowed));
        }
        Ok(after)
    }

    /// Whether the local is a borrowed parameter or a borrowed closure environment slot,
    /// whose borrow lasts the whole body.
    fn borrowed_param(&self) -> bool {
        self.function.borrowed.get(self.local.0) == Some(&true)
            || self
                .env_mask
                .is_some_and(|mask| mask.get(self.local.0) == Some(&true))
    }

    /// Rule 4, and a borrow that reaches a `return`.
    fn at_return(&self, block: usize, states: States) -> Result<(), Violation> {
        if states & OWNED != 0 {
            return Err(self.violation(block, Rule::Return));
        }
        if states & BORROWED != 0 && !self.borrowed_param() {
            return Err(self.violation(block, Rule::Unended));
        }
        Ok(())
    }

    /// A set that leaves the region from `block`.
    fn leave(&self, block: usize, states: States) -> Result<(), Violation> {
        if states & OWNED != 0 {
            return Err(self.violation(block, Rule::Escape));
        }
        if states & BORROWED != 0 {
            return Err(self.violation(block, Rule::Unended));
        }
        Ok(())
    }
}

/// The `[start, end)` range of `block`'s events in `events`, which are in block order.
fn by_block_range(events: &[Event], block: usize) -> (usize, usize) {
    count(1);
    let from = events.partition_point(|event| event.block < block);
    let to = from + events[from..].partition_point(|event| event.block <= block);
    (from, to)
}
