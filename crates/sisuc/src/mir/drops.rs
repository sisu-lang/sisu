//! Precise drop placement: inserts `Release` (or `Free` for reuse tokens) for copyable counted
//! locals and tokens at their exact last-use points and dead branch entries.
//!
//! Mentions come from `certify::statement` and `certify::terminator` to stay in sync with
//! `certify`. Liveness comes from `liveness::walk` in descending `LocalId` order.
//! Every edge list is therefore built in deterministic descending order without sorting.

use std::mem;
use std::ops::Range;

use rustc_hash::FxHashMap;

use self::entries::{Mention, RootTrans, Stamps};
use super::certify::{self, Effect};
use super::{Block, BlockId, Function, LocalId, Statement, Terminator, liveness};

const READ: u8 = 1;
const CONSUME: u8 = 2;
const OWNED_DEF: u8 = 4;
const BORROW_DEF: u8 = 8;

#[cfg(test)]
thread_local! {
    /// Steps taken by `drops::place` on this thread: mentions, stamps, edge checks, ownedness
    /// steps, and open-borrow steps.
    pub(super) static DROPS_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts one step of `drops::place`.
#[cfg_attr(
    not(test),
    expect(clippy::missing_const_for_fn, reason = "counts only in tests")
)]
fn step() {
    #[cfg(test)]
    DROPS_STEPS.set(DROPS_STEPS.get() + 1);
}

/// Counted entries for `drops::place`. Private fields force every read through `step()`.
mod entries {
    use super::{BlockId, step};

    #[derive(Clone, Copy)]
    pub(super) struct Mention {
        block: BlockId,
        at: usize,
        flags: u8,
    }

    impl Mention {
        pub(super) fn new(block: BlockId, at: usize, flags: u8) -> Self {
            Self { block, at, flags }
        }

        pub(super) fn block(self) -> BlockId {
            step();
            self.block
        }

        pub(super) fn at(self) -> usize {
            step();
            self.at
        }

        pub(super) fn flags(self) -> u8 {
            step();
            self.flags
        }

        pub(super) fn add_flag(&mut self, flag: u8) {
            step();
            self.flags |= flag;
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct RootTrans {
        block: BlockId,
        at: usize,
        child: super::LocalId,
        opens: bool,
    }

    impl RootTrans {
        pub(super) fn new(block: BlockId, at: usize, child: super::LocalId, opens: bool) -> Self {
            Self {
                block,
                at,
                child,
                opens,
            }
        }

        pub(super) fn block(self) -> BlockId {
            step();
            self.block
        }

        pub(super) fn at(self) -> usize {
            step();
            self.at
        }

        pub(super) fn child(self) -> super::LocalId {
            step();
            self.child
        }

        pub(super) fn opens(self) -> bool {
            step();
            self.opens
        }
    }

    /// Per-block generation stamp array; avoids clearing between locals.
    pub(super) struct Stamps(Vec<usize>);

    impl Stamps {
        pub(super) fn new(blocks: usize) -> Self {
            Self(vec![0; blocks])
        }

        pub(super) fn has(&self, block: BlockId, stamp: usize) -> bool {
            step();
            self.0[block.0] == stamp
        }

        pub(super) fn set(&mut self, block: BlockId, stamp: usize) {
            step();
            self.0[block.0] = stamp;
        }
    }
}

struct AbortInfo {
    always: Vec<bool>,
    single_entry: Vec<bool>,
}

/// Per-local data collected in one pass over `function` via `certify`.
struct Collected {
    precise: Vec<bool>,
    has_owned_def: Vec<bool>,
    has_borrow_def: Vec<bool>,
    mentions: Vec<Vec<Mention>>,
    term_reads: Vec<Vec<BlockId>>,
    borrow_trans: Vec<Vec<(BlockId, bool)>>,
    root_trans: Vec<Vec<RootTrans>>,
    borrow_children: Vec<Vec<LocalId>>,
    preds: Vec<Vec<BlockId>>,
    in_edges: Vec<usize>,
}

/// Places precise `Release` and `Free` statements for copyable counted locals and reuse tokens.
pub(super) fn place(function: &mut Function) {
    let data = collect(function);
    let aborts = compute_abort_info(function, &data.preds);
    let block_count = function.blocks.len();
    let local_count = function.locals.len();

    let mut owned_walk = OwnedWalk::new(block_count);
    let mut borrow_walk = BorrowWalk::new(block_count, local_count);
    let mut cand_stamp = Stamps::new(block_count);
    let mut candidates = Vec::new();

    let mut entry_drops = Vec::new();
    let mut after_drops: FxHashMap<(BlockId, usize), Vec<LocalId>> = FxHashMap::default();
    let mut edge_state = EdgeDrops::default();

    let is_owned_param =
        |local: LocalId| local.0 < function.params && function.borrowed.get(local.0) != Some(&true);
    let wanted = |local: LocalId| {
        data.precise[local.0] && (data.has_owned_def[local.0] || is_owned_param(local))
    };

    liveness::walk(function, wanted, true, |local, live, after_rev| {
        let idx = local.0;
        let stamp = idx + 1;
        let owned_param = is_owned_param(local);
        let mentions = &data.mentions[idx];
        let needs_owned = data.has_borrow_def[idx];
        let children = &data.borrow_children[idx];
        let has_borrows = !children.is_empty();

        // Rule 1: drop a dead owned parameter at the start of bb0.
        if owned_param && !live.live_in(BlockId(0)) {
            entry_drops.push(local);
        }

        if has_borrows {
            borrow_walk.compute(
                children,
                mentions,
                &data.borrow_trans,
                &data.root_trans[idx],
                function,
                stamp,
            );
        }
        if needs_owned {
            owned_walk.compute(
                local,
                owned_param,
                mentions,
                live.live_in_blocks,
                function,
                stamp,
            );
        }

        // Rules 2 and 3: post-def and last non-consuming post-read drops.
        debug_assert_eq!(
            mentions.len(),
            after_rev.len(),
            "liveness and certify should record the same statements for each precise-drop local"
        );
        for (mi, (m, &((lb, la), live_after))) in
            mentions.iter().zip(after_rev.iter().rev()).enumerate()
        {
            let block = m.block();
            let at = m.at();
            let flags = m.flags();
            debug_assert_eq!(
                (block, at),
                (lb, la),
                "liveness and certify mentions should stay in lockstep order"
            );
            if at >= function.blocks[block.0].stmts.len() {
                continue;
            }
            let borrow_open = has_borrows && borrow_walk.open_after(block, mi, stamp);
            if flags & OWNED_DEF != 0 {
                if !live_after && !borrow_open {
                    after_drops.entry((block, at)).or_default().push(local);
                }
            } else if flags & READ != 0 && flags & CONSUME == 0 {
                let is_owned = !needs_owned || owned_walk.read_owned(mi);
                if is_owned && !live_after && !borrow_open {
                    after_drops.entry((block, at)).or_default().push(local);
                }
            }
        }

        // Rule 4: branch-entry drops on dead outgoing edges.
        record_edge_drops(
            local,
            stamp,
            function,
            live,
            &data.term_reads[idx],
            &aborts,
            needs_owned.then_some(&owned_walk),
            has_borrows.then_some(&borrow_walk),
            &mut cand_stamp,
            &mut candidates,
            &mut edge_state,
        );
    });

    apply_drops(
        function,
        &data.in_edges,
        &entry_drops,
        &after_drops,
        edge_state.entries,
    );
}

#[derive(Default)]
struct EdgeDrops {
    index_map: FxHashMap<(BlockId, usize), usize>,
    entries: Vec<((BlockId, usize), Vec<LocalId>)>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "shares preallocated walk buffers across locals without extra wrapper structs"
)]
fn record_edge_drops(
    local: LocalId,
    stamp: usize,
    function: &Function,
    live: &liveness::LocalLive<'_>,
    term_reads: &[BlockId],
    aborts: &AbortInfo,
    owned_walk: Option<&OwnedWalk>,
    borrow_walk: Option<&BorrowWalk>,
    cand_stamp: &mut Stamps,
    candidates: &mut Vec<BlockId>,
    edge_state: &mut EdgeDrops,
) {
    candidates.clear();
    for &block in live.live_out_blocks.iter().chain(term_reads) {
        if !cand_stamp.has(block, stamp) {
            cand_stamp.set(block, stamp);
            candidates.push(block);
        }
    }
    let scope_is_entry = function.locals[local.0].scope == BlockId(0);
    for &block in candidates.iter() {
        if let Some(walk) = owned_walk
            && !walk.owned_at_term(block, stamp)
        {
            continue;
        }
        if let Some(walk) = borrow_walk
            && walk.open_at_term(block, stamp)
        {
            continue;
        }
        let term = &function.blocks[block.0].term;
        for (edge_index, succ) in term.successors().enumerate() {
            step();
            let abort_skips =
                (scope_is_entry && aborts.always[succ.0]) || aborts.single_entry[succ.0];
            if live.live_in(succ) || abort_skips {
                continue;
            }
            if matches!(
                term,
                Terminator::IfPresent { optional, .. } if *optional == local && edge_index == 1
            ) {
                continue;
            }
            let entry_idx = *edge_state
                .index_map
                .entry((block, edge_index))
                .or_insert_with(|| {
                    let next = edge_state.entries.len();
                    edge_state.entries.push(((block, edge_index), Vec::new()));
                    next
                });
            edge_state.entries[entry_idx].1.push(local);
        }
    }
}

fn collect_precise(function: &Function) -> Vec<bool> {
    let mut has_scope_release = vec![false; function.locals.len()];
    for block in &function.blocks {
        for stmt in &block.stmts {
            step();
            if let Statement::ScopeRelease(local) = stmt {
                has_scope_release[local.0] = true;
            }
        }
    }
    function
        .locals
        .iter()
        .enumerate()
        .map(|(i, local)| {
            step();
            local.counted
                && (local.token || !local.move_only)
                && function.borrowed.get(i) != Some(&true)
                && !has_scope_release[i]
        })
        .collect()
}

fn record_mention(
    mentions: &mut [Vec<Mention>],
    local: LocalId,
    block: BlockId,
    at: usize,
    flag: u8,
) {
    let list = &mut mentions[local.0];
    if let Some(last) = list.last_mut()
        && last.block() == block
        && last.at() == at
    {
        last.add_flag(flag);
    } else {
        list.push(Mention::new(block, at, flag));
    }
}

fn record_trans(
    child_trans: &mut [Vec<(BlockId, bool)>],
    root_trans: &mut [Vec<RootTrans>],
    child: LocalId,
    root: LocalId,
    block: BlockId,
    at: usize,
    opens: bool,
) {
    let list = &mut child_trans[child.0];
    if let Some((last_block, last_opens)) = list.last_mut()
        && *last_block == block
    {
        *last_opens = opens;
    } else {
        list.push((block, opens));
    }
    root_trans[root.0].push(RootTrans::new(block, at, child, opens));
}

fn collect(function: &Function) -> Collected {
    let local_count = function.locals.len();
    let block_count = function.blocks.len();
    let precise = collect_precise(function);
    let borrow_root: Vec<Option<LocalId>> = (0..local_count)
        .map(|i| {
            step();
            if function.locals[i].counted {
                certify::root(function, LocalId(i)).filter(|root| precise[root.0])
            } else {
                None
            }
        })
        .collect();

    let mut has_owned_def = vec![false; local_count];
    let mut has_borrow_def = vec![false; local_count];
    let mut mentions = vec![Vec::new(); local_count];
    let mut term_reads = vec![Vec::new(); local_count];
    let mut borrow_trans: Vec<Vec<(BlockId, bool)>> = vec![Vec::new(); local_count];
    let mut root_trans: Vec<Vec<RootTrans>> = vec![Vec::new(); local_count];
    let mut preds = vec![Vec::new(); block_count];
    let mut in_edges = vec![0usize; block_count];

    for (b, block) in function.blocks.iter().enumerate() {
        let block_id = BlockId(b);
        for (at, stmt) in block.stmts.iter().enumerate() {
            certify::statement(stmt, false, &mut |local, effect, _| {
                if let Some(flag) = effect_flag(effect)
                    && precise[local.0]
                {
                    if flag == OWNED_DEF {
                        has_owned_def[local.0] = true;
                    }
                    record_mention(&mut mentions, local, block_id, at, flag);
                }
                if effect == Effect::AssignBorrowed && function.locals[local.0].counted {
                    has_borrow_def[local.0] = true;
                }
                if let Some(root) = borrow_root[local.0]
                    && let Some(opens) = trans_opens(effect)
                {
                    record_trans(
                        &mut borrow_trans,
                        &mut root_trans,
                        local,
                        root,
                        block_id,
                        at,
                        opens,
                    );
                    if effect == Effect::End {
                        record_mention(&mut mentions, root, block_id, at, READ);
                    }
                }
            });
        }
        let term_at = block.stmts.len();
        certify::terminator(&block.term, false, &mut |local, effect, _| {
            if let Some(flag) = effect_flag(effect)
                && precise[local.0]
            {
                record_mention(&mut mentions, local, block_id, term_at, flag);
            }
        });
        for succ in block.term.successors() {
            step();
            preds[succ.0].push(block_id);
            in_edges[succ.0] += 1;
        }
    }

    for (i, list) in mentions.iter().enumerate() {
        if !precise[i] {
            continue;
        }
        for m in list {
            let block = m.block();
            if m.at() == function.blocks[block.0].stmts.len() {
                let flags = m.flags();
                if flags & READ != 0 && flags & CONSUME == 0 {
                    term_reads[i].push(block);
                }
            }
        }
    }

    let mut borrow_children = vec![Vec::new(); local_count];
    for (i, &is_borrow_def) in has_borrow_def.iter().enumerate() {
        if is_borrow_def && let Some(root) = borrow_root[i] {
            borrow_children[root.0].push(LocalId(i));
        }
    }

    Collected {
        precise,
        has_owned_def,
        has_borrow_def,
        mentions,
        term_reads,
        borrow_trans,
        root_trans,
        borrow_children,
        preds,
        in_edges,
    }
}

const fn trans_opens(effect: Effect) -> Option<bool> {
    match effect {
        Effect::AssignBorrowed => Some(true),
        Effect::Assign | Effect::End => Some(false),
        Effect::Read
        | Effect::ReadInPlace
        | Effect::ReadConsumed
        | Effect::Consume
        | Effect::Release
        | Effect::ScopeRelease
        | Effect::Write
        | Effect::Free
        | Effect::Reuse => None,
    }
}

const fn effect_flag(effect: Effect) -> Option<u8> {
    match effect {
        Effect::Assign => Some(OWNED_DEF),
        Effect::AssignBorrowed => Some(BORROW_DEF),
        Effect::Read | Effect::ReadInPlace | Effect::ReadConsumed | Effect::Write => Some(READ),
        Effect::Consume | Effect::Release | Effect::Free | Effect::Reuse => Some(CONSUME),
        Effect::ScopeRelease | Effect::End => None,
    }
}

fn has_at_most_one_pred(preds: &[BlockId]) -> bool {
    let Some((&first, rest)) = preds.split_first() else {
        return true;
    };
    rest.iter().all(|&pred| {
        step();
        pred == first
    })
}

/// Backward worklists marking blocks that always end in `Panic` or `Unreachable`,
/// and the subset whose aborting subgraph has at most one distinct predecessor per block.
/// Endless loops retain a non-aborting successor and are never marked.
fn compute_abort_info(function: &Function, preds: &[Vec<BlockId>]) -> AbortInfo {
    let one_pred: Vec<bool> = preds
        .iter()
        .map(|block_preds| {
            step();
            has_at_most_one_pred(block_preds)
        })
        .collect();
    let always = backward_abort_worklist(function, preds, None);
    let single_entry = backward_abort_worklist(function, preds, Some(&one_pred));
    AbortInfo {
        always,
        single_entry,
    }
}

fn backward_abort_worklist(
    function: &Function,
    preds: &[Vec<BlockId>],
    one_pred: Option<&[bool]>,
) -> Vec<bool> {
    let n = function.blocks.len();
    let mut aborts = vec![false; n];
    let mut remaining = vec![0usize; n];
    let mut work = Vec::new();
    for (b, block) in function.blocks.iter().enumerate() {
        step();
        match block.term {
            Terminator::Panic { .. } | Terminator::Unreachable => {
                if one_pred.is_none_or(|flags| flags[b]) {
                    aborts[b] = true;
                    work.push(BlockId(b));
                }
            }
            Terminator::Return(_) => {}
            Terminator::Goto(_)
            | Terminator::Branch { .. }
            | Terminator::IfPresent { .. }
            | Terminator::SwitchTag { .. }
            | Terminator::TestPresent { .. }
            | Terminator::TestPresentChain { .. }
            | Terminator::SwitchValue { .. } => {
                remaining[b] = block.term.successors().count();
            }
        }
    }
    while let Some(block) = work.pop() {
        for &pred in &preds[block.0] {
            step();
            if aborts[pred.0] || remaining[pred.0] == 0 {
                continue;
            }
            remaining[pred.0] -= 1;
            if remaining[pred.0] == 0 && one_pred.is_none_or(|flags| flags[pred.0]) {
                aborts[pred.0] = true;
                work.push(pred);
            }
        }
    }
    aborts
}

/// Sparse forward ownedness walk for a local that has any `BorrowDef`.
struct OwnedWalk {
    allowed: Stamps,
    owned_in: Stamps,
    owned_term: Stamps,
    kills_owned: Stamps,
    stack: Vec<BlockId>,
    read_owned: Vec<bool>,
}

impl OwnedWalk {
    fn new(block_count: usize) -> Self {
        Self {
            allowed: Stamps::new(block_count),
            owned_in: Stamps::new(block_count),
            owned_term: Stamps::new(block_count),
            kills_owned: Stamps::new(block_count),
            stack: Vec::new(),
            read_owned: Vec::new(),
        }
    }

    fn compute(
        &mut self,
        local: LocalId,
        owned_param: bool,
        mentions: &[Mention],
        live_in_blocks: &[BlockId],
        function: &Function,
        stamp: usize,
    ) {
        self.stack.clear();
        self.read_owned.clear();
        self.read_owned.resize(mentions.len(), false);

        for &block in live_in_blocks {
            self.allowed.set(block, stamp);
        }
        if owned_param {
            self.allowed.set(BlockId(0), stamp);
        }

        // Seed blocks whose exit is owned without needing owned_in.
        let mut bb0_mentioned = false;
        let mut offset = 0usize;
        for chunk in mentions.chunk_by(|a, b| a.block() == b.block()) {
            let block = chunk[0].block();
            if block == BlockId(0) {
                bb0_mentioned = true;
            }
            let mut owned = block == BlockId(0) && owned_param;
            let mut has_def = false;
            let mut has_kill = false;
            for m in chunk {
                let flags = m.flags();
                if flags & (CONSUME | OWNED_DEF | BORROW_DEF) != 0 {
                    has_kill = true;
                }
                if flags & CONSUME != 0 {
                    owned = false;
                }
                if flags & OWNED_DEF != 0 {
                    owned = true;
                    has_def = true;
                }
                if flags & BORROW_DEF != 0 {
                    owned = false;
                }
            }
            if has_kill {
                self.kills_owned.set(block, stamp);
            }
            if has_def {
                self.allowed.set(block, stamp);
            }
            if owned && !self.owned_term.has(block, stamp) {
                self.owned_term.set(block, stamp);
                self.propagate_from(block, local, function, stamp);
            }
            offset += chunk.len();
        }
        debug_assert_eq!(
            offset,
            mentions.len(),
            "ownedness chunk walk should visit every mention"
        );

        if owned_param && !bb0_mentioned && !self.owned_term.has(BlockId(0), stamp) {
            self.owned_term.set(BlockId(0), stamp);
            self.propagate_from(BlockId(0), local, function, stamp);
        }

        while let Some(block) = self.stack.pop() {
            step();
            if self.kills_owned.has(block, stamp) {
                continue;
            }
            if !self.owned_term.has(block, stamp) {
                self.owned_term.set(block, stamp);
                self.propagate_from(block, local, function, stamp);
            }
        }

        // Record ownedness before each read in every block that mentions `local`.
        let mut mi = 0usize;
        for chunk in mentions.chunk_by(|a, b| a.block() == b.block()) {
            let block = chunk[0].block();
            let mut owned = self.owned_in.has(block, stamp) || (block == BlockId(0) && owned_param);
            for m in chunk {
                let flags = m.flags();
                if flags & READ != 0 {
                    self.read_owned[mi] = owned;
                }
                if flags & CONSUME != 0 {
                    owned = false;
                }
                if flags & OWNED_DEF != 0 {
                    owned = true;
                }
                if flags & BORROW_DEF != 0 {
                    owned = false;
                }
                mi += 1;
            }
        }
    }

    fn propagate_from(
        &mut self,
        block: BlockId,
        local: LocalId,
        function: &Function,
        stamp: usize,
    ) {
        let term = &function.blocks[block.0].term;
        for (edge_index, succ) in term.successors().enumerate() {
            step();
            if matches!(
                term,
                Terminator::IfPresent { optional, .. } if *optional == local && edge_index == 1
            ) {
                continue;
            }
            if self.allowed.has(succ, stamp) && !self.owned_in.has(succ, stamp) {
                self.owned_in.set(succ, stamp);
                self.stack.push(succ);
            }
        }
    }

    fn read_owned(&self, mention_index: usize) -> bool {
        step();
        self.read_owned[mention_index]
    }

    fn owned_at_term(&self, block: BlockId, stamp: usize) -> bool {
        self.owned_term.has(block, stamp)
    }
}

/// Sparse forward open-borrow walk across all borrow children of a root local.
struct BorrowWalk {
    open_in: Stamps,
    has_trans: Stamps,
    open_whole: Stamps,
    open_term: Stamps,
    next_stamp: usize,
    stack: Vec<BlockId>,
    blocked: Vec<bool>,
    mention_ranges: FxHashMap<BlockId, Range<usize>>,
    open_at_entry: FxHashMap<BlockId, Vec<LocalId>>,
    child_open_stamp: Vec<usize>,
}

impl BorrowWalk {
    fn new(block_count: usize, local_count: usize) -> Self {
        Self {
            open_in: Stamps::new(block_count),
            has_trans: Stamps::new(block_count),
            open_whole: Stamps::new(block_count),
            open_term: Stamps::new(block_count),
            next_stamp: 1,
            stack: Vec::new(),
            blocked: Vec::new(),
            mention_ranges: FxHashMap::default(),
            open_at_entry: FxHashMap::default(),
            child_open_stamp: vec![0; local_count],
        }
    }

    fn compute(
        &mut self,
        children: &[LocalId],
        root_mentions: &[Mention],
        all_child_trans: &[Vec<(BlockId, bool)>],
        root_trans: &[RootTrans],
        function: &Function,
        root_stamp: usize,
    ) {
        self.blocked.clear();
        self.blocked.resize(root_mentions.len(), false);
        self.mention_ranges.clear();
        self.open_at_entry.clear();
        let mut start = 0usize;
        for chunk in root_mentions.chunk_by(|a, b| a.block() == b.block()) {
            let block = chunk[0].block();
            self.mention_ranges
                .insert(block, start..start + chunk.len());
            start += chunk.len();
        }

        for &child in children {
            let trans_blocks = &all_child_trans[child.0];
            if trans_blocks.is_empty() {
                continue;
            }
            // Monotonic stamp per (root, child) walk avoids clearing `open_in` and `has_trans`.
            let b_stamp = self.next_stamp;
            self.next_stamp += 1;
            self.stack.clear();

            for &(block, last_opens) in trans_blocks {
                step();
                self.has_trans.set(block, b_stamp);
                if last_opens {
                    self.open_term.set(block, root_stamp);
                    self.stack.push(block);
                }
            }

            while let Some(block) = self.stack.pop() {
                step();
                for succ in function.blocks[block.0].term.successors() {
                    step();
                    if !self.open_in.has(succ, b_stamp) {
                        self.open_in.set(succ, b_stamp);
                        if !self.has_trans.has(succ, b_stamp) {
                            self.open_whole.set(succ, root_stamp);
                            self.open_term.set(succ, root_stamp);
                            self.stack.push(succ);
                        }
                    }
                }
            }

            for &(block, _) in trans_blocks {
                if self.mention_ranges.contains_key(&block) && self.open_in.has(block, b_stamp) {
                    self.open_at_entry.entry(block).or_default().push(child);
                }
            }
        }

        // Single linear merge per block over root mentions and all child transitions.
        for block_trans in root_trans.chunk_by(|a, b| a.block() == b.block()) {
            let block = block_trans[0].block();
            let Some(range) = self.mention_ranges.get(&block) else {
                continue;
            };
            let entry_stamp = self.next_stamp;
            self.next_stamp += 1;
            let mut open_count = 0usize;
            if let Some(entered) = self.open_at_entry.get(&block) {
                for &child in entered {
                    step();
                    if self.child_open_stamp[child.0] != entry_stamp {
                        self.child_open_stamp[child.0] = entry_stamp;
                        open_count += 1;
                    }
                }
            }
            let mut ti = 0usize;
            for mi in range.clone() {
                let at = root_mentions[mi].at();
                while ti < block_trans.len() && block_trans[ti].at() <= at {
                    let trans = block_trans[ti];
                    let child = trans.child();
                    let opens = trans.opens();
                    let was_open = self.child_open_stamp[child.0] == entry_stamp;
                    if opens && !was_open {
                        self.child_open_stamp[child.0] = entry_stamp;
                        open_count += 1;
                    } else if !opens && was_open {
                        self.child_open_stamp[child.0] = 0;
                        open_count -= 1;
                    }
                    ti += 1;
                }
                if open_count > 0 {
                    self.blocked[mi] = true;
                }
            }
        }
    }

    fn open_after(&self, block: BlockId, mention_index: usize, root_stamp: usize) -> bool {
        step();
        self.open_whole.has(block, root_stamp) || self.blocked[mention_index]
    }

    fn open_at_term(&self, block: BlockId, root_stamp: usize) -> bool {
        self.open_term.has(block, root_stamp)
    }
}

fn apply_drops(
    function: &mut Function,
    in_edges: &[usize],
    entry_drops: &[LocalId],
    after_drops: &FxHashMap<(BlockId, usize), Vec<LocalId>>,
    edge_drops: Vec<((BlockId, usize), Vec<LocalId>)>,
) {
    let mut prepended: FxHashMap<BlockId, Vec<LocalId>> = FxHashMap::default();
    let mut splits: Vec<((BlockId, usize), BlockId, Vec<LocalId>)> = Vec::new();

    for ((from, edge_index), locals) in edge_drops {
        step();
        let target = *edge_target_mut(&mut function.blocks[from.0].term, edge_index);
        if target != BlockId(0) && in_edges[target.0] == 1 {
            prepended.entry(target).or_default().extend(locals);
        } else {
            splits.push(((from, edge_index), target, locals));
        }
    }

    for (b, block) in function.blocks.iter_mut().enumerate() {
        let block_id = BlockId(b);
        let has_entry = block_id == BlockId(0) && !entry_drops.is_empty();
        let pre = prepended.get(&block_id);
        let has_after = (0..block.stmts.len()).any(|at| after_drops.contains_key(&(block_id, at)));
        if !has_entry && pre.is_none() && !has_after {
            continue;
        }
        let old = mem::take(&mut block.stmts);
        let extra = if has_entry { entry_drops.len() } else { 0 } + pre.map_or(0, Vec::len);
        let mut out = Vec::with_capacity(old.len() + extra);
        if has_entry {
            for &local in entry_drops {
                step();
                out.push(drop_stmt(&function.locals, local));
            }
        }
        if let Some(locals) = pre {
            for &local in locals {
                step();
                out.push(drop_stmt(&function.locals, local));
            }
        }
        for (at, stmt) in old.into_iter().enumerate() {
            out.push(stmt);
            if let Some(locals) = after_drops.get(&(block_id, at)) {
                for &local in locals {
                    step();
                    out.push(drop_stmt(&function.locals, local));
                }
            }
        }
        block.stmts = out;
    }

    for ((from, edge_index), target, locals) in splits {
        let stmts = locals
            .into_iter()
            .map(|local| {
                step();
                drop_stmt(&function.locals, local)
            })
            .collect();
        let split_id = BlockId(function.blocks.len());
        function.blocks.push(Block {
            stmts,
            term: Terminator::Goto(target),
        });
        *edge_target_mut(&mut function.blocks[from.0].term, edge_index) = split_id;
    }
}

fn drop_stmt(locals: &[super::Local], local: LocalId) -> Statement {
    if locals[local.0].token {
        Statement::Free(local)
    } else {
        Statement::Release(local)
    }
}

fn edge_target_mut(term: &mut Terminator, edge_index: usize) -> &mut BlockId {
    match term {
        Terminator::Goto(to) => {
            debug_assert_eq!(edge_index, 0, "goto should have one outgoing edge");
            to
        }
        Terminator::Branch { then, else_, .. } => match edge_index {
            0 => then,
            1 => else_,
            _ => unreachable!("branch should have two outgoing edges"),
        },
        Terminator::IfPresent { some, none, .. }
        | Terminator::TestPresent { some, none, .. }
        | Terminator::TestPresentChain { some, none, .. } => match edge_index {
            0 => some,
            1 => none,
            _ => unreachable!("presence test should have two outgoing edges"),
        },
        Terminator::SwitchTag {
            arms, otherwise, ..
        } => {
            if let Some((_, target)) = arms.get_mut(edge_index) {
                target
            } else {
                otherwise
                    .as_mut()
                    .expect("switch tag edge index should match an arm or otherwise")
            }
        }
        Terminator::SwitchValue {
            arms, otherwise, ..
        } => {
            if let Some((_, target)) = arms.get_mut(edge_index) {
                target
            } else {
                otherwise
                    .as_mut()
                    .expect("switch value edge index should match an arm or otherwise")
            }
        }
        Terminator::Return(_) | Terminator::Panic { .. } | Terminator::Unreachable => {
            unreachable!("exit terminator should have no outgoing edge")
        }
    }
}
