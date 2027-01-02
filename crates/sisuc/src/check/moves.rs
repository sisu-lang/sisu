//! Linear move checker for `NoCopy` types and `move` expressions.
//!
//! Runs once per function on TIR (before `mono`), reading only callee signatures.
//! Uses a node-pool trie with an undo trail for `O(changes)` joins and target-head-relative
//! jump deltas. A bottom-up `(must_fill, may_empty)` loop pre-pass buffers outer jumps. A
//! per-root `held_count` trie runs `O(depth)` overlap checks.

use rustc_hash::{FxHashMap, FxHashSet};

use super::Checker;
use crate::ast::{self, ParamMode};
use crate::conformance::ensure_stack;
use crate::diagnostic::{
    CannotMoveCause, DiagnosticKind, EmptyReason, ForMoveHelp, MoveOriginKind, OverlapEarlier,
};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{
    self, Block, Expr, ExprKind, FuncId, IfSomeOrigin, LetElseTest, LocalId, Place, Stmt, Type,
    TypeKind,
};

#[cfg(test)]
thread_local! {
    /// Step counter for S70 linear-scaling tests.
    pub(crate) static MOVE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn tick() {
    #[cfg(test)]
    MOVE_STEPS.with(|c| c.set(c.get() + 1));
}

fn to_u32(v: usize) -> u32 {
    u32::try_from(v).expect("move-checker index should fit in u32")
}

const NO_NODE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MoveOrigin {
    span: Span,
    kind: MoveOriginKind,
    moved_node: u32,
}

impl MoveOrigin {
    fn as_branch(self) -> Self {
        Self {
            kind: if self.kind == MoveOriginKind::Loop {
                MoveOriginKind::Loop
            } else {
                MoveOriginKind::Branch
            },
            ..self
        }
    }

    fn as_loop(self) -> Self {
        Self {
            kind: MoveOriginKind::Loop,
            ..self
        }
    }
}

struct TrieNode {
    parent: u32,
    field: u32,
    empty: Option<MoveOrigin>,
    /// Number of nodes in this subtree (including self) with `empty.is_some()`.
    empty_count: u32,
    children: FxHashMap<u32, u32>,
    /// Active children (`empty_count > 0`) for `O(active)` subtree walks.
    active_children: Vec<u32>,
    /// Index in `parent.active_children`, or `NO_NODE` when inactive.
    active_pos: u32,
}

struct UndoEntry {
    node: u32,
    old: Option<MoveOrigin>,
}

/// Compact node-pool trie of empty field paths with an undo trail and append-only dirty history.
struct EmptyState {
    nodes: Vec<TrieNode>,
    roots: Vec<u32>,
    trail: Vec<UndoEntry>,
    /// Append-only log of every node whose `empty` changed (including rollbacks).
    history: Vec<u32>,
    /// True for locals that are `mut` parameters or `mut self`.
    mut_param_mask: Vec<bool>,
    /// `mut` parameter / `mut self` roots that currently have `empty_count > 0`.
    active_empty_mut_roots: Vec<LocalId>,
    /// Index in `active_empty_mut_roots`, or `NO_NODE` when inactive.
    mut_root_active_pos: Vec<u32>,
}

impl EmptyState {
    fn new(num_locals: usize, mut_param_mask: Vec<bool>) -> Self {
        Self {
            nodes: Vec::new(),
            roots: vec![NO_NODE; num_locals],
            trail: Vec::new(),
            history: Vec::new(),
            mut_param_mask,
            active_empty_mut_roots: Vec::new(),
            mut_root_active_pos: vec![NO_NODE; num_locals],
        }
    }

    fn root_node(&mut self, local: LocalId) -> u32 {
        let idx = local.0;
        let existing = self.roots[idx];
        if existing != NO_NODE {
            return existing;
        }
        let id = to_u32(self.nodes.len());
        self.nodes.push(TrieNode {
            parent: NO_NODE,
            field: to_u32(idx),
            empty: None,
            empty_count: 0,
            children: FxHashMap::default(),
            active_children: Vec::new(),
            active_pos: NO_NODE,
        });
        self.roots[idx] = id;
        id
    }

    fn get_root(&self, local: LocalId) -> u32 {
        self.roots.get(local.0).copied().unwrap_or(NO_NODE)
    }

    fn intern(&mut self, root: LocalId, fields: &[u32]) -> u32 {
        let mut cur = self.root_node(root);
        for &field in fields {
            tick();
            if let Some(&child) = self.nodes[cur as usize].children.get(&field) {
                cur = child;
            } else {
                let id = to_u32(self.nodes.len());
                self.nodes.push(TrieNode {
                    parent: cur,
                    field,
                    empty: None,
                    empty_count: 0,
                    children: FxHashMap::default(),
                    active_children: Vec::new(),
                    active_pos: NO_NODE,
                });
                self.nodes[cur as usize].children.insert(field, id);
                cur = id;
            }
        }
        cur
    }

    fn lookup(&self, root: LocalId, fields: &[u32]) -> u32 {
        let mut cur = self.get_root(root);
        for &field in fields {
            if cur == NO_NODE {
                return NO_NODE;
            }
            cur = self.nodes[cur as usize]
                .children
                .get(&field)
                .copied()
                .unwrap_or(NO_NODE);
        }
        cur
    }

    fn adjust_counts(&mut self, mut node: u32, inc: bool) {
        while node != NO_NODE {
            let old = self.nodes[node as usize].empty_count;
            let new = if inc { old + 1 } else { old - 1 };
            self.nodes[node as usize].empty_count = new;
            let parent = self.nodes[node as usize].parent;
            if old == 0 {
                if parent == NO_NODE {
                    let local_idx = self.nodes[node as usize].field as usize;
                    if self.mut_param_mask[local_idx] {
                        let pos = to_u32(self.active_empty_mut_roots.len());
                        self.active_empty_mut_roots.push(LocalId(local_idx));
                        self.mut_root_active_pos[local_idx] = pos;
                    }
                } else {
                    let pos = to_u32(self.nodes[parent as usize].active_children.len());
                    self.nodes[parent as usize].active_children.push(node);
                    self.nodes[node as usize].active_pos = pos;
                }
            } else if new == 0 {
                if parent == NO_NODE {
                    let local_idx = self.nodes[node as usize].field as usize;
                    if self.mut_param_mask[local_idx] {
                        let pos = self.mut_root_active_pos[local_idx];
                        let last = self
                            .active_empty_mut_roots
                            .pop()
                            .expect("active mut root list should hold root when count drops");
                        if last.0 != local_idx {
                            self.active_empty_mut_roots[pos as usize] = last;
                            self.mut_root_active_pos[last.0] = pos;
                        }
                        self.mut_root_active_pos[local_idx] = NO_NODE;
                    }
                } else {
                    let pos = self.nodes[node as usize].active_pos;
                    let last = self.nodes[parent as usize]
                        .active_children
                        .pop()
                        .expect("active child list should hold node when count drops to zero");
                    if last != node {
                        self.nodes[parent as usize].active_children[pos as usize] = last;
                        self.nodes[last as usize].active_pos = pos;
                    }
                    self.nodes[node as usize].active_pos = NO_NODE;
                }
            }
            node = parent;
        }
    }

    fn set_empty_raw(&mut self, node: u32, origin: Option<MoveOrigin>) {
        let old = self.nodes[node as usize].empty;
        if old == origin {
            return;
        }
        tick();
        let was_some = old.is_some();
        let now_some = origin.is_some();
        self.nodes[node as usize].empty = origin;
        if was_some && !now_some {
            self.adjust_counts(node, false);
        } else if !was_some {
            self.adjust_counts(node, true);
        }
        self.trail.push(UndoEntry { node, old });
        self.history.push(node);
    }

    fn mark_empty(
        &mut self,
        root: LocalId,
        fields: &[u32],
        span: Span,
        kind: MoveOriginKind,
    ) -> u32 {
        let node = self.intern(root, fields);
        let origin = MoveOrigin {
            span,
            kind,
            moved_node: node,
        };
        self.set_empty_raw(node, Some(origin));
        node
    }

    fn mark_empty_node(&mut self, node: u32, origin: MoveOrigin) {
        self.set_empty_raw(node, Some(origin));
    }

    fn clear_subtree(&mut self, node: u32) {
        if node == NO_NODE || self.nodes[node as usize].empty_count == 0 {
            return;
        }
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            tick();
            if self.nodes[cur as usize].empty_count == 0 {
                continue;
            }
            if self.nodes[cur as usize].empty.is_some() {
                self.set_empty_raw(cur, None);
            }
            if let Some(&child) = self.nodes[cur as usize].active_children.last() {
                stack.push(cur);
                stack.push(child);
            }
        }
    }

    fn rollback(&mut self, mark: usize) {
        while self.trail.len() > mark {
            let entry = self
                .trail
                .pop()
                .expect("trail length should exceed mark inside loop");
            let cur = self.nodes[entry.node as usize].empty;
            debug_assert_ne!(cur, entry.old, "trail entries should only record changes");
            tick();
            let was_some = cur.is_some();
            let now_some = entry.old.is_some();
            self.nodes[entry.node as usize].empty = entry.old;
            if was_some && !now_some {
                self.adjust_counts(entry.node, false);
            } else if !was_some {
                self.adjust_counts(entry.node, true);
            }
            self.history.push(entry.node);
        }
    }

    /// Checks whether `root.fields` is empty, has an empty prefix, or has an empty descendant.
    fn check_empty(&self, root: LocalId, fields: &[u32]) -> Option<(MoveOrigin, EmptyReason)> {
        let mut cur = self.get_root(root);
        if cur == NO_NODE {
            return None;
        }
        for (i, &field) in fields.iter().enumerate() {
            tick();
            if let Some(origin) = self.nodes[cur as usize].empty {
                return Some((origin, EmptyReason::PrefixEmpty));
            }
            let child = *self.nodes[cur as usize].children.get(&field)?;
            cur = child;
            if i + 1 == fields.len() {
                break;
            }
        }
        if let Some(origin) = self.nodes[cur as usize].empty {
            return Some((origin, EmptyReason::Use));
        }
        if self.nodes[cur as usize].empty_count > 0 {
            let origin = self.find_empty_descendant(cur)?;
            return Some((origin, EmptyReason::PartEmpty));
        }
        None
    }

    /// Checks whether `root.fields` itself or any ancestor is empty (ignoring empty siblings/parts
    /// only when assigning a field? Spec says assigning `c.f` checks prefix `c`, not `c.g`).
    fn check_prefix_empty(&self, root: LocalId, fields: &[u32]) -> Option<MoveOrigin> {
        let mut cur = self.get_root(root);
        if cur == NO_NODE {
            return None;
        }
        for &field in fields {
            tick();
            if let Some(origin) = self.nodes[cur as usize].empty {
                return Some(origin);
            }
            let child = *self.nodes[cur as usize].children.get(&field)?;
            cur = child;
        }
        None
    }

    fn find_empty_descendant(&self, start: u32) -> Option<MoveOrigin> {
        let mut cur = start;
        loop {
            tick();
            if let Some(origin) = self.nodes[cur as usize].empty {
                return Some(origin);
            }
            cur = *self.nodes[cur as usize].active_children.first()?;
        }
    }

    fn root_and_fields(&self, mut node: u32) -> (LocalId, Vec<u32>) {
        let mut fields = Vec::new();
        while self.nodes[node as usize].parent != NO_NODE {
            fields.push(self.nodes[node as usize].field);
            node = self.nodes[node as usize].parent;
        }
        fields.reverse();
        (LocalId(self.nodes[node as usize].field as usize), fields)
    }

    /// Collects the final state of all nodes touched in `trail[mark..]` (deduplicated).
    fn snapshot_changes(&self, mark: usize) -> Vec<(u32, Option<MoveOrigin>)> {
        let mut seen = FxHashSet::default();
        let mut out = Vec::new();
        for entry in self.trail[mark..].iter().rev() {
            if seen.insert(entry.node) {
                tick();
                out.push((entry.node, self.nodes[entry.node as usize].empty));
            }
        }
        out
    }

    /// Applies `changes` directly (used when only one branch survives a join).
    fn apply_changes(&mut self, changes: &[(u32, Option<MoveOrigin>)]) {
        for &(node, state) in changes {
            self.set_empty_raw(node, state);
        }
    }

    /// Joins two branch change lists (relative to the current rolled-back base state) in
    /// `O(|a| + |b|)` time.
    fn join_branches(&mut self, a: &[(u32, Option<MoveOrigin>)], b: &[(u32, Option<MoveOrigin>)]) {
        let mut a_filled: FxHashSet<u32> = FxHashSet::default();
        let mut b_filled: FxHashSet<u32> = FxHashSet::default();
        for &(node, state) in a {
            tick();
            match state {
                Some(origin) => {
                    if self.nodes[node as usize].empty.is_none() {
                        self.set_empty_raw(node, Some(origin.as_branch()));
                    }
                }
                None => {
                    a_filled.insert(node);
                }
            }
        }
        for &(node, state) in b {
            tick();
            match state {
                Some(origin) => {
                    if self.nodes[node as usize].empty.is_none() {
                        self.set_empty_raw(node, Some(origin.as_branch()));
                    }
                }
                None => {
                    b_filled.insert(node);
                }
            }
        }
        for node in a_filled {
            if b_filled.contains(&node) {
                self.set_empty_raw(node, None);
            }
        }
    }
}

/// Accumulates jump states into a loop `break` exit using append-only `history` deltas.
struct JumpTarget {
    has_jump: bool,
    cursor: usize,
    filled_on_all: FxHashSet<u32>,
    emptied: FxHashMap<u32, MoveOrigin>,
}

impl JumpTarget {
    fn new(history_len: usize) -> Self {
        Self {
            has_jump: false,
            cursor: history_len,
            filled_on_all: FxHashSet::default(),
            emptied: FxHashMap::default(),
        }
    }

    fn record_jump(&mut self, state: &EmptyState) {
        let start = self.cursor;
        let end = state.history.len();
        self.cursor = end;
        if self.has_jump {
            let mut seen = FxHashSet::default();
            for &node in &state.history[start..end] {
                tick();
                if !seen.insert(node) {
                    continue;
                }
                if let Some(origin) = state.nodes[node as usize].empty {
                    self.filled_on_all.remove(&node);
                    self.emptied.entry(node).or_insert(origin);
                }
            }
        } else {
            self.has_jump = true;
            let mut seen = FxHashSet::default();
            for &node in &state.history[start..end] {
                tick();
                if !seen.insert(node) {
                    continue;
                }
                match state.nodes[node as usize].empty {
                    Some(origin) => {
                        self.emptied.entry(node).or_insert(origin);
                    }
                    None => {
                        self.filled_on_all.insert(node);
                    }
                }
            }
        }
    }

    fn apply_to(&self, state: &mut EmptyState) {
        for &node in &self.filled_on_all {
            state.set_empty_raw(node, None);
        }
        for (&node, &origin) in &self.emptied {
            if state.nodes[node as usize].empty.is_none() {
                let kind = if self.filled_on_all.is_empty() {
                    origin.as_branch()
                } else {
                    origin
                };
                state.set_empty_raw(node, Some(kind));
            }
        }
    }
}

/// A path of a root local and struct field indices (no array index, no `?.`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FieldPath {
    root: LocalId,
    fields: Vec<u32>,
}

/// A held read or read binding entry in `HeldTrie`.
#[derive(Clone)]
struct HeldEntry {
    span: Span,
    kind: OverlapEarlier,
    /// Path steps (truncated at first index for read bindings; full field steps otherwise).
    id: u32,
}

struct HeldNode {
    parent: u32,
    field: u32,
    held_count: u32,
    entries: Vec<HeldEntry>,
    children: FxHashMap<u32, u32>,
    active_children: Vec<u32>,
    active_pos: u32,
}

/// Per-root held-path trie with subtree `held_count` for `O(depth)` ancestor and descendant
/// overlap checks.
struct HeldTrie {
    nodes: Vec<HeldNode>,
    roots: Vec<u32>,
    next_id: u32,
}

impl HeldTrie {
    fn new(num_locals: usize) -> Self {
        Self {
            nodes: Vec::new(),
            roots: vec![NO_NODE; num_locals],
            next_id: 1,
        }
    }

    fn root_node(&mut self, local: LocalId) -> u32 {
        let idx = local.0;
        let existing = self.roots[idx];
        if existing != NO_NODE {
            return existing;
        }
        let id = to_u32(self.nodes.len());
        self.nodes.push(HeldNode {
            parent: NO_NODE,
            field: to_u32(idx),
            held_count: 0,
            entries: Vec::new(),
            children: FxHashMap::default(),
            active_children: Vec::new(),
            active_pos: NO_NODE,
        });
        self.roots[idx] = id;
        id
    }

    fn adjust_counts(&mut self, mut node: u32, inc: bool) {
        while node != NO_NODE {
            tick();
            let parent = self.nodes[node as usize].parent;
            let old_held = self.nodes[node as usize].held_count;
            let new_held = if inc { old_held + 1 } else { old_held - 1 };
            self.nodes[node as usize].held_count = new_held;
            if parent != NO_NODE {
                if old_held == 0 {
                    let pos = to_u32(self.nodes[parent as usize].active_children.len());
                    self.nodes[parent as usize].active_children.push(node);
                    self.nodes[node as usize].active_pos = pos;
                } else if new_held == 0 {
                    let pos = self.nodes[node as usize].active_pos;
                    let last = self.nodes[parent as usize]
                        .active_children
                        .pop()
                        .expect("active held child list should hold node when count drops");
                    debug_assert_eq!(last, node, "held entries should pop in LIFO order");
                    let _ = pos;
                    self.nodes[node as usize].active_pos = NO_NODE;
                }
            }
            node = parent;
        }
    }

    fn push(
        &mut self,
        root: LocalId,
        fields: &[u32],
        span: Span,
        kind: OverlapEarlier,
    ) -> (u32, u32) {
        let mut cur = self.root_node(root);
        for &field in fields {
            tick();
            if let Some(&child) = self.nodes[cur as usize].children.get(&field) {
                cur = child;
            } else {
                let id = to_u32(self.nodes.len());
                self.nodes.push(HeldNode {
                    parent: cur,
                    field,
                    held_count: 0,
                    entries: Vec::new(),
                    children: FxHashMap::default(),
                    active_children: Vec::new(),
                    active_pos: NO_NODE,
                });
                self.nodes[cur as usize].children.insert(field, id);
                cur = id;
            }
        }
        let entry_id = self.next_id;
        self.next_id += 1;
        self.nodes[cur as usize].entries.push(HeldEntry {
            span,
            kind,
            id: entry_id,
        });
        self.adjust_counts(cur, true);
        (cur, entry_id)
    }

    fn pop(&mut self, node: u32, entry_id: u32) {
        debug_assert_ne!(node, NO_NODE, "pushed held node should be valid");
        let pos = self.nodes[node as usize]
            .entries
            .iter()
            .rposition(|e| {
                tick();
                e.id == entry_id
            })
            .expect("popped held entry should exist on its node");
        self.nodes[node as usize].entries.swap_remove(pos);
        self.adjust_counts(node, false);
    }

    /// Finds an overlapping held entry against `(root, fields)`.
    fn find_overlap(&self, root: LocalId, fields: &[u32]) -> Option<(u32, &HeldEntry)> {
        let mut cur = self.roots[root.0];
        if cur == NO_NODE || self.nodes[cur as usize].held_count == 0 {
            return None;
        }
        for &field in fields {
            tick();
            if let Some(entry) = self.nodes[cur as usize].entries.first() {
                return Some((cur, entry));
            }
            let child = *self.nodes[cur as usize].children.get(&field)?;
            cur = child;
            if self.nodes[cur as usize].held_count == 0 {
                return None;
            }
        }
        self.find_in_subtree(cur)
    }

    fn find_in_subtree(&self, start: u32) -> Option<(u32, &HeldEntry)> {
        let mut cur = start;
        loop {
            tick();
            if let Some(entry) = self.nodes[cur as usize].entries.first() {
                return Some((cur, entry));
            }
            cur = *self.nodes[cur as usize].active_children.first()?;
        }
    }

    fn field_path(&self, mut node: u32) -> (LocalId, Vec<u32>) {
        let mut fields = Vec::new();
        while self.nodes[node as usize].parent != NO_NODE {
            fields.push(self.nodes[node as usize].field);
            node = self.nodes[node as usize].parent;
        }
        fields.reverse();
        (LocalId(self.nodes[node as usize].field as usize), fields)
    }
}

/// A step in an access path used for call-slot overlap grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SlotStep {
    Field(u32),
    LitIndex(i64),
    LocalIndex(u32),
    AnyIndex,
}

impl SlotStep {
    fn is_index(self) -> bool {
        !matches!(self, SlotStep::Field(_))
    }

    fn is_exact_e0171_match(self, other: Self) -> bool {
        self != SlotStep::AnyIndex && self == other
    }
}

#[derive(Clone)]
struct CallSlot {
    root: LocalId,
    steps: Vec<SlotStep>,
    span: Span,
    move_only: bool,
    is_move_recv: bool,
    /// True when the value is counted or a type parameter (so rule 2 applies to moves).
    may_be_counted: bool,
}

/// Per-root trie node grouping call slots and open-call held reads by path step.
#[derive(Default)]
struct SlotNode {
    /// Slots ending directly at this node.
    entries: Vec<CallSlot>,
    /// Field children (keyed by field index).
    fields: FxHashMap<u32, SlotNode>,
    /// Literal integer index children (keyed by literal value).
    lit_indexes: FxHashMap<i64, SlotNode>,
    /// Dynamic index children (non-literal `LocalIndex` / `AnyIndex`).
    dynamics: Vec<(SlotStep, SlotNode)>,
    /// Summary flags and counts for subtree pruning and `pop_held` cleanup.
    has_any: bool,
    has_move_only: bool,
    entry_count: u32,
    move_only_count: u32,
    counted_count: u32,
}

impl SlotNode {
    fn note(&mut self, slot: &CallSlot) {
        self.has_any = true;
        self.entry_count += 1;
        if slot.move_only {
            self.has_move_only = true;
            self.move_only_count += 1;
        }
        if slot.may_be_counted {
            self.counted_count += 1;
        }
    }

    fn unnote(&mut self, slot: &CallSlot) {
        self.entry_count = self.entry_count.saturating_sub(1);
        if slot.move_only {
            self.move_only_count = self.move_only_count.saturating_sub(1);
            self.has_move_only = self.move_only_count > 0;
        }
        if slot.may_be_counted {
            self.counted_count = self.counted_count.saturating_sub(1);
        }
        self.has_any = self.entry_count > 0;
    }

    fn matches_held_kind(&self, is_move: bool) -> bool {
        self.move_only_count > 0 || (is_move && self.counted_count > 0)
    }

    fn insert_held(&mut self, slot: CallSlot, depth: usize, collapse_lit: bool) {
        tick();
        self.note(&slot);
        if depth == slot.steps.len() {
            self.entries.push(slot);
            return;
        }
        match slot.steps[depth] {
            SlotStep::Field(f) => {
                self.fields
                    .entry(f)
                    .or_default()
                    .insert_held(slot, depth + 1, collapse_lit);
            }
            SlotStep::LitIndex(lit) if !collapse_lit => {
                self.lit_indexes
                    .entry(lit)
                    .or_default()
                    .insert_held(slot, depth + 1, collapse_lit);
            }
            SlotStep::LitIndex(_) | SlotStep::LocalIndex(_) | SlotStep::AnyIndex => {
                if let Some((_, child)) = self.dynamics.iter_mut().find(|(s, _)| {
                    tick();
                    *s == SlotStep::AnyIndex
                }) {
                    child.insert_held(slot, depth + 1, collapse_lit);
                } else {
                    let mut child = SlotNode::default();
                    child.insert_held(slot, depth + 1, collapse_lit);
                    self.dynamics.push((SlotStep::AnyIndex, child));
                }
            }
        }
    }

    fn pop_held(
        &mut self,
        steps: &[SlotStep],
        depth: usize,
        collapse_lit: bool,
    ) -> Option<CallSlot> {
        tick();
        let removed = if depth == steps.len() {
            self.entries.pop()
        } else {
            match steps[depth] {
                SlotStep::Field(f) => {
                    let child = self.fields.get_mut(&f)?;
                    let r = child.pop_held(steps, depth + 1, collapse_lit);
                    if child.entry_count == 0 {
                        self.fields.remove(&f);
                    }
                    r
                }
                SlotStep::LitIndex(lit) if !collapse_lit => {
                    let child = self.lit_indexes.get_mut(&lit)?;
                    let r = child.pop_held(steps, depth + 1, collapse_lit);
                    if child.entry_count == 0 {
                        self.lit_indexes.remove(&lit);
                    }
                    r
                }
                SlotStep::LitIndex(_) | SlotStep::LocalIndex(_) | SlotStep::AnyIndex => {
                    let pos = self.dynamics.iter().position(|(s, _)| {
                        tick();
                        *s == SlotStep::AnyIndex
                    })?;
                    let r = self.dynamics[pos]
                        .1
                        .pop_held(steps, depth + 1, collapse_lit);
                    if self.dynamics[pos].1.entry_count == 0 {
                        self.dynamics.swap_remove(pos);
                    }
                    r
                }
            }
        };
        if let Some(ref slot) = removed {
            self.unnote(slot);
        }
        removed
    }

    fn find_held_overlap(
        &self,
        steps: &[SlotStep],
        depth: usize,
        is_move: bool,
    ) -> Option<&CallSlot> {
        if !self.matches_held_kind(is_move) {
            return None;
        }
        tick();
        if let Some(prev) = self.entries.iter().find(|prev| {
            tick();
            prev.move_only || is_move
        }) {
            return Some(prev);
        }
        if depth == steps.len() {
            return self.find_held_in_subtree(is_move);
        }
        match steps[depth] {
            SlotStep::Field(f) => self
                .fields
                .get(&f)
                .and_then(|c| c.find_held_overlap(steps, depth + 1, is_move)),
            SlotStep::LitIndex(lit) => self
                .lit_indexes
                .get(&lit)
                .into_iter()
                .chain(self.dynamics.iter().map(|(_, c)| c))
                .find_map(|c| c.find_held_overlap(steps, depth + 1, is_move)),
            SlotStep::LocalIndex(_) | SlotStep::AnyIndex => self
                .lit_indexes
                .values()
                .chain(self.dynamics.iter().map(|(_, c)| c))
                .find_map(|c| c.find_held_overlap(steps, depth + 1, is_move)),
        }
    }

    fn find_held_in_subtree(&self, is_move: bool) -> Option<&CallSlot> {
        if !self.matches_held_kind(is_move) {
            return None;
        }
        tick();
        if let Some(prev) = self.entries.iter().find(|prev| {
            tick();
            prev.move_only || is_move
        }) {
            return Some(prev);
        }
        self.fields
            .values()
            .chain(self.lit_indexes.values())
            .chain(self.dynamics.iter().map(|(_, c)| c))
            .find_map(|c| c.find_held_in_subtree(is_move))
    }
}

fn slot_pair_conflicts(a: &CallSlot, b: &CallSlot) -> bool {
    if !a.move_only && !b.move_only {
        return false;
    }
    if b.is_move_recv && b.move_only {
        return true;
    }
    // Spec rule 5: E0171 already handles two `mut` takes with exact matching literal or
    // immutable-local index steps.
    if a.steps.len() <= b.steps.len()
        && a.steps
            .iter()
            .zip(&b.steps)
            .all(|(x, y)| x.is_exact_e0171_match(*y))
    {
        return false;
    }
    if b.steps.len() < a.steps.len()
        && b.steps
            .iter()
            .zip(&a.steps)
            .all(|(x, y)| x.is_exact_e0171_match(*y))
    {
        return false;
    }
    true
}

/// Inserts `slot` into `root_trie` and reports conflicts against previously inserted slots.
///
/// Recorded exception to "A pass is linear in the program" (ADR 0046 Move Checker):
/// A single call can mix literal and dynamic index steps on one array root.
/// Overlap is not transitive, so dynamic indexes compare pairwise against sibling buckets.
/// Bound: `O(k^2)` where `k` is the number of indexed arguments on one root in one call.
/// Worst input: one call with `k/2` literal indexes and `k/2` dynamic indexes on one array root.
/// Guarded by: `MOVE_STEPS` in `check::tests::moves::move_checker_should_scale_linearly`.
fn insert_and_check_slot(
    node: &mut SlotNode,
    slot: &CallSlot,
    depth: usize,
    conflicts: &mut Vec<(CallSlot, CallSlot, bool)>,
) {
    tick();
    // Any slot ending at an ancestor conflicts with this slot.
    for prev in &node.entries {
        tick();
        if slot_pair_conflicts(prev, slot) {
            let idx =
                prev.steps.iter().any(|s| s.is_index()) || slot.steps.iter().any(|s| s.is_index());
            conflicts.push((prev.clone(), slot.clone(), idx));
        }
    }
    if depth == slot.steps.len() {
        // Any descendant conflicts with this slot ending here.
        if node.has_move_only || (slot.move_only && node.has_any) {
            collect_subtree_conflicts(node, slot, conflicts);
        }
        node.note(slot);
        node.entries.push(slot.clone());
        return;
    }
    let step = slot.steps[depth];
    match step {
        SlotStep::Field(f) => {
            node.note(slot);
            let child = node.fields.entry(f).or_default();
            insert_and_check_slot(child, slot, depth + 1, conflicts);
        }
        SlotStep::LitIndex(lit) => {
            // Check against any existing dynamic index children at this level.
            for (_, dyn_child) in &node.dynamics {
                tick();
                check_against_subtree(dyn_child, slot, depth + 1, conflicts);
            }
            node.note(slot);
            let child = node.lit_indexes.entry(lit).or_default();
            insert_and_check_slot(child, slot, depth + 1, conflicts);
        }
        SlotStep::LocalIndex(_) | SlotStep::AnyIndex => {
            // Check against all literal index children and all existing dynamic children.
            for lit_child in node.lit_indexes.values() {
                tick();
                check_against_subtree(lit_child, slot, depth + 1, conflicts);
            }
            for (_, dyn_child) in &node.dynamics {
                tick();
                check_against_subtree(dyn_child, slot, depth + 1, conflicts);
            }
            node.note(slot);
            if let Some((_, child)) = node.dynamics.iter_mut().find(|(s, _)| *s == step) {
                insert_and_check_slot(child, slot, depth + 1, conflicts);
            } else {
                let mut child = SlotNode::default();
                insert_and_check_slot(&mut child, slot, depth + 1, conflicts);
                node.dynamics.push((step, child));
            }
        }
    }
}

fn collect_subtree_conflicts(
    node: &SlotNode,
    slot: &CallSlot,
    conflicts: &mut Vec<(CallSlot, CallSlot, bool)>,
) {
    for child in node.fields.values() {
        tick();
        for prev in &child.entries {
            if slot_pair_conflicts(prev, slot) {
                let idx = prev.steps.iter().any(|s| s.is_index())
                    || slot.steps.iter().any(|s| s.is_index());
                conflicts.push((prev.clone(), slot.clone(), idx));
            }
        }
        collect_subtree_conflicts(child, slot, conflicts);
    }
    for child in node.lit_indexes.values() {
        tick();
        for prev in &child.entries {
            if slot_pair_conflicts(prev, slot) {
                conflicts.push((prev.clone(), slot.clone(), true));
            }
        }
        collect_subtree_conflicts(child, slot, conflicts);
    }
    for (_, child) in &node.dynamics {
        tick();
        for prev in &child.entries {
            if slot_pair_conflicts(prev, slot) {
                conflicts.push((prev.clone(), slot.clone(), true));
            }
        }
        collect_subtree_conflicts(child, slot, conflicts);
    }
}

fn check_against_subtree(
    node: &SlotNode,
    slot: &CallSlot,
    depth: usize,
    conflicts: &mut Vec<(CallSlot, CallSlot, bool)>,
) {
    if !node.has_move_only && !slot.move_only {
        return;
    }
    for prev in &node.entries {
        tick();
        if slot_pair_conflicts(prev, slot) {
            conflicts.push((prev.clone(), slot.clone(), true));
        }
    }
    if depth == slot.steps.len() {
        collect_subtree_conflicts(node, slot, conflicts);
        return;
    }
    match slot.steps[depth] {
        SlotStep::Field(f) => {
            if let Some(child) = node.fields.get(&f) {
                check_against_subtree(child, slot, depth + 1, conflicts);
            }
        }
        SlotStep::LitIndex(lit) => {
            if let Some(child) = node.lit_indexes.get(&lit) {
                check_against_subtree(child, slot, depth + 1, conflicts);
            }
            for (_, child) in &node.dynamics {
                check_against_subtree(child, slot, depth + 1, conflicts);
            }
        }
        SlotStep::LocalIndex(_) | SlotStep::AnyIndex => {
            for child in node.lit_indexes.values() {
                check_against_subtree(child, slot, depth + 1, conflicts);
            }
            for (_, child) in &node.dynamics {
                check_against_subtree(child, slot, depth + 1, conflicts);
            }
        }
    }
}

/// Bottom-up pre-pass computing `may_empty` at each loop head, using a node-pool trie and
/// cursor-relative jump targets so loops with many moves and breaks stay linear.
#[derive(Default)]
struct PreSummary {
    /// Paths that may be empty at loop head (from turn end or `continue` targeting this loop).
    may_empty: Vec<(FieldPath, MoveOrigin)>,
}

struct PreNode {
    parent: u32,
    field: u32,
    children: FxHashMap<u32, u32>,
    emptied: Option<MoveOrigin>,
    emptied_count: u32,
    /// Loop id that filled this node (0 = unfilled; monotonic so outer fills never leak in).
    fill_id: u32,
    active_children: Vec<u32>,
    active_pos: u32,
}

enum PreUndo {
    Gen { node: u32, old: Option<MoveOrigin> },
    Fill { node: u32, old: u32 },
    Diverged(bool),
}

#[derive(Clone, Copy)]
enum PreHist {
    Gen(u32),
    Fill(u32),
}

struct PreJumpTarget {
    has_jump: bool,
    cursor: usize,
    min_fill_id: u32,
    emptied: FxHashMap<u32, MoveOrigin>,
    filled_on_all: FxHashSet<u32>,
}

impl PreJumpTarget {
    fn new(history_len: usize, min_fill_id: u32) -> Self {
        Self {
            has_jump: false,
            cursor: history_len,
            min_fill_id,
            emptied: FxHashMap::default(),
            filled_on_all: FxHashSet::default(),
        }
    }

    fn record_jump(&mut self, state: &PreState) {
        let start = self.cursor;
        let end = state.history.len();
        self.cursor = end;
        let mut seen_gen = FxHashSet::default();
        let mut seen_fill = FxHashSet::default();
        if self.has_jump {
            for &entry in &state.history[start..end] {
                match entry {
                    PreHist::Gen(node) => {
                        tick();
                        if !seen_gen.insert(node) {
                            continue;
                        }
                        if let Some(origin) = state.nodes[node as usize].emptied {
                            self.emptied.entry(node).or_insert(origin);
                        }
                    }
                    PreHist::Fill(node) => {
                        tick();
                        if !seen_fill.insert(node) {
                            continue;
                        }
                        if state.nodes[node as usize].fill_id < self.min_fill_id {
                            self.filled_on_all.remove(&node);
                        }
                    }
                }
            }
        } else {
            self.has_jump = true;
            for &entry in &state.history[start..end] {
                match entry {
                    PreHist::Gen(node) => {
                        tick();
                        if !seen_gen.insert(node) {
                            continue;
                        }
                        if let Some(origin) = state.nodes[node as usize].emptied {
                            self.emptied.entry(node).or_insert(origin);
                        }
                    }
                    PreHist::Fill(node) => {
                        tick();
                        if !seen_fill.insert(node) {
                            continue;
                        }
                        if state.nodes[node as usize].fill_id >= self.min_fill_id {
                            self.filled_on_all.insert(node);
                        }
                    }
                }
            }
        }
    }
}

struct PreLoopFrame {
    entry_hist: usize,
    loop_id: u32,
    break_target: PreJumpTarget,
    continue_target: PreJumpTarget,
    escaped: FxHashMap<(usize, bool), PreJumpTarget>,
}

struct PreState {
    nodes: Vec<PreNode>,
    roots: Vec<u32>,
    diverged: bool,
    current_loop_id: u32,
    next_loop_id: u32,
    trail: Vec<PreUndo>,
    history: Vec<PreHist>,
}

impl PreState {
    fn new(num_locals: usize) -> Self {
        Self {
            nodes: Vec::new(),
            roots: vec![NO_NODE; num_locals],
            diverged: false,
            current_loop_id: 1,
            next_loop_id: 2,
            trail: Vec::new(),
            history: Vec::new(),
        }
    }

    fn root_node(&mut self, local: LocalId) -> u32 {
        if local.0 >= self.roots.len() {
            self.roots.resize(local.0 + 1, NO_NODE);
        }
        let existing = self.roots[local.0];
        if existing != NO_NODE {
            return existing;
        }
        let id = to_u32(self.nodes.len());
        self.nodes.push(PreNode {
            parent: NO_NODE,
            field: to_u32(local.0),
            children: FxHashMap::default(),
            emptied: None,
            emptied_count: 0,
            fill_id: 0,
            active_children: Vec::new(),
            active_pos: NO_NODE,
        });
        self.roots[local.0] = id;
        id
    }

    fn intern(&mut self, root: LocalId, fields: &[u32]) -> u32 {
        let mut cur = self.root_node(root);
        for &f in fields {
            tick();
            if let Some(&child) = self.nodes[cur as usize].children.get(&f) {
                cur = child;
            } else {
                let id = to_u32(self.nodes.len());
                self.nodes.push(PreNode {
                    parent: cur,
                    field: f,
                    children: FxHashMap::default(),
                    emptied: None,
                    emptied_count: 0,
                    fill_id: 0,
                    active_children: Vec::new(),
                    active_pos: NO_NODE,
                });
                self.nodes[cur as usize].children.insert(f, id);
                cur = id;
            }
        }
        cur
    }

    fn adjust_gen_counts(&mut self, mut node: u32, inc: bool) {
        while node != NO_NODE {
            let old = self.nodes[node as usize].emptied_count;
            let parent = self.nodes[node as usize].parent;
            if inc {
                self.nodes[node as usize].emptied_count = old + 1;
                if parent != NO_NODE && old == 0 {
                    let pos = to_u32(self.nodes[parent as usize].active_children.len());
                    self.nodes[parent as usize].active_children.push(node);
                    self.nodes[node as usize].active_pos = pos;
                }
            } else {
                self.nodes[node as usize].emptied_count = old - 1;
                if parent != NO_NODE && old == 1 {
                    let pos = self.nodes[node as usize].active_pos;
                    let last = self.nodes[parent as usize]
                        .active_children
                        .pop()
                        .expect("active pre-pass child list should hold node");
                    if last != node {
                        self.nodes[parent as usize].active_children[pos as usize] = last;
                        self.nodes[last as usize].active_pos = pos;
                    }
                    self.nodes[node as usize].active_pos = NO_NODE;
                }
            }
            node = parent;
        }
    }

    fn set_gen_raw(&mut self, node: u32, val: Option<MoveOrigin>, record: bool) {
        let old = self.nodes[node as usize].emptied;
        if old == val {
            if val.is_some() && record && self.nodes[node as usize].fill_id != 0 {
                self.set_fill_raw(node, 0, true);
            }
            return;
        }
        let was_some = old.is_some();
        let now_some = val.is_some();
        self.nodes[node as usize].emptied = val;
        if was_some && !now_some {
            self.adjust_gen_counts(node, false);
        } else if !was_some {
            self.adjust_gen_counts(node, true);
            if record && self.nodes[node as usize].fill_id != 0 {
                self.set_fill_raw(node, 0, true);
            }
        }
        if record {
            self.trail.push(PreUndo::Gen { node, old });
        }
        self.history.push(PreHist::Gen(node));
    }

    fn set_fill_raw(&mut self, node: u32, val: u32, record: bool) {
        let old = self.nodes[node as usize].fill_id;
        if old == val {
            return;
        }
        self.nodes[node as usize].fill_id = val;
        if record {
            self.trail.push(PreUndo::Fill { node, old });
        }
        self.history.push(PreHist::Fill(node));
    }

    fn set_gen(&mut self, path: &FieldPath, origin: MoveOrigin) {
        tick();
        let node = self.intern(path.root, &path.fields);
        self.set_gen_raw(node, Some(origin), true);
    }

    fn clear_gen_subtree(&mut self, node: u32) {
        if node == NO_NODE || self.nodes[node as usize].emptied_count == 0 {
            return;
        }
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            tick();
            if self.nodes[cur as usize].emptied_count == 0 {
                continue;
            }
            if self.nodes[cur as usize].emptied.is_some() {
                self.set_gen_raw(cur, None, true);
            }
            if let Some(&child) = self.nodes[cur as usize].active_children.last() {
                stack.push(cur);
                stack.push(child);
            }
        }
    }

    fn set_fill(&mut self, path: &FieldPath) {
        tick();
        let node = self.intern(path.root, &path.fields);
        self.clear_gen_subtree(node);
        let fill_id = self.current_loop_id;
        self.set_fill_raw(node, fill_id, true);
    }

    fn clear_root(&mut self, root: LocalId) {
        if root.0 < self.roots.len() {
            let node = self.roots[root.0];
            self.clear_gen_subtree(node);
        }
    }

    fn root_local(&self, mut node: u32) -> LocalId {
        while self.nodes[node as usize].parent != NO_NODE {
            node = self.nodes[node as usize].parent;
        }
        LocalId(self.nodes[node as usize].field as usize)
    }

    fn field_path(&self, mut node: u32) -> FieldPath {
        let mut fields = Vec::new();
        while self.nodes[node as usize].parent != NO_NODE {
            fields.push(self.nodes[node as usize].field);
            node = self.nodes[node as usize].parent;
        }
        fields.reverse();
        FieldPath {
            root: LocalId(self.nodes[node as usize].field as usize),
            fields,
        }
    }

    fn collect_gen_since(&self, mark: usize) -> Vec<(u32, MoveOrigin)> {
        let mut seen = FxHashSet::default();
        let mut out = Vec::new();
        for entry in self.trail[mark..].iter().rev() {
            if let PreUndo::Gen { node, .. } = entry
                && seen.insert(*node)
                && let Some(o) = self.nodes[*node as usize].emptied
            {
                tick();
                out.push((*node, o));
            }
        }
        out
    }

    fn set_diverged(&mut self, val: bool) {
        if self.diverged != val {
            let old = self.diverged;
            self.diverged = val;
            self.trail.push(PreUndo::Diverged(old));
        }
    }

    fn rollback(&mut self, mark: usize) {
        while self.trail.len() > mark {
            match self.trail.pop().expect("pre-pass trail should exceed mark") {
                PreUndo::Gen { node, old } => self.set_gen_raw(node, old, false),
                PreUndo::Fill { node, old } => self.set_fill_raw(node, old, false),
                PreUndo::Diverged(old) => self.diverged = old,
            }
        }
    }

    fn snapshot_changes(
        &self,
        mark: usize,
    ) -> (FxHashMap<u32, Option<MoveOrigin>>, FxHashSet<u32>, bool) {
        let mut gen_diff = FxHashMap::default();
        let mut fill_diff = FxHashSet::default();
        for entry in self.trail[mark..].iter().rev() {
            match entry {
                PreUndo::Gen { node, .. } => {
                    gen_diff
                        .entry(*node)
                        .or_insert_with(|| self.nodes[*node as usize].emptied);
                }
                PreUndo::Fill { node, .. } => {
                    if self.nodes[*node as usize].fill_id >= self.current_loop_id {
                        fill_diff.insert(*node);
                    }
                }
                PreUndo::Diverged(_) => {}
            }
        }
        (gen_diff, fill_diff, self.diverged)
    }
}

/// Role of a local variable during move checking.
#[derive(Clone)]
struct ReadBindingFix {
    root: LocalId,
    fields: Vec<u32>,
    scrut_span: Span,
    in_loop: bool,
}

#[derive(Clone)]
enum LocalRole {
    Local,
    PlainParam,
    MutParam,
    MoveParam,
    PlainSelf,
    MutSelf,
    MoveSelf,
    ReadBinding {
        scrutinee: String,
        is_for: bool,
        is_guard: bool,
        is_safe_access: bool,
        fix_target: Option<ReadBindingFix>,
    },
    OwnedBinding,
    SyntheticTemp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Demand {
    /// Read in place (plain argument, plain `self`, condition, scrutinee read, etc.).
    Read,
    /// Must own its value (`let`, `=`, `move` param, constructor, `??` lhs, etc.).
    Own,
    /// Operand of postfix `?` or `?.`: must own its value, and a `move` fix wraps it in `(...)`.
    OwnPostfix,
    /// Function `return` or tail expression (bare local or `move` param needs no `move`).
    Return,
    /// Discarded statement expression.
    Discard,
}

/// Saved scope of a loop during the main forward walk.
struct LoopCtx {
    break_target: JumpTarget,
    /// Lowest enclosing loop index targeted by a `break` that escaped this loop.
    min_escaped_target: usize,
}

/// Holds active read bindings for the enclosing block (`let ... else`).
struct ActiveReadGuard {
    node: u32,
    entry_id: u32,
}

impl Checker<'_> {
    /// Runs the linear move checker on `func` using only callee signatures.
    pub(super) fn check_moves(
        &mut self,
        func_id: FuncId,
        func: &tir::Function,
        ast_fn: &ast::Function,
        param_modes: &[ParamMode],
        self_mode: ParamMode,
        for_iter_sources: &FxHashMap<LocalId, Symbol>,
    ) {
        let param_declared: Vec<Span> = ast_fn.params.iter().map(|p| p.name.span).collect();
        self.check_moves_inner(
            func_id,
            func,
            param_modes,
            &param_declared,
            self_mode,
            ast_fn.body.span.end(),
            for_iter_sources,
        );
    }

    /// Runs the linear move checker on a lifted closure function.
    pub(super) fn check_moves_closure(
        &mut self,
        func_id: FuncId,
        func: &tir::Function,
        param_modes: &[ParamMode],
        param_declared: &[Span],
        body_end: usize,
        for_iter_sources: &FxHashMap<LocalId, Symbol>,
    ) {
        self.check_moves_inner(
            func_id,
            func,
            param_modes,
            param_declared,
            ParamMode::Plain,
            body_end,
            for_iter_sources,
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared entry point for functions and lifted closures without a single-use struct"
    )]
    fn check_moves_inner(
        &mut self,
        func_id: FuncId,
        func: &tir::Function,
        param_modes: &[ParamMode],
        param_declared: &[Span],
        self_mode: ParamMode,
        body_end: usize,
        for_iter_sources: &FxHashMap<LocalId, Symbol>,
    ) {
        let mut roles = Vec::with_capacity(func.locals.len());
        let mut mut_param_mask = vec![false; func.locals.len()];
        let mut mut_param_declared: FxHashMap<LocalId, Option<Span>> = FxHashMap::default();
        let has_self = func.owner.is_some();
        let param_start = usize::from(has_self);
        for (i, _local) in func.locals.iter().enumerate() {
            if has_self && i == 0 {
                let role = match self_mode {
                    ParamMode::Plain => LocalRole::PlainSelf,
                    ParamMode::Mut => {
                        mut_param_mask[i] = true;
                        mut_param_declared.insert(LocalId(i), None);
                        LocalRole::MutSelf
                    }
                    ParamMode::Move => LocalRole::MoveSelf,
                };
                roles.push(role);
            } else if i - param_start < param_modes.len() {
                let pi = i - param_start;
                let declared = param_declared.get(pi).copied().unwrap_or(func.span);
                let role = match param_modes[pi] {
                    ParamMode::Plain => LocalRole::PlainParam,
                    ParamMode::Mut => {
                        mut_param_mask[i] = true;
                        mut_param_declared.insert(LocalId(i), Some(declared));
                        LocalRole::MutParam
                    }
                    ParamMode::Move => LocalRole::MoveParam,
                };
                roles.push(role);
            } else {
                roles.push(LocalRole::Local);
            }
        }
        let mut walker = MoveWalker {
            checker: self,
            func_id,
            func,
            roles,
            mut_param_declared,
            empty: EmptyState::new(func.locals.len(), mut_param_mask),
            held: HeldTrie::new(func.locals.len()),
            call_held_roots: FxHashMap::default(),
            call_held_collapsed: FxHashMap::default(),
            call_held_frames: Vec::new(),
            loops: Vec::new(),
            pre_loops: Vec::new(),
            loop_summaries: FxHashMap::default(),
            diverged: false,
            active_let_else_held: Vec::new(),
            loop_depth: 0,
            reported_safe_access: FxHashSet::default(),
            use_index: None,
            for_iter_sources,
        };
        walker.prepass_block(&func.body);
        walker.walk_block(&func.body, Demand::Return);
        // Check function-end exit for any empty `mut` param or `mut self`.
        if !walker.diverged {
            let exit_span = Span::new(body_end.saturating_sub(1), body_end);
            walker.check_mut_param_exits(exit_span);
        }
        debug_assert!(
            walker.active_let_else_held.is_empty(),
            "let-else held guards should drain when `walk_block` finishes"
        );
    }
}

struct MoveWalker<'a, 'c> {
    checker: &'a mut Checker<'c>,
    func_id: FuncId,
    func: &'a tir::Function,
    roles: Vec<LocalRole>,
    /// Declared spans for `mut` parameters (`Some(span)`) and `mut self` (`None`).
    mut_param_declared: FxHashMap<LocalId, Option<Span>>,
    empty: EmptyState,
    held: HeldTrie,
    /// Open calls' held reads indexed by root local for `O(depth)` lookup.
    call_held_roots: FxHashMap<LocalId, SlotNode>,
    /// Open calls' held reads with all index steps collapsed to `AnyIndex`.
    call_held_collapsed: FxHashMap<LocalId, SlotNode>,
    /// Stack of open calls' pushed held-read paths for `O(frame_size)` pop.
    call_held_frames: Vec<Vec<(LocalId, Vec<SlotStep>)>>,
    loops: Vec<LoopCtx>,
    pre_loops: Vec<PreLoopFrame>,
    /// Keyed by pointer address of the `Loop` `Expr` or `ForArray` `Stmt`.
    loop_summaries: FxHashMap<usize, PreSummary>,
    diverged: bool,
    active_let_else_held: Vec<ActiveReadGuard>,
    loop_depth: usize,
    reported_safe_access: FxHashSet<Span>,
    /// Lazily built single-pass use index for safe-fix queries on `E0183` and `E0185`.
    use_index: Option<UseIndex>,
    /// Hidden `let mut` locals produced by `for` over `Iterator` values in this body.
    for_iter_sources: &'a FxHashMap<LocalId, Symbol>,
}

impl MoveWalker<'_, '_> {
    fn local_name(&self, id: LocalId) -> String {
        self.func.locals[id.0]
            .name
            .clone()
            .unwrap_or_else(|| "_".to_string())
    }

    fn format_path(&self, root: LocalId, fields: &[u32]) -> String {
        let name = self.local_name(root);
        self.format_path_with_root(&name, root, fields)
    }

    fn format_path_with_root(&self, root_name: &str, root: LocalId, fields: &[u32]) -> String {
        let mut s = root_name.to_string();
        let mut ty = self.func.locals[root.0].ty;
        for &fi in fields {
            let fi = fi as usize;
            let name = if let TypeKind::Struct(sid, _) = ty.kind() {
                let info = &self.checker.structs[sid.0];
                ty = self.checker.field_type(ty, fi).unwrap_or(Type::UNIT);
                info.fields
                    .get(fi)
                    .map_or("?", |f| f.name.name.as_str())
                    .to_string()
            } else {
                "?".to_string()
            };
            s.push('.');
            s.push_str(&name);
        }
        s
    }

    fn format_call_slot(&self, slot: &CallSlot) -> String {
        if slot.steps.iter().any(|s| s.is_index()) {
            let text = self.source_text(slot.span);
            let stripped = text
                .strip_prefix("mut")
                .filter(|rest| rest.starts_with(char::is_whitespace))
                .map_or(text.as_str(), str::trim_start);
            if !stripped.is_empty() {
                return stripped.to_string();
            }
        }
        self.format_slot(slot.root, &slot.steps)
    }

    fn format_slot(&self, root: LocalId, steps: &[SlotStep]) -> String {
        let mut s = self.local_name(root);
        let mut ty = self.func.locals[root.0].ty;
        for &step in steps {
            match step {
                SlotStep::Field(fi) => {
                    let fi = fi as usize;
                    let name = if let TypeKind::Struct(sid, _) = ty.kind() {
                        let info = &self.checker.structs[sid.0];
                        ty = self.checker.field_type(ty, fi).unwrap_or(Type::UNIT);
                        info.fields.get(fi).map_or("?", |f| f.name.name.as_str())
                    } else {
                        "?"
                    };
                    s.push('.');
                    s.push_str(name);
                }
                SlotStep::LitIndex(n) => {
                    s.push('[');
                    s.push_str(&n.to_string());
                    s.push(']');
                }
                SlotStep::LocalIndex(id) => {
                    s.push('[');
                    s.push_str(&self.local_name(LocalId(id as usize)));
                    s.push(']');
                }
                SlotStep::AnyIndex => {
                    s.push_str("[..]");
                }
            }
            if step.is_index()
                && let TypeKind::Array(elem) = ty.kind()
            {
                ty = elem;
            }
        }
        s
    }

    fn fn_param_modes(ty: Type) -> &'static [ParamMode] {
        let TypeKind::Function(_, _, fn_modes) = ty.kind() else {
            unreachable!("`CallValue` callee should have a function type");
        };
        fn_modes.get()
    }

    fn is_move_only(&self, ty: Type) -> bool {
        self.checker.is_move_only(ty)
    }

    fn may_be_counted(&self, ty: Type) -> bool {
        ty.may_be_counted(&self.checker.lowered_enums, &self.checker.lowered_structs)
    }

    fn is_mut_param(&self, root: LocalId) -> bool {
        matches!(
            self.roles.get(root.0),
            Some(LocalRole::MutParam | LocalRole::MutSelf)
        )
    }

    fn can_give_up(&self, root: LocalId) -> bool {
        matches!(
            self.roles.get(root.0),
            Some(
                LocalRole::Local
                    | LocalRole::MoveParam
                    | LocalRole::MoveSelf
                    | LocalRole::MutParam
                    | LocalRole::MutSelf
                    | LocalRole::OwnedBinding
                    | LocalRole::SyntheticTemp
            )
        )
    }

    /// Extracts a movable `(root, fields)` path.
    /// Accepts only a root local and struct fields (no index, no `?.`).
    fn extract_field_path(e: &Expr) -> Option<FieldPath> {
        let mut fields = Vec::new();
        let mut cur = e;
        let root = loop {
            if let ExprKind::Local(id) = &cur.kind {
                break *id;
            } else if let ExprKind::StructField { base, index } = &cur.kind {
                fields.push(to_u32(*index));
                cur = base;
            } else {
                return None;
            }
        };
        fields.reverse();
        Some(FieldPath { root, fields })
    }

    /// Extracts a place path with field and index steps (for overlap checks).
    fn extract_access_path(&self, e: &Expr) -> Option<(LocalId, Vec<SlotStep>)> {
        let mut steps = Vec::new();
        let mut cur = e;
        let root = loop {
            if let ExprKind::Local(id) = &cur.kind {
                break *id;
            } else if let ExprKind::StructField { base, index } = &cur.kind {
                steps.push(SlotStep::Field(to_u32(*index)));
                cur = base;
            } else if let ExprKind::Index { base, index } = &cur.kind {
                let step = if let ExprKind::Int(n) = &index.kind
                    && let Ok(n) = i64::try_from(*n)
                {
                    SlotStep::LitIndex(n)
                } else if let ExprKind::Local(id) = &index.kind
                    && !self.func.locals[id.0].mutable
                {
                    SlotStep::LocalIndex(to_u32(id.0))
                } else {
                    SlotStep::AnyIndex
                };
                steps.push(step);
                cur = base;
            } else {
                return None;
            }
        };
        steps.reverse();
        Some((root, steps))
    }

    /// Extracts a `tir::Place` path (for `Assign`, `Push`, `Pop`, `Append`, `Compound`).
    fn extract_place_access(&self, place: &Place) -> (LocalId, Vec<SlotStep>, bool) {
        let mut steps = Vec::new();
        let mut cur = place;
        let mut has_some = false;
        let root = loop {
            match cur {
                Place::Local(id) => break *id,
                Place::StructField { base, index } => {
                    steps.push(SlotStep::Field(to_u32(*index)));
                    cur = base;
                }
                Place::Index { base, index } => {
                    let step = if let ExprKind::Int(n) = &index.kind
                        && let Ok(n) = i64::try_from(*n)
                    {
                        SlotStep::LitIndex(n)
                    } else if let ExprKind::Local(id) = &index.kind
                        && !self.func.locals[id.0].mutable
                    {
                        SlotStep::LocalIndex(to_u32(id.0))
                    } else {
                        SlotStep::AnyIndex
                    };
                    steps.push(step);
                    cur = base;
                }
                Place::Some(base) => {
                    has_some = true;
                    cur = base;
                }
            }
        };
        steps.reverse();
        (root, steps, has_some)
    }

    fn extract_place_fields(place: &Place) -> Option<FieldPath> {
        let mut fields = Vec::new();
        let mut cur = place;
        let root = loop {
            match cur {
                Place::Local(id) => break *id,
                Place::StructField { base, index } => {
                    fields.push(to_u32(*index));
                    cur = base;
                }
                Place::Index { .. } | Place::Some(_) => return None,
            }
        };
        fields.reverse();
        Some(FieldPath { root, fields })
    }

    /// Field steps truncated at the first index (for read bindings per spec).
    fn truncated_fields(steps: &[SlotStep]) -> Vec<u32> {
        let mut fields = Vec::new();
        for &s in steps {
            match s {
                SlotStep::Field(f) => fields.push(f),
                _ => break,
            }
        }
        fields
    }

    fn source_text(&self, span: Span) -> String {
        self.checker.source.text(span).to_string()
    }

    // =========================================================================
    // Bottom-up loop pre-pass
    // =========================================================================

    fn prepass_block(&mut self, block: &Block) {
        let mut state = PreState::new(self.func.locals.len());
        self.prepass_block_in(block, &mut state);
    }

    fn prepass_block_in(&mut self, block: &Block, state: &mut PreState) {
        for stmt in &block.stmts {
            if state.diverged {
                return;
            }
            self.prepass_stmt(stmt, state);
        }
        if !state.diverged
            && let Some(val) = &block.value
        {
            self.prepass_expr(val, state);
        }
    }

    fn prepass_stmt(&mut self, stmt: &Stmt, state: &mut PreState) {
        match stmt {
            Stmt::Let { local, init } => {
                self.prepass_expr(init, state);
                state.clear_root(*local);
            }
            Stmt::Assign { place, value, .. } => {
                self.prepass_place_ops(place, state);
                self.prepass_expr(value, state);
                if let Some(fp) = Self::extract_place_fields(place) {
                    state.set_fill(&fp);
                }
            }
            Stmt::Append { place, value, .. }
            | Stmt::Push { place, value, .. }
            | Stmt::Compound { place, value, .. } => {
                self.prepass_place_ops(place, state);
                self.prepass_expr(value, state);
            }
            Stmt::LetElse {
                scrutinee,
                test,
                else_block,
                ..
            } => {
                self.prepass_expr(scrutinee, state);
                let mark = state.trail.len();
                self.prepass_block_in(else_block, state);
                state.rollback(mark);
                match test {
                    LetElseTest::Some { bind } => state.clear_root(*bind),
                    LetElseTest::Match { bindings, .. } => {
                        for &b in bindings {
                            state.clear_root(b);
                        }
                    }
                }
            }
            Stmt::ForArray {
                item,
                iterable,
                body,
                ..
            }
            | Stmt::ForIter {
                item,
                iterable,
                body,
                ..
            } => {
                self.prepass_expr(iterable, state);
                let key = std::ptr::from_ref(stmt) as usize;
                self.prepass_loop(key, body, Some(*item), true, state);
            }
            Stmt::Expr(e) => self.prepass_expr(e, state),
        }
    }

    fn prepass_loop(
        &mut self,
        key: usize,
        body: &Block,
        clear_item: Option<LocalId>,
        is_for_array: bool,
        state: &mut PreState,
    ) {
        let entry_mark = state.trail.len();
        let entry_hist = state.history.len();
        let loop_id = state.next_loop_id;
        state.next_loop_id += 1;
        let saved_loop_id = state.current_loop_id;
        state.current_loop_id = loop_id;
        self.pre_loops.push(PreLoopFrame {
            entry_hist,
            loop_id,
            break_target: PreJumpTarget::new(entry_hist, loop_id),
            continue_target: PreJumpTarget::new(entry_hist, loop_id),
            escaped: FxHashMap::default(),
        });
        self.prepass_block_in(body, state);
        if let Some(item) = clear_item {
            state.clear_root(item);
        }
        let body_diverged = state.diverged;
        let turn_gens = if body_diverged {
            Vec::new()
        } else {
            state.collect_gen_since(entry_mark)
        };
        let frame = self
            .pre_loops
            .pop()
            .expect("pre_loops frame should match push");
        state.rollback(entry_mark);
        state.history.truncate(entry_hist);
        state.current_loop_id = saved_loop_id;
        self.finalize_loop(key, frame, turn_gens, clear_item, is_for_array, state);
    }

    fn prepass_place_ops(&mut self, place: &Place, state: &mut PreState) {
        match place {
            Place::Local(_) => {}
            Place::StructField { base, .. } | Place::Some(base) => {
                self.prepass_place_ops(base, state);
            }
            Place::Index { base, index } => {
                self.prepass_place_ops(base, state);
                self.prepass_expr(index, state);
            }
        }
    }

    fn prepass_branch(
        &mut self,
        a: impl FnOnce(&mut Self, &mut PreState),
        b: impl FnOnce(&mut Self, &mut PreState),
        state: &mut PreState,
    ) {
        let mark = state.trail.len();
        a(self, state);
        let a_snap = state.snapshot_changes(mark);
        state.rollback(mark);

        b(self, state);
        let b_snap = state.snapshot_changes(mark);
        state.rollback(mark);

        match (a_snap.2, b_snap.2) {
            (true, true) => state.set_diverged(true),
            (true, false) => {
                for node in b_snap.1 {
                    state.clear_gen_subtree(node);
                    state.set_fill_raw(node, state.current_loop_id, true);
                }
                for (node, v) in b_snap.0 {
                    match v {
                        Some(o) => state.set_gen_raw(node, Some(o), true),
                        None => state.set_gen_raw(node, None, true),
                    }
                }
            }
            (false, true) => {
                for node in a_snap.1 {
                    state.clear_gen_subtree(node);
                    state.set_fill_raw(node, state.current_loop_id, true);
                }
                for (node, v) in a_snap.0 {
                    match v {
                        Some(o) => state.set_gen_raw(node, Some(o), true),
                        None => state.set_gen_raw(node, None, true),
                    }
                }
            }
            (false, false) => {
                for &node in &a_snap.1 {
                    if b_snap.1.contains(&node) {
                        state.clear_gen_subtree(node);
                        state.set_fill_raw(node, state.current_loop_id, true);
                    }
                }
                for (&node, &v) in &a_snap.0 {
                    if v.is_none() && b_snap.0.get(&node) == Some(&None) {
                        state.set_gen_raw(node, None, true);
                    }
                }
                for (node, v) in a_snap.0 {
                    if let Some(o) = v {
                        state.set_gen_raw(node, Some(o.as_branch()), true);
                    }
                }
                for (node, v) in b_snap.0 {
                    if let Some(o) = v {
                        state.set_gen_raw(node, Some(o.as_branch()), true);
                    }
                }
            }
        }
    }

    fn finalize_loop(
        &mut self,
        key: usize,
        mut frame: PreLoopFrame,
        turn_gens: Vec<(u32, MoveOrigin)>,
        clear_item: Option<LocalId>,
        is_for_array: bool,
        outer: &mut PreState,
    ) {
        if let Some(item) = clear_item {
            frame
                .continue_target
                .emptied
                .retain(|&node, _| outer.root_local(node) != item);
            frame
                .break_target
                .emptied
                .retain(|&node, _| outer.root_local(node) != item);
            for target in frame.escaped.values_mut() {
                target
                    .emptied
                    .retain(|&node, _| outer.root_local(node) != item);
            }
        }
        // Pass 1: finalize `may_empty` from normal turn end and ALL `continue` jumps first.
        let mut may_empty: FxHashMap<u32, MoveOrigin> = FxHashMap::default();
        for (node, o) in turn_gens {
            tick();
            may_empty.insert(node, o.as_loop());
        }
        for (&node, &o) in &frame.continue_target.emptied {
            tick();
            may_empty.entry(node).or_insert(o.as_loop());
        }

        // Pass 2: replay `break` and escaped jumps onto `outer` under rollback so ancestor fills
        // and outer state are respected while keeping `PreJumpTarget` cursors monotonic.
        let mut out_breaks = PreJumpTarget::new(outer.history.len(), outer.current_loop_id);
        replay_pre_jump(&frame.break_target, &may_empty, outer, &mut out_breaks);
        if let Some(parent_frame) = self.pre_loops.last_mut() {
            for ((depth, is_break), target) in frame.escaped {
                tick();
                if depth == 1 {
                    let dest = if is_break {
                        &mut parent_frame.break_target
                    } else {
                        &mut parent_frame.continue_target
                    };
                    replay_pre_jump(&target, &may_empty, outer, dest);
                } else {
                    let p_hist = parent_frame.entry_hist;
                    let p_loop_id = parent_frame.loop_id;
                    let dest = parent_frame
                        .escaped
                        .entry((depth - 1, is_break))
                        .or_insert_with(|| PreJumpTarget::new(p_hist, p_loop_id));
                    replay_pre_jump(&target, &may_empty, outer, dest);
                }
            }
        }

        let summary_list: Vec<(FieldPath, MoveOrigin)> = may_empty
            .iter()
            .map(|(&node, &o)| (outer.field_path(node), o))
            .collect();
        self.loop_summaries.insert(
            key,
            PreSummary {
                may_empty: summary_list,
            },
        );
        if is_for_array {
            // A `for` loop may take 0 iterations: never diverge and never apply `fill`.
            for (&node, &o) in &may_empty {
                outer.set_gen_raw(node, Some(o), true);
            }
            for (node, o) in out_breaks.emptied {
                outer.set_gen_raw(node, Some(o), true);
            }
        } else if out_breaks.has_jump {
            let fill_id = outer.current_loop_id;
            for node in out_breaks.filled_on_all {
                outer.clear_gen_subtree(node);
                outer.set_fill_raw(node, fill_id, true);
            }
            for (node, o) in out_breaks.emptied {
                outer.set_gen_raw(node, Some(o), true);
            }
        } else {
            // Pure `loop` with no break targeting it never falls through.
            outer.set_diverged(true);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one match arm per tir::ExprKind for bottom-up loop summaries"
    )]
    fn prepass_expr(&mut self, expr: &Expr, state: &mut PreState) {
        if state.diverged {
            return;
        }
        tick();
        ensure_stack(|| match &expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_) => {}
            ExprKind::Move { operand } => {
                self.prepass_expr(operand, state);
                if let Some(fp) = Self::extract_field_path(operand) {
                    state.set_gen(
                        &fp,
                        MoveOrigin {
                            span: expr.span,
                            kind: MoveOriginKind::Direct,
                            moved_node: NO_NODE,
                        },
                    );
                }
            }
            ExprKind::Call { func, args, .. } => {
                let is_move_self = self.is_move_self_call(*func);
                if is_move_self && !args.is_empty() && Self::extract_field_path(&args[0]).is_some()
                {
                    for arg in &args[1..] {
                        self.prepass_expr(arg, state);
                    }
                    self.prepass_expr(&args[0], state);
                    if self.is_move_only(args[0].ty)
                        && let Some(fp) = Self::extract_field_path(&args[0])
                    {
                        state.set_gen(
                            &fp,
                            MoveOrigin {
                                span: expr.span,
                                kind: MoveOriginKind::Direct,
                                moved_node: NO_NODE,
                            },
                        );
                    }
                } else {
                    for arg in args {
                        self.prepass_expr(arg, state);
                    }
                }
            }
            ExprKind::CallValue { callee, args, .. } => {
                self.prepass_expr(callee, state);
                for arg in args {
                    self.prepass_expr(arg, state);
                }
            }
            ExprKind::InterfaceCall { args, .. }
            | ExprKind::DynCall { args, .. }
            | ExprKind::Variant { args, .. }
            | ExprKind::Struct { args, .. }
            | ExprKind::File { args, .. }
            | ExprKind::ArrayLit(args) => {
                for arg in args {
                    self.prepass_expr(arg, state);
                }
            }
            ExprKind::Interpolate { parts, .. } => {
                for part in parts {
                    self.prepass_expr(part, state);
                }
            }
            ExprKind::Compare { operands, .. } | ExprKind::Math { operands, .. } => {
                for op in operands {
                    self.prepass_expr(op, state);
                }
            }
            ExprKind::StructField { base, .. }
            | ExprKind::Wrap(base)
            | ExprKind::ToAny(base)
            | ExprKind::Convert { operand: base, .. }
            | ExprKind::Print { operand: base, .. }
            | ExprKind::Dbg { operand: base, .. }
            | ExprKind::Len(base)
            | ExprKind::Chars(base)
            | ExprKind::Bytes(base)
            | ExprKind::ToBytes { value: base, .. }
            | ExprKind::FromBytes { bytes: base, .. }
            | ExprKind::Words(base)
            | ExprKind::Lines(base)
            | ExprKind::FromChars(base)
            | ExprKind::Unary { operand: base, .. } => {
                self.prepass_expr(base, state);
            }
            ExprKind::Panic(msg) => {
                self.prepass_expr(msg, state);
                state.set_diverged(true);
            }
            ExprKind::Assert { kind, message, .. } => {
                match kind {
                    tir::AssertKind::Bool(cond) => self.prepass_expr(cond, state),
                    tir::AssertKind::Compare { lhs, rhs, .. } => {
                        self.prepass_expr(lhs, state);
                        self.prepass_expr(rhs, state);
                    }
                }
                if let Some(msg) = message {
                    self.prepass_branch(
                        |this, s| {
                            this.prepass_expr(msg, s);
                            s.set_diverged(true);
                        },
                        |_, _| {},
                        state,
                    );
                }
            }
            ExprKind::Index { base, index }
            | ExprKind::ArrayFill {
                value: base,
                len: index,
            }
            | ExprKind::Concat {
                lhs: base,
                rhs: index,
            }
            | ExprKind::Equal {
                lhs: base,
                rhs: index,
                ..
            } => {
                self.prepass_expr(base, state);
                self.prepass_expr(index, state);
            }
            ExprKind::Binary { op, lhs, rhs, .. } => {
                self.prepass_expr(lhs, state);
                if matches!(op, tir::BinaryOp::And | tir::BinaryOp::Or) {
                    self.prepass_branch(|this, s| this.prepass_expr(rhs, s), |_, _| {}, state);
                } else {
                    self.prepass_expr(rhs, state);
                }
            }
            ExprKind::Slice {
                base, start, end, ..
            } => {
                self.prepass_expr(base, state);
                if let Some(s) = start {
                    self.prepass_expr(s, state);
                }
                if let Some(e) = end {
                    self.prepass_expr(e, state);
                }
            }
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                self.prepass_if(clauses, then_block, else_block.as_deref(), state);
            }
            ExprKind::IfSome {
                bind,
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                self.prepass_expr(scrutinee, state);
                let else_ref = else_block.as_ref();
                self.prepass_branch(
                    |this, s| {
                        this.prepass_block_in(then_block, s);
                        s.clear_root(*bind);
                    },
                    |this, s| {
                        if let Some(eb) = else_ref {
                            this.prepass_block_in(eb, s);
                        }
                    },
                    state,
                );
            }
            ExprKind::Is { scrutinee, .. } => {
                self.prepass_expr(scrutinee, state);
            }
            ExprKind::Match {
                scrutinee, arms, ..
            } => {
                self.prepass_expr(scrutinee, state);
                let base_mark = state.trail.len();
                let mut surviving = Vec::new();
                let mut guard_first: FxHashMap<u32, (usize, MoveOrigin)> = FxHashMap::default();
                for arm in arms {
                    let arm_mark = state.trail.len();
                    let mut g_emptied = Vec::new();
                    if let Some(guard) = &arm.guard {
                        self.prepass_expr(guard, state);
                        g_emptied = state.collect_gen_since(arm_mark);
                        if state.diverged {
                            state.rollback(arm_mark);
                            let b = surviving.len();
                            for (node, o) in g_emptied {
                                state.set_gen_raw(node, Some(o.as_branch()), true);
                                guard_first.entry(node).or_insert((b, o));
                            }
                            break;
                        }
                    }
                    let arm_idx = surviving.len();
                    self.prepass_block_in(&arm.body, state);
                    for &b in &arm.bindings {
                        state.clear_root(b);
                    }
                    if !state.diverged {
                        surviving.push(state.snapshot_changes(arm_mark));
                    }
                    // Roll back guard refills and body; keep only guard moves for later arms.
                    state.rollback(arm_mark);
                    for (node, o) in g_emptied {
                        state.set_gen_raw(node, Some(o.as_branch()), true);
                        guard_first.entry(node).or_insert((arm_idx, o));
                    }
                }
                state.rollback(base_mark);
                let k = surviving.len();
                if k == 0 {
                    state.set_diverged(true);
                } else {
                    let mut common_fill = surviving[0].1.clone();
                    for (_, f, _) in &surviving[1..] {
                        tick();
                        common_fill.retain(|node| f.contains(node));
                    }
                    let mut clear_counts: FxHashMap<u32, usize> = FxHashMap::default();
                    let mut guard_fill_counts: FxHashMap<u32, usize> = FxHashMap::default();
                    let mut emptied_out: Vec<(u32, MoveOrigin)> = Vec::new();
                    for (idx, (g, _, _)) in surviving.iter().enumerate() {
                        for (&node, &v) in g {
                            tick();
                            match v {
                                None => {
                                    *clear_counts.entry(node).or_insert(0) += 1;
                                    if let Some(&(b, _)) = guard_first.get(&node)
                                        && idx >= b
                                    {
                                        *guard_fill_counts.entry(node).or_insert(0) += 1;
                                    }
                                }
                                Some(o) => emptied_out.push((node, o.as_branch())),
                            }
                        }
                    }
                    for node in common_fill {
                        tick();
                        state.clear_gen_subtree(node);
                        state.set_fill_raw(node, state.current_loop_id, true);
                    }
                    for (node, cnt) in clear_counts {
                        tick();
                        if cnt == k {
                            state.set_gen_raw(node, None, true);
                        }
                    }
                    for (node, (b, o)) in guard_first {
                        let filled = guard_fill_counts.get(&node).copied().unwrap_or(0);
                        if filled < k - b {
                            state.set_gen_raw(node, Some(o.as_branch()), true);
                        }
                    }
                    for (node, o) in emptied_out {
                        state.set_gen_raw(node, Some(o), true);
                    }
                }
            }
            ExprKind::Loop { body, .. } => {
                let key = std::ptr::from_ref(expr) as usize;
                self.prepass_loop(key, body, None, false, state);
            }
            ExprKind::Break { depth, value } => {
                if let Some(val) = value {
                    self.prepass_expr(val, state);
                }
                if let Some(frame) = self.pre_loops.last_mut() {
                    if *depth == 0 {
                        frame.break_target.record_jump(state);
                    } else {
                        let entry_hist = frame.entry_hist;
                        let loop_id = frame.loop_id;
                        frame
                            .escaped
                            .entry((*depth, true))
                            .or_insert_with(|| PreJumpTarget::new(entry_hist, loop_id))
                            .record_jump(state);
                    }
                }
                state.set_diverged(true);
            }
            ExprKind::Continue { depth } => {
                if let Some(frame) = self.pre_loops.last_mut() {
                    if *depth == 0 {
                        frame.continue_target.record_jump(state);
                    } else {
                        let entry_hist = frame.entry_hist;
                        let loop_id = frame.loop_id;
                        frame
                            .escaped
                            .entry((*depth, false))
                            .or_insert_with(|| PreJumpTarget::new(entry_hist, loop_id))
                            .record_jump(state);
                    }
                }
                state.set_diverged(true);
            }
            ExprKind::Return(val) => {
                if let Some(v) = val {
                    self.prepass_expr(v, state);
                }
                state.set_diverged(true);
            }
            ExprKind::Block(block) => self.prepass_block_in(block, state),
            ExprKind::Pop { place, .. } => self.prepass_place_ops(place, state),
            ExprKind::MutCall {
                call,
                muts,
                back,
                safe,
                ..
            } => {
                if let Some(s) = safe {
                    self.prepass_place_ops(&s.place, state);
                    self.prepass_branch(
                        |this, st| {
                            this.prepass_block_in(&s.lets, st);
                            this.prepass_mut_call_args(call, muts, st);
                            this.prepass_block_in(back, st);
                        },
                        |_, _| {},
                        state,
                    );
                } else {
                    self.prepass_mut_call_args(call, muts, state);
                    self.prepass_block_in(back, state);
                }
            }
        });
    }

    fn prepass_mut_call_args(&mut self, call: &Expr, muts: &[tir::MutArg], state: &mut PreState) {
        let temp_set: FxHashMap<LocalId, &tir::MutArg> = muts.iter().map(|m| (m.temp, m)).collect();
        let (callee_expr, args, defer_move_self) =
            if let ExprKind::Call { func, args, .. } = &call.kind {
                let defer = self
                    .checker
                    .signatures
                    .get(func.0)
                    .is_some_and(|sig| sig.self_mode.is_move())
                    && !args.is_empty()
                    && Self::extract_field_path(&args[0]).is_some();
                (None, args.as_slice(), defer)
            } else if let ExprKind::CallValue { callee, args, .. } = &call.kind {
                (Some(callee.as_ref()), args.as_slice(), false)
            } else if let ExprKind::InterfaceCall { args, .. } | ExprKind::DynCall { args, .. } =
                &call.kind
            {
                (None, args.as_slice(), false)
            } else {
                for m in muts {
                    for stmt in &m.setup {
                        self.prepass_stmt(stmt, state);
                    }
                }
                self.prepass_expr(call, state);
                return;
            };
        if let Some(callee) = callee_expr {
            self.prepass_expr(callee, state);
        }
        for (i, arg) in args.iter().enumerate() {
            if defer_move_self && i == 0 {
                continue;
            }
            if let ExprKind::Local(id) = arg.kind
                && let Some(m) = temp_set.get(&id)
            {
                for stmt in &m.setup {
                    self.prepass_stmt(stmt, state);
                }
                continue;
            }
            self.prepass_expr(arg, state);
        }
        if defer_move_self {
            self.prepass_expr(&args[0], state);
            if self.is_move_only(args[0].ty)
                && let Some(fp) = Self::extract_field_path(&args[0])
            {
                state.set_gen(
                    &fp,
                    MoveOrigin {
                        span: call.span,
                        kind: MoveOriginKind::Direct,
                        moved_node: NO_NODE,
                    },
                );
            }
        }
    }

    // =========================================================================
    // Main forward walk
    // =========================================================================

    fn walk_block(&mut self, block: &Block, tail_demand: Demand) {
        let held_mark = self.active_let_else_held.len();
        for stmt in &block.stmts {
            if self.diverged {
                break;
            }
            self.walk_stmt(stmt);
        }
        if !self.diverged
            && let Some(val) = &block.value
        {
            self.walk_expr(val, tail_demand);
        }
        while self.active_let_else_held.len() > held_mark {
            let g = self
                .active_let_else_held
                .pop()
                .expect("held mark should be <= len");
            self.held.pop(g.node, g.entry_id);
        }
    }

    fn walk_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { local, init } => {
                if let Some(&item_name) = self.for_iter_sources.get(local)
                    && !matches!(init.kind, ExprKind::Move { .. })
                    && self.is_move_only(init.ty)
                {
                    self.walk_for_move_only_iter(init, item_name);
                } else {
                    self.walk_expr(init, Demand::Own);
                }
                // Reassigning/declaring clears any prior empty state on this local id.
                let node = self.empty.get_root(*local);
                self.empty.clear_subtree(node);
                if self.func.locals[local.0].name.is_none() {
                    self.roles[local.0] = LocalRole::SyntheticTemp;
                }
            }
            Stmt::Assign {
                place, value, span, ..
            } => {
                // Evaluate place index operands first (before value).
                self.walk_place_operands(place);
                let (root, steps, has_some) = self.extract_place_access(place);
                // Evaluate RHS in Own demand.
                self.walk_expr(value, Demand::Own);
                // Check overlap against active read bindings.
                self.check_held_overlap(root, &steps, *span, false);
                let fields = Self::truncated_fields(&steps);
                if !has_some && steps.iter().all(|s| matches!(s, SlotStep::Field(_))) {
                    // Whole empty path can be reassigned; only a strictly shorter empty prefix
                    // is E0184.
                    if let Some(origin) = self.empty.check_prefix_empty(root, &fields) {
                        self.emit_use_after_move(
                            root,
                            &fields,
                            *span,
                            origin,
                            EmptyReason::PrefixEmpty,
                        );
                    } else {
                        let node = self.empty.lookup(root, &fields);
                        self.empty.clear_subtree(node);
                    }
                } else if let Some((origin, reason)) = self.empty.check_empty(root, &fields) {
                    self.emit_use_after_move(root, &fields, *span, origin, reason);
                }
            }
            Stmt::Append { place, value, .. }
            | Stmt::Push { place, value, .. }
            | Stmt::Compound { place, value, .. } => {
                let demand = if matches!(stmt, Stmt::Push { .. }) {
                    Demand::Own
                } else {
                    Demand::Read
                };
                self.walk_place_operands(place);
                let span = match stmt {
                    Stmt::Push { span, .. } | Stmt::Compound { span, .. } => *span,
                    Stmt::Append { .. }
                    | Stmt::Let { .. }
                    | Stmt::Assign { .. }
                    | Stmt::LetElse { .. }
                    | Stmt::ForArray { .. }
                    | Stmt::ForIter { .. }
                    | Stmt::Expr(_) => value.span,
                };
                let (root, steps, _) = self.extract_place_access(place);
                self.walk_expr(value, demand);
                self.check_held_overlap(root, &steps, span, false);
                let fields = Self::truncated_fields(&steps);
                if let Some((origin, reason)) = self.empty.check_empty(root, &fields) {
                    self.emit_use_after_move(root, &fields, span, origin, reason);
                }
            }
            Stmt::LetElse {
                scrutinee,
                test,
                else_block,
                ..
            } => {
                self.walk_let_else(scrutinee, test, else_block);
            }
            Stmt::ForArray {
                item,
                iterable,
                body,
                span,
                ..
            } => {
                self.walk_for_array(*item, iterable, body, *span, stmt);
            }
            Stmt::ForIter {
                item,
                iterable,
                body,
                span,
                ..
            } => {
                self.walk_for_loop(*item, iterable, body, *span, stmt, false);
            }
            Stmt::Expr(e) => {
                self.walk_expr(e, Demand::Discard);
            }
        }
    }

    fn walk_place_operands(&mut self, place: &Place) {
        match place {
            Place::Local(_) => {}
            Place::StructField { base, .. } | Place::Some(base) => self.walk_place_operands(base),
            Place::Index { base, index } => {
                self.walk_place_operands(base);
                self.walk_expr(index, Demand::Read);
            }
        }
    }

    fn walk_let_else(&mut self, scrutinee: &Expr, test: &LetElseTest, else_block: &Block) {
        let is_mut_move_only = matches!(
            test,
            LetElseTest::Some { bind }
                if self.func.locals[bind.0].mutable
                    && self.is_move_only(self.func.locals[bind.0].ty)
        );
        let is_move = matches!(scrutinee.kind, ExprKind::Move { .. });
        let scrut_access = if is_move || is_mut_move_only {
            None
        } else {
            self.extract_access_path(scrutinee)
        };
        let is_temp_part = !is_move
            && !is_mut_move_only
            && scrut_access.is_none()
            && matches!(
                scrutinee.kind,
                ExprKind::StructField { .. } | ExprKind::Index { .. }
            );

        self.walk_expr(
            scrutinee,
            if is_mut_move_only {
                Demand::Own
            } else {
                Demand::Read
            },
        );

        let bindings: Vec<LocalId> = match test {
            LetElseTest::Some { bind } => vec![*bind],
            LetElseTest::Match { bindings, .. } => bindings.clone(),
        };
        for &b in &bindings {
            let bind_root = self.empty.get_root(b);
            self.empty.clear_subtree(bind_root);
        }

        // Check `else_block` on a branch (it must diverge).
        let mark = self.empty.trail.len();
        self.walk_block(else_block, Demand::Discard);
        self.empty.rollback(mark);
        self.diverged = false;

        let is_move_only_bind = bindings
            .iter()
            .any(|b| self.is_move_only(self.func.locals[b.0].ty));

        if is_temp_part && is_move_only_bind {
            for &b in &bindings {
                if self.is_move_only(self.func.locals[b.0].ty) {
                    self.checker.error(DiagnosticKind::CannotMove {
                        name: self.local_name(b),
                        at: scrutinee.span,
                        cause: CannotMoveCause::TemporaryPart,
                    });
                }
            }
        }

        if let Some((root, steps)) = scrut_access.filter(|_| !is_move) {
            let fields = Self::truncated_fields(&steps);
            let scrut_text = self.source_text(scrutinee.span);
            let scrut_move_only = self.is_move_only(scrutinee.ty);
            let fix_target =
                self.make_scrutinee_fix(root, &steps, &fields, scrutinee.span, is_move_only_bind);
            for b in bindings {
                let b_ty = self.func.locals[b.0].ty;
                if self.is_move_only(b_ty) || (scrut_move_only && self.may_be_counted(b_ty)) {
                    let (node, entry_id) = self.held.push(
                        root,
                        &fields,
                        scrutinee.span,
                        OverlapEarlier::ReadBinding {
                            binding: self.local_name(b),
                        },
                    );
                    self.active_let_else_held
                        .push(ActiveReadGuard { node, entry_id });
                }
                self.roles[b.0] = LocalRole::ReadBinding {
                    scrutinee: scrut_text.clone(),
                    is_for: false,
                    is_guard: false,
                    is_safe_access: false,
                    fix_target: fix_target.clone(),
                };
            }
        } else {
            for b in bindings {
                self.roles[b.0] = LocalRole::OwnedBinding;
            }
        }
    }

    fn walk_for_array(
        &mut self,
        item: LocalId,
        iterable: &Expr,
        body: &Block,
        span: Span,
        stmt: &Stmt,
    ) {
        if let ExprKind::Move { operand } = &iterable.kind {
            let place = self
                .extract_access_path(operand)
                .map(|_| self.source_text(operand.span));
            self.checker.error(DiagnosticKind::CannotMove {
                name: self.local_name(item),
                at: iterable.span,
                cause: CannotMoveCause::ForIterable { place },
            });
            return;
        }
        self.walk_for_loop(item, iterable, body, span, stmt, true);
    }

    fn walk_for_loop(
        &mut self,
        item: LocalId,
        iterable: &Expr,
        body: &Block,
        span: Span,
        stmt: &Stmt,
        is_array: bool,
    ) {
        let iter_access = if is_array {
            self.extract_access_path(iterable)
        } else {
            None
        };
        self.walk_expr(iterable, Demand::Read);
        let key = std::ptr::from_ref(stmt) as usize;
        self.apply_loop_summary(key);
        let item_root = self.empty.get_root(item);
        if item_root != NO_NODE {
            self.empty.clear_subtree(item_root);
        }
        let item_ty = self.func.locals[item.0].ty;
        let held = if is_array
            && self.is_move_only(item_ty)
            && let Some((root, ref steps)) = iter_access
        {
            let fields = Self::truncated_fields(steps);
            Some(self.held.push(
                root,
                &fields,
                span,
                OverlapEarlier::ReadBinding {
                    binding: self.local_name(item),
                },
            ))
        } else {
            None
        };
        self.roles[item.0] = if is_array {
            LocalRole::ReadBinding {
                scrutinee: self.source_text(iterable.span),
                is_for: true,
                is_guard: false,
                is_safe_access: false,
                fix_target: None,
            }
        } else {
            LocalRole::OwnedBinding
        };
        self.loop_depth += 1;
        let entry_hist = self.empty.history.len();
        let target = JumpTarget::new(entry_hist);
        self.loops.push(LoopCtx {
            break_target: target,
            min_escaped_target: usize::MAX,
        });
        let mark = self.empty.trail.len();
        self.walk_block(body, Demand::Discard);
        let ctx = self.loops.pop().expect("loop ctx should match push");
        self.empty.rollback(mark);
        if ctx.min_escaped_target >= self.loops.len() {
            self.empty.history.truncate(entry_hist);
        } else {
            let parent = self
                .loops
                .last_mut()
                .expect("escaped target below loops.len() should have a parent loop");
            parent.min_escaped_target = parent.min_escaped_target.min(ctx.min_escaped_target);
        }
        self.diverged = false;
        // Zero-iteration fallthrough never runs a `break` refill: only union break empties.
        for (&node, &origin) in &ctx.break_target.emptied {
            if self.empty.nodes[node as usize].empty.is_none() {
                self.empty.set_empty_raw(node, Some(origin));
            }
        }
        self.loop_depth -= 1;
        if let Some((node, entry_id)) = held {
            self.held.pop(node, entry_id);
        }
    }

    fn apply_loop_summary(&mut self, key: usize) {
        let summary = self
            .loop_summaries
            .remove(&key)
            .expect("prepass should record every loop summary before walking");
        for (fp, origin) in summary.may_empty {
            tick();
            let node = self.empty.intern(fp.root, &fp.fields);
            if self.empty.nodes[node as usize].empty.is_none() {
                self.empty.mark_empty_node(
                    node,
                    MoveOrigin {
                        moved_node: node,
                        ..origin.as_loop()
                    },
                );
            }
        }
    }

    fn make_scrutinee_fix(
        &self,
        root: LocalId,
        steps: &[SlotStep],
        fields: &[u32],
        scrut_span: Span,
        is_move_only: bool,
    ) -> Option<ReadBindingFix> {
        if !is_move_only {
            return None;
        }
        if !self.can_give_up(root) || self.is_mut_param(root) {
            return None;
        }
        // Array elements cannot be moved out, so never suggest `move opts[0]`.
        if steps.iter().copied().any(SlotStep::is_index) {
            return None;
        }
        Some(ReadBindingFix {
            root,
            fields: fields.to_vec(),
            scrut_span,
            in_loop: self.loop_depth > 0,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one match arm per tir::ExprKind for the forward move check"
    )]
    fn walk_expr(&mut self, expr: &Expr, demand: Demand) {
        if self.diverged {
            return;
        }
        tick();
        ensure_stack(|| match &expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::FuncRef { .. }
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_) => {}
            ExprKind::Closure { captures, .. } => {
                for cap in captures {
                    let read = Expr::new(
                        ExprKind::Local(cap.local),
                        self.func.locals[cap.local.0].ty,
                        cap.span,
                    );
                    self.walk_place_expr(&read, cap.local, &[], Demand::Read);
                }
            }
            ExprKind::Local(id) => {
                self.walk_place_expr(expr, *id, &[], demand);
            }
            ExprKind::StructField { base, index: _ } => {
                if let Some(fp) = Self::extract_field_path(expr) {
                    self.walk_place_expr(expr, fp.root, &fp.fields, demand);
                } else {
                    // Field of a temporary or array element.
                    self.walk_expr(base, Demand::Read);
                    if matches!(demand, Demand::Own | Demand::OwnPostfix | Demand::Return)
                        && self.is_move_only(expr.ty)
                    {
                        let name = self.source_text(expr.span);
                        let cause = self.non_movable_cause(expr);
                        self.checker.error(DiagnosticKind::CannotMove {
                            name,
                            at: expr.span,
                            cause,
                        });
                    }
                }
            }
            ExprKind::Index { base, index } => {
                self.push_call_frame();
                self.walk_expr(base, Demand::Read);
                self.push_call_held(base);
                self.walk_expr(index, Demand::Read);
                self.pop_call_frame();
                if matches!(demand, Demand::Own | Demand::OwnPostfix | Demand::Return)
                    && self.is_move_only(expr.ty)
                {
                    let name = self.source_text(expr.span);
                    let cause = self.non_movable_cause(expr);
                    self.checker.error(DiagnosticKind::CannotMove {
                        name,
                        at: expr.span,
                        cause,
                    });
                }
            }
            ExprKind::Move { operand } => {
                self.walk_move_expr(expr.span, operand);
            }
            ExprKind::Call { func, args, .. } => {
                self.walk_call(*func, args, expr.span);
            }
            ExprKind::CallValue { callee, args, .. } => {
                let modes = Self::fn_param_modes(callee.ty);
                self.push_call_frame();
                self.walk_expr(callee, Demand::Read);
                self.push_call_held(callee);
                for (i, arg) in args.iter().enumerate() {
                    let mode = modes.get(i).copied().unwrap_or(ParamMode::Plain);
                    let demand = if mode == ParamMode::Move && self.is_move_only(arg.ty) {
                        Demand::Own
                    } else {
                        Demand::Read
                    };
                    self.walk_expr(arg, demand);
                    if mode == ParamMode::Plain {
                        self.push_call_held(arg);
                    }
                }
                self.pop_call_frame();
            }
            ExprKind::InterfaceCall {
                interface,
                method,
                args,
                ..
            } => {
                let req = &self.checker.interfaces[interface.0].requirements[*method as usize];
                let modes: Vec<ParamMode> = std::iter::once(if req.self_mut.is_some() {
                    ParamMode::Mut
                } else {
                    ParamMode::Plain
                })
                .chain(req.modes.iter().copied())
                .collect();
                self.walk_call_with_modes(args, &modes, None, expr.span);
            }
            ExprKind::DynCall {
                interface,
                method,
                args,
                ..
            } => {
                let req = &self.checker.interfaces[interface.0].requirements[*method as usize];
                let modes: Vec<ParamMode> = std::iter::once(ParamMode::Plain)
                    .chain(req.modes.iter().copied())
                    .collect();
                self.walk_call_with_modes(args, &modes, None, expr.span);
            }
            ExprKind::Variant { args, .. }
            | ExprKind::Struct { args, .. }
            | ExprKind::ArrayLit(args) => {
                self.push_call_frame();
                for arg in args {
                    self.walk_expr(arg, Demand::Own);
                }
                self.pop_call_frame();
            }
            ExprKind::Convert { operand: base, .. }
            | ExprKind::Print { operand: base, .. }
            | ExprKind::Dbg { operand: base, .. }
            | ExprKind::Len(base)
            | ExprKind::Chars(base)
            | ExprKind::Bytes(base)
            | ExprKind::ToBytes { value: base, .. }
            | ExprKind::FromBytes { bytes: base, .. }
            | ExprKind::Words(base)
            | ExprKind::Lines(base)
            | ExprKind::FromChars(base)
            | ExprKind::Unary { operand: base, .. } => {
                self.walk_expr(base, Demand::Read);
            }
            ExprKind::File { args, .. } => {
                for arg in args {
                    self.walk_expr(arg, Demand::Read);
                }
            }
            ExprKind::Wrap(inner) => {
                let inner_demand = if demand == Demand::Return {
                    Demand::Return
                } else {
                    Demand::Own
                };
                self.walk_expr(inner, inner_demand);
            }
            ExprKind::ToAny(inner) => {
                self.walk_expr(inner, demand);
            }
            ExprKind::Panic(msg) => {
                self.walk_expr(msg, Demand::Read);
                self.diverged = true;
            }
            ExprKind::Assert { kind, message, .. } => {
                match kind {
                    tir::AssertKind::Bool(cond) => self.walk_expr(cond, Demand::Read),
                    tir::AssertKind::Compare { lhs, rhs, .. } => {
                        self.push_call_frame();
                        self.walk_expr(lhs, Demand::Read);
                        self.push_call_held(lhs);
                        self.walk_expr(rhs, Demand::Read);
                        self.pop_call_frame();
                    }
                }
                if let Some(msg) = message {
                    self.walk_branch(
                        |this| {
                            this.walk_expr(msg, Demand::Read);
                            this.diverged = true;
                        },
                        |_| {},
                    );
                }
            }
            ExprKind::ArrayFill { value, len } => {
                let demand = if self.is_move_only(value.ty) {
                    Demand::Read
                } else {
                    Demand::Own
                };
                self.walk_expr(value, demand);
                self.walk_expr(len, Demand::Read);
            }
            ExprKind::Concat { lhs, rhs } | ExprKind::Equal { lhs, rhs, .. } => {
                self.push_call_frame();
                self.walk_expr(lhs, Demand::Read);
                self.push_call_held(lhs);
                self.walk_expr(rhs, Demand::Read);
                self.pop_call_frame();
            }
            ExprKind::Compare { operands, .. }
            | ExprKind::Math { operands, .. }
            | ExprKind::Interpolate {
                parts: operands, ..
            } => {
                self.push_call_frame();
                for op in operands {
                    self.walk_expr(op, Demand::Read);
                    self.push_call_held(op);
                }
                self.pop_call_frame();
            }
            ExprKind::Binary { op, lhs, rhs, .. } => {
                if matches!(op, tir::BinaryOp::And | tir::BinaryOp::Or) {
                    self.walk_expr(lhs, Demand::Read);
                    self.walk_branch(|this| this.walk_expr(rhs, Demand::Read), |_| {});
                } else {
                    self.walk_expr(lhs, Demand::Read);
                    self.walk_expr(rhs, Demand::Read);
                }
            }
            ExprKind::Slice {
                base, start, end, ..
            } => {
                self.push_call_frame();
                self.walk_expr(base, Demand::Read);
                self.push_call_held(base);
                if let Some(s) = start {
                    self.walk_expr(s, Demand::Read);
                }
                if let Some(e) = end {
                    self.walk_expr(e, Demand::Read);
                }
                self.pop_call_frame();
            }
            ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                self.walk_if(
                    clauses,
                    then_block,
                    else_block.as_deref(),
                    demand,
                    expr.ty,
                    expr.span,
                );
            }
            ExprKind::IfSome {
                origin,
                bind,
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                self.walk_if_some(
                    **origin,
                    *bind,
                    scrutinee,
                    then_block,
                    else_block.as_deref(),
                    demand,
                    expr.ty,
                    expr.span,
                );
            }
            ExprKind::Match {
                scrutinee,
                arms,
                cover,
                ..
            } => {
                if self.checker.body.memos.try_matches.contains(&expr.span) {
                    self.walk_try(scrutinee, arms, expr.span);
                } else if cover
                    .as_deref()
                    .is_some_and(|c| c.origin == tir::CoverOrigin::Coalesce)
                    && let [ok_arm, err_arm] = arms.as_slice()
                    && let [bind] = ok_arm.bindings.as_slice()
                {
                    self.walk_result_coalesce(scrutinee, *bind, &err_arm.body);
                } else {
                    self.walk_match(scrutinee, arms, value_branch_demand(demand, expr.ty));
                }
            }
            ExprKind::Is { scrutinee, .. } => {
                self.walk_expr(scrutinee, Demand::Read);
            }
            ExprKind::Loop { body, .. } => {
                self.walk_loop(expr, body);
            }
            ExprKind::Break { depth, value } => {
                if let Some(val) = value {
                    self.walk_expr(val, Demand::Own);
                }
                if let Some(idx) = self.loops.len().checked_sub(1 + depth) {
                    let target = &mut self.loops[idx].break_target;
                    target.record_jump(&self.empty);
                    if *depth > 0
                        && let Some(top) = self.loops.last_mut()
                    {
                        top.min_escaped_target = top.min_escaped_target.min(idx);
                    }
                }
                self.diverged = true;
            }
            ExprKind::Continue { depth: _ } => {
                // `continue` contributions to loop heads were captured by the pre-pass.
                self.diverged = true;
            }
            ExprKind::Return(val) => {
                if let Some(v) = val {
                    if self.checker.body.memos.fail_returns.contains(&expr.span)
                        && let ExprKind::Variant { args, .. } = &v.kind
                        && let [arg] = args.as_slice()
                    {
                        self.walk_expr(arg, Demand::Return);
                    } else {
                        self.walk_expr(v, Demand::Return);
                    }
                }
                self.check_mut_param_exits(expr.span);
                self.diverged = true;
            }
            ExprKind::Block(block) => {
                let is_spill_block = !block.stmts.is_empty()
                    && block.stmts.iter().all(|s| {
                        matches!(
                            s,
                            Stmt::Let { local, .. }
                                if self.func.locals.get(local.0).is_some_and(|l| l.name.is_none())
                        )
                    })
                    && block.value.as_ref().is_some_and(|v| v.span == expr.span);
                let inner_demand = if is_spill_block {
                    demand
                } else {
                    value_branch_demand(demand, expr.ty)
                };
                self.walk_block(block, inner_demand);
            }
            ExprKind::Pop { place, span } => {
                self.walk_place_operands(place);
                let (root, ref steps, _) = self.extract_place_access(place);
                self.check_held_overlap(root, steps, *span, false);
                let fields = Self::truncated_fields(steps);
                if let Some((origin, reason)) = self.empty.check_empty(root, &fields) {
                    self.emit_use_after_move(root, &fields, *span, origin, reason);
                }
            }
            ExprKind::MutCall {
                call, muts, safe, ..
            } => {
                self.walk_mut_call(call, muts, safe.as_deref(), expr.span);
            }
        });
    }

    fn consume_move(&mut self, root: LocalId, fields: &[u32], check_span: Span, mark_span: Span) {
        let steps: Vec<SlotStep> = fields.iter().map(|&f| SlotStep::Field(f)).collect();
        // Rule 2: moving conflicts with any held read (move-only or counted copyable).
        self.check_held_overlap(root, &steps, check_span, true);
        self.empty
            .mark_empty(root, fields, mark_span, MoveOriginKind::Direct);
    }

    fn walk_place_expr(&mut self, expr: &Expr, root: LocalId, fields: &[u32], demand: Demand) {
        if let Some((origin, reason)) = self.empty.check_empty(root, fields) {
            self.emit_use_after_move(root, fields, expr.span, origin, reason);
            return;
        }
        if !matches!(demand, Demand::Own | Demand::OwnPostfix | Demand::Return)
            || !self.is_move_only(expr.ty)
        {
            return;
        }
        // Compiler-synthesized hidden/spilled temps own their value and transfer once cleanly.
        if matches!(demand, Demand::Own | Demand::OwnPostfix)
            && fields.is_empty()
            && matches!(self.roles.get(root.0), Some(LocalRole::SyntheticTemp))
        {
            self.empty
                .mark_empty(root, fields, expr.span, MoveOriginKind::Direct);
            return;
        }
        // In `return` or tail position, a bare local or `move` param needs no `move` mark.
        if demand == Demand::Return
            && fields.is_empty()
            && matches!(
                self.roles.get(root.0),
                Some(
                    LocalRole::Local
                        | LocalRole::MoveParam
                        | LocalRole::OwnedBinding
                        | LocalRole::SyntheticTemp
                )
            )
        {
            self.consume_move(root, fields, expr.span, expr.span);
            return;
        }
        if !self.can_give_up(root) {
            let name = self.format_path(root, fields);
            let cause = self.role_cannot_move_cause(root, expr.ty);
            self.checker.error(DiagnosticKind::CannotMove {
                name,
                at: expr.span,
                cause,
            });
            return;
        }
        let mut_param = self.is_mut_param(root);
        let safe_fix = !mut_param
            && !self.overlaps_any_held(root, fields)
            && !self.is_used_later(root, fields, expr.span);
        self.checker.error(DiagnosticKind::MoveRequired {
            name: self.format_path(root, fields),
            at: expr.span,
            mut_param,
            safe_fix,
            paren: demand == Demand::OwnPostfix,
            for_loop: None,
        });
    }

    fn walk_for_move_only_iter(&mut self, init: &Expr, item_name: Symbol) {
        let Some(fp) = Self::extract_field_path(init) else {
            self.walk_expr(init, Demand::Own);
            return;
        };
        if let Some((origin, reason)) = self.empty.check_empty(fp.root, &fp.fields) {
            self.emit_use_after_move(fp.root, &fp.fields, init.span, origin, reason);
            return;
        }
        if !self.can_give_up(fp.root) {
            let name = self.format_path(fp.root, &fp.fields);
            let cause = self.role_cannot_move_cause(fp.root, init.ty);
            self.checker.error(DiagnosticKind::CannotMove {
                name,
                at: init.span,
                cause,
            });
            return;
        }
        let mut_param = self.is_mut_param(fp.root);
        let is_mut_local = self.func.locals[fp.root.0].mutable;
        self.checker.error(DiagnosticKind::MoveRequired {
            name: self.format_path(fp.root, &fp.fields),
            at: init.span,
            mut_param,
            safe_fix: false,
            paren: false,
            for_loop: Some(ForMoveHelp {
                item: item_name.to_string(),
                is_mut_local,
            }),
        });
    }

    fn walk_move_expr(&mut self, move_span: Span, operand: &Expr) {
        let Some(fp) = Self::extract_field_path(operand) else {
            if let ExprKind::IfSome { origin, .. } = &operand.kind
                && matches!(**origin, IfSomeOrigin::SafeAccess { .. })
                && self.is_move_only(operand.ty)
            {
                if self.reported_safe_access.insert(operand.span) {
                    let name = self.source_text(operand.span);
                    let cause = self.non_movable_cause(operand);
                    self.checker.error(DiagnosticKind::CannotMove {
                        name,
                        at: operand.span,
                        cause,
                    });
                }
                return;
            }
            self.walk_expr(operand, Demand::Read);
            let cause = if matches!(&operand.kind, ExprKind::Index { .. }) {
                self.non_movable_cause(operand)
            } else {
                CannotMoveCause::Temporary
            };
            self.checker.error(DiagnosticKind::CannotMove {
                name: self.source_text(operand.span),
                at: operand.span,
                cause,
            });
            return;
        };
        if let Some((origin, reason)) = self.empty.check_empty(fp.root, &fp.fields) {
            self.emit_use_after_move(fp.root, &fp.fields, operand.span, origin, reason);
            return;
        }
        if !self.can_give_up(fp.root) {
            let name = self.format_path(fp.root, &fp.fields);
            let cause = self.role_cannot_move_cause(fp.root, operand.ty);
            self.checker.error(DiagnosticKind::CannotMove {
                name,
                at: operand.span,
                cause,
            });
            return;
        }
        self.consume_move(fp.root, &fp.fields, move_span, move_span);
    }

    fn role_cannot_move_cause(&mut self, root: LocalId, ty: Type) -> CannotMoveCause {
        match self.roles.get(root.0).cloned() {
            Some(LocalRole::PlainParam) => CannotMoveCause::PlainParam {
                ty: self.checker.type_name(ty),
            },
            Some(LocalRole::PlainSelf) => CannotMoveCause::PlainSelf,
            Some(LocalRole::ReadBinding { is_guard: true, .. }) => CannotMoveCause::GuardBinding,
            Some(LocalRole::ReadBinding { is_for: true, .. }) => CannotMoveCause::ForBinding,
            Some(LocalRole::ReadBinding {
                scrutinee,
                fix_target,
                ..
            }) => {
                let (fix_at, fix_scrutinee) = if let Some(fix) = fix_target {
                    let used_later =
                        fix.in_loop || self.is_used_later(fix.root, &fix.fields, fix.scrut_span);
                    if used_later {
                        (None, true)
                    } else {
                        (Some(fix.scrut_span), true)
                    }
                } else {
                    (None, false)
                };
                CannotMoveCause::ReadBinding {
                    scrutinee,
                    fix_at,
                    fix_scrutinee,
                }
            }
            _ => CannotMoveCause::Temporary,
        }
    }

    fn non_movable_cause(&self, e: &Expr) -> CannotMoveCause {
        if let ExprKind::Index { base, index } = &e.kind {
            CannotMoveCause::Element {
                array: self.source_text(base.span),
                index: self.source_text(index.span),
            }
        } else if matches!(&e.kind, ExprKind::StructField { .. }) {
            CannotMoveCause::TemporaryPart
        } else if let ExprKind::IfSome { origin, .. } = &e.kind
            && let IfSomeOrigin::SafeAccess { source } = **origin
        {
            let text = self.source_text(e.span);
            let field = text
                .rsplit("?.")
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("field")
                .to_string();
            CannotMoveCause::SafeAccessField {
                root: self.source_text(source),
                field,
            }
        } else {
            CannotMoveCause::Temporary
        }
    }

    fn is_move_self_call(&self, func: FuncId) -> bool {
        self.checker
            .signatures
            .get(func.0)
            .is_some_and(|sig| sig.self_mode.is_move())
    }

    fn walk_call(&mut self, func: FuncId, args: &[Expr], call_span: Span) {
        let sig = &self.checker.signatures[func.0];
        let has_self = sig.self_mode != ParamMode::Plain || sig.params.len() + 1 == args.len();
        let move_self_method = sig.self_mode.is_move().then(|| sig.name.clone());
        let mut modes = Vec::with_capacity(args.len());
        if has_self {
            modes.push(sig.self_mode);
        }
        modes.extend(sig.modes.iter().copied());
        self.walk_call_with_modes(args, &modes, move_self_method.as_deref(), call_span);
    }

    fn walk_call_with_modes(
        &mut self,
        args: &[Expr],
        modes: &[ParamMode],
        move_self_method: Option<&str>,
        call_span: Span,
    ) {
        self.push_call_frame();
        if let Some(method_name) = move_self_method
            && Self::extract_field_path(&args[0]).is_some()
        {
            // Place `move self` receiver is evaluated and moved AFTER arguments.
            for (i, arg) in args.iter().enumerate().skip(1) {
                let demand = if modes.get(i) == Some(&ParamMode::Move) && self.is_move_only(arg.ty)
                {
                    Demand::Own
                } else {
                    Demand::Read
                };
                self.walk_expr(arg, demand);
                if modes.get(i) == Some(&ParamMode::Plain) {
                    self.push_call_held(arg);
                }
            }
            self.check_move_self_receiver(&args[0], method_name, call_span);
            self.pop_call_frame();
            return;
        }
        for (i, arg) in args.iter().enumerate() {
            let mode = modes.get(i).copied().unwrap_or(ParamMode::Plain);
            let demand = if mode == ParamMode::Move && self.is_move_only(arg.ty) {
                Demand::Own
            } else {
                Demand::Read
            };
            self.walk_expr(arg, demand);
            if mode == ParamMode::Plain {
                self.push_call_held(arg);
            }
        }
        self.pop_call_frame();
    }

    fn check_move_self_receiver(&mut self, recv: &Expr, method_name: &str, call_span: Span) {
        if !self.is_move_only(recv.ty) {
            self.walk_expr(recv, Demand::Read);
            return;
        }
        if let Some(fp) = Self::extract_field_path(recv) {
            if let Some((origin, reason)) = self.empty.check_empty(fp.root, &fp.fields) {
                self.emit_use_after_move(fp.root, &fp.fields, recv.span, origin, reason);
            } else if !self.can_give_up(fp.root) {
                let (name, cause) = match self.roles.get(fp.root.0).cloned() {
                    Some(LocalRole::ReadBinding {
                        is_safe_access: true,
                        scrutinee,
                        ..
                    }) => {
                        let bare = method_name
                            .rsplit('.')
                            .next()
                            .unwrap_or(method_name)
                            .to_string();
                        (
                            self.format_path_with_root(&scrutinee, fp.root, &fp.fields),
                            CannotMoveCause::SafeAccessMoveSelf {
                                root: scrutinee,
                                method: bare,
                            },
                        )
                    }
                    _ => (
                        self.format_path(fp.root, &fp.fields),
                        self.role_cannot_move_cause(fp.root, recv.ty),
                    ),
                };
                self.checker.error(DiagnosticKind::CannotMove {
                    name,
                    at: recv.span,
                    cause,
                });
            } else {
                self.consume_move(fp.root, &fp.fields, recv.span, call_span);
            }
        } else if matches!(recv.kind, ExprKind::Index { .. }) {
            self.walk_expr(recv, Demand::Read);
            let name = self.source_text(recv.span);
            let cause = self.non_movable_cause(recv);
            self.checker.error(DiagnosticKind::CannotMove {
                name,
                at: recv.span,
                cause,
            });
        } else {
            self.walk_expr(recv, Demand::Read);
        }
    }

    fn walk_mut_call(
        &mut self,
        call: &Expr,
        muts: &[tir::MutArg],
        safe: Option<&tir::SafeReceiver>,
        call_span: Span,
    ) {
        if let Some(s) = safe {
            self.walk_place_operands(&s.place);
            let (root, steps, _) = self.extract_place_access(&s.place);
            let recv_span = muts.first().map_or(call_span, |m| m.span);
            let mut already_empty = false;
            let fields = Self::truncated_fields(&steps);
            if let Some((origin, _)) = self.empty.check_empty(root, &fields) {
                self.emit_use_after_move(root, &fields, recv_span, origin, EmptyReason::Take);
                already_empty = true;
            }
            self.walk_branch(
                |this| {
                    this.walk_block(&s.lets, Demand::Discard);
                    let recv_override = if s.plain.is_none()
                        && let Some(m0) = muts.first()
                    {
                        Some((
                            m0.temp,
                            CallSlot {
                                root,
                                steps,
                                span: recv_span,
                                move_only: this.is_move_only(m0.read.ty),
                                is_move_recv: false,
                                may_be_counted: this.may_be_counted(m0.read.ty),
                            },
                            already_empty,
                        ))
                    } else {
                        None
                    };
                    this.walk_mut_call_inner(call, muts, call_span, recv_override);
                },
                |_| {},
            );
            return;
        }
        self.walk_mut_call_inner(call, muts, call_span, None);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "evaluates non-mut args, checks held reads and takes, then applies move self"
    )]
    fn walk_mut_call_inner(
        &mut self,
        call: &Expr,
        muts: &[tir::MutArg],
        call_span: Span,
        mut recv_override: Option<(LocalId, CallSlot, bool)>,
    ) {
        let temp_set: FxHashMap<LocalId, &tir::MutArg> = muts.iter().map(|m| (m.temp, m)).collect();
        let (callee_expr, args, modes, move_self_method) =
            if let ExprKind::Call { func, args, .. } = &call.kind {
                let sig = &self.checker.signatures[func.0];
                let has_self =
                    sig.self_mode != ParamMode::Plain || sig.params.len() + 1 == args.len();
                let mut modes = Vec::with_capacity(args.len());
                if has_self {
                    modes.push(sig.self_mode);
                }
                modes.extend(sig.modes.iter().copied());
                (
                    None,
                    args.as_slice(),
                    modes,
                    sig.self_mode.is_move().then(|| sig.name.clone()),
                )
            } else if let ExprKind::CallValue { callee, args, .. } = &call.kind {
                let modes = Self::fn_param_modes(callee.ty).to_vec();
                (Some(callee.as_ref()), args.as_slice(), modes, None)
            } else if let ExprKind::InterfaceCall {
                interface,
                method,
                args,
                ..
            } = &call.kind
            {
                let req = &self.checker.interfaces[interface.0].requirements[*method as usize];
                let mut modes = vec![if req.self_mut.is_some() {
                    ParamMode::Mut
                } else {
                    ParamMode::Plain
                }];
                modes.extend(req.modes.iter().copied());
                (None, args.as_slice(), modes, None)
            } else {
                self.walk_expr(call, Demand::Read);
                return;
            };

        let defer_move_self = move_self_method
            .and_then(|name| Self::extract_field_path(&args[0]).map(|fp| (name, fp)));

        self.push_call_frame();
        if let Some(callee) = callee_expr {
            self.walk_expr(callee, Demand::Read);
            self.push_call_held(callee);
        }
        // Step 1: evaluate non-mut args left-to-right, holding plain place reads.
        let mut mut_slots: Vec<(CallSlot, bool)> = Vec::new();
        let mut copy_in_parts: Vec<&tir::MutArg> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if defer_move_self.is_some() && i == 0 {
                continue;
            }
            if let ExprKind::Local(id) = arg.kind
                && let Some(m) = temp_set.get(&id)
            {
                for stmt in &m.setup {
                    self.walk_stmt(stmt);
                }
                if let Some((_, slot, skip_empty)) = recv_override.take_if(|(t, _, _)| *t == id) {
                    mut_slots.push((slot, skip_empty));
                } else if let Some((root, steps)) = self.extract_access_path(&m.read) {
                    self.walk_access_index_operands(&m.read);
                    mut_slots.push((
                        CallSlot {
                            root,
                            steps,
                            span: m.span,
                            move_only: self.is_move_only(m.read.ty),
                            is_move_recv: false,
                            may_be_counted: self.may_be_counted(m.read.ty),
                        },
                        false,
                    ));
                } else {
                    copy_in_parts.push(m);
                }
                continue;
            }
            let mode = modes.get(i).copied().unwrap_or(ParamMode::Plain);
            let demand = if mode == ParamMode::Move && self.is_move_only(arg.ty) {
                Demand::Own
            } else {
                Demand::Read
            };
            self.walk_expr(arg, demand);
            if mode == ParamMode::Plain {
                self.push_call_held(arg);
            }
        }

        // Step 2: check takes against HeldTrie, open calls, each other, and EmptyState.
        let mut root_tries: FxHashMap<LocalId, SlotNode> = FxHashMap::default();
        for (slot, skip_empty) in &mut_slots {
            self.check_held_overlap(slot.root, &slot.steps, slot.span, false);
            // Group takes by root in a linear trie (recorded exception only for mixed lit+dyn).
            let mut conflicts = Vec::new();
            let trie = root_tries.entry(slot.root).or_default();
            insert_and_check_slot(trie, slot, 0, &mut conflicts);
            for (prev, cur, idx_overlap) in conflicts {
                self.checker.error(DiagnosticKind::Overlap {
                    name: self.format_call_slot(&prev),
                    reached: self.format_call_slot(&cur),
                    at: cur.span,
                    earlier: prev.span,
                    earlier_kind: OverlapEarlier::Take {
                        index_overlap: idx_overlap,
                    },
                });
            }
            // Rule 4: a take whose path may be empty when it starts is E0184.
            if !*skip_empty {
                let fields = Self::truncated_fields(&slot.steps);
                if let Some((origin, _)) = self.empty.check_empty(slot.root, &fields) {
                    self.emit_use_after_move(
                        slot.root,
                        &fields,
                        slot.span,
                        origin,
                        EmptyReason::Take,
                    );
                }
            }
        }
        // Match `mir/lower.rs::copy_in_part`: walk any non-extracted `m.read`.
        for m in copy_in_parts {
            self.walk_expr(&m.read, Demand::Read);
        }
        if let Some((method_name, fp)) = defer_move_self {
            let recv = &args[0];
            let steps: Vec<SlotStep> = fp.fields.iter().map(|&f| SlotStep::Field(f)).collect();
            let mut conflicts = Vec::new();
            let recv_slot = CallSlot {
                root: fp.root,
                steps,
                span: recv.span,
                move_only: self.is_move_only(recv.ty),
                is_move_recv: true,
                may_be_counted: self.may_be_counted(recv.ty),
            };
            if let Some(trie) = root_tries.get_mut(&recv_slot.root) {
                insert_and_check_slot(trie, &recv_slot, 0, &mut conflicts);
                for (prev, cur, idx_overlap) in conflicts {
                    self.checker.error(DiagnosticKind::Overlap {
                        name: self.format_call_slot(&prev),
                        reached: self.format_call_slot(&cur),
                        at: cur.span,
                        earlier: prev.span,
                        earlier_kind: OverlapEarlier::Take {
                            index_overlap: idx_overlap,
                        },
                    });
                }
            }
            self.check_move_self_receiver(recv, &method_name, call_span);
        }
        self.pop_call_frame();
    }

    /// Walks index operands inside an extracted `mut` place read in root-to-leaf order.
    fn walk_access_index_operands(&mut self, e: &Expr) {
        if let ExprKind::Index { base, index } = &e.kind {
            self.walk_access_index_operands(base);
            self.walk_expr(index, Demand::Read);
        } else if let ExprKind::StructField { base, .. } = &e.kind {
            self.walk_access_index_operands(base);
        }
    }

    fn push_call_frame(&mut self) {
        self.call_held_frames.push(Vec::new());
    }

    fn pop_call_frame(&mut self) {
        let Some(frame) = self.call_held_frames.pop() else {
            return;
        };
        for (root, steps) in frame.into_iter().rev() {
            if let Some(trie) = self.call_held_roots.get_mut(&root) {
                trie.pop_held(&steps, 0, false);
                if trie.entry_count == 0 {
                    self.call_held_roots.remove(&root);
                }
            }
            if let Some(trie) = self.call_held_collapsed.get_mut(&root) {
                trie.pop_held(&steps, 0, true);
                if trie.entry_count == 0 {
                    self.call_held_collapsed.remove(&root);
                }
            }
        }
    }

    fn push_call_held(&mut self, arg: &Expr) {
        let Some((root, steps)) = self.extract_access_path(arg) else {
            return;
        };
        let move_only = self.is_move_only(arg.ty);
        let may_be_counted = self.may_be_counted(arg.ty);
        // Uncounted copyable values never hold.
        if !move_only && !may_be_counted {
            return;
        }
        if let Some(top) = self.call_held_frames.last_mut() {
            top.push((root, steps.clone()));
            let slot = CallSlot {
                root,
                steps,
                span: arg.span,
                move_only,
                is_move_recv: false,
                may_be_counted,
            };
            self.call_held_collapsed
                .entry(root)
                .or_default()
                .insert_held(slot.clone(), 0, true);
            self.call_held_roots
                .entry(root)
                .or_default()
                .insert_held(slot, 0, false);
        }
    }

    fn overlaps_any_held(&self, root: LocalId, fields: &[u32]) -> bool {
        if let Some(trie) = self.call_held_collapsed.get(&root) {
            let steps: Vec<SlotStep> = fields.iter().map(|&f| SlotStep::Field(f)).collect();
            if trie.find_held_overlap(&steps, 0, true).is_some() {
                return true;
            }
        }
        self.held.find_overlap(root, fields).is_some()
    }

    fn check_held_overlap(&mut self, root: LocalId, steps: &[SlotStep], at: Span, is_move: bool) {
        // Check active open-call held reads in `O(depth)` via the collapsed trie first.
        let held = self
            .call_held_collapsed
            .get(&root)
            .and_then(|trie| trie.find_held_overlap(steps, 0, is_move))
            .and_then(|hit| {
                if steps.iter().any(|s| matches!(s, SlotStep::LitIndex(_))) {
                    self.call_held_roots
                        .get(&root)
                        .and_then(|trie| trie.find_held_overlap(steps, 0, is_move))
                } else {
                    Some(hit)
                }
            });
        if let Some(held) = held {
            let name = self.format_slot(held.root, &held.steps);
            let earlier = held.span;
            let reached = self.format_slot(root, steps);
            self.checker.error(DiagnosticKind::Overlap {
                name,
                reached,
                at,
                earlier,
                earlier_kind: OverlapEarlier::HeldRead,
            });
            return;
        }
        // Check active read bindings / guards in `HeldTrie`.
        let fields = Self::truncated_fields(steps);
        if let Some((node, entry)) = self.held.find_overlap(root, &fields) {
            let (hroot, hfields) = self.held.field_path(node);
            let name = self.format_path(hroot, &hfields);
            let reached = self.format_slot(root, steps);
            let earlier = entry.span;
            let earlier_kind = entry.kind.clone();
            self.checker.error(DiagnosticKind::Overlap {
                name,
                reached,
                at,
                earlier,
                earlier_kind,
            });
        }
    }

    #[expect(
        clippy::too_many_lines,
        clippy::too_many_arguments,
        reason = "handles coalesce, safe access, and if-let origins in one place"
    )]
    fn walk_if_some(
        &mut self,
        origin: IfSomeOrigin,
        bind: LocalId,
        scrutinee: &Expr,
        then_block: &Block,
        else_block: Option<&Block>,
        demand: Demand,
        result_ty: Type,
        span: Span,
    ) {
        match origin {
            IfSomeOrigin::Coalesce => {
                // `o ?? open()`: LHS is an owned value position; `bind` is its synthetic unwrap.
                self.walk_expr(scrutinee, Demand::Own);
                if bind.0 < self.roles.len() {
                    self.roles[bind.0] = LocalRole::OwnedBinding;
                }
                self.walk_branch(
                    |_| {},
                    |this| {
                        if let Some(eb) = else_block {
                            this.walk_block(eb, Demand::Own);
                        }
                    },
                );
            }
            IfSomeOrigin::SafeAccess { source } => {
                // Unflattened move-only `o?.f` is E0185 in every position.
                if self.is_move_only(result_ty) && self.reported_safe_access.insert(span) {
                    let root = self.source_text(source);
                    let text = self.source_text(span);
                    let field = text
                        .rsplit("?.")
                        .next()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("field")
                        .to_string();
                    self.checker.error(DiagnosticKind::CannotMove {
                        name: text,
                        at: span,
                        cause: CannotMoveCause::SafeAccessField { root, field },
                    });
                    return;
                }
                self.walk_expr(scrutinee, Demand::Read);
                let scrut_text = self.source_text(source);
                self.roles[bind.0] = LocalRole::ReadBinding {
                    scrutinee: scrut_text,
                    is_for: false,
                    is_guard: false,
                    is_safe_access: true,
                    fix_target: None,
                };
                self.walk_branch(
                    |this| {
                        this.push_call_frame();
                        this.push_call_held(scrutinee);
                        this.walk_block(then_block, demand);
                        this.pop_call_frame();
                    },
                    |this| {
                        let eb = else_block
                            .as_ref()
                            .expect("safe access `IfSome` should always have an else block");
                        this.walk_block(eb, demand);
                    },
                );
            }
            IfSomeOrigin::IfLet => {
                let is_move = matches!(scrutinee.kind, ExprKind::Move { .. });
                let scrut_access = if is_move {
                    None
                } else {
                    self.extract_access_path(scrutinee)
                };
                self.walk_expr(scrutinee, Demand::Read);
                let branch_demand = value_branch_demand(demand, result_ty);
                let bind_ty = self.func.locals[bind.0].ty;
                let is_move_only_bind = self.is_move_only(bind_ty);
                let bind_root = self.empty.get_root(bind);
                self.empty.clear_subtree(bind_root);
                let held = if !is_move
                    && is_move_only_bind
                    && let Some((root, ref steps)) = scrut_access
                {
                    let fields = Self::truncated_fields(steps);
                    Some(self.held.push(
                        root,
                        &fields,
                        scrutinee.span,
                        OverlapEarlier::ReadBinding {
                            binding: self.local_name(bind),
                        },
                    ))
                } else {
                    None
                };
                if let Some((root, steps)) = scrut_access.as_ref().filter(|_| !is_move) {
                    let fields = Self::truncated_fields(steps);
                    let fix_target = self.make_scrutinee_fix(
                        *root,
                        steps,
                        &fields,
                        scrutinee.span,
                        is_move_only_bind,
                    );
                    self.roles[bind.0] = LocalRole::ReadBinding {
                        scrutinee: self.source_text(scrutinee.span),
                        is_for: false,
                        is_guard: false,
                        is_safe_access: false,
                        fix_target,
                    };
                } else {
                    self.roles[bind.0] = LocalRole::OwnedBinding;
                }
                self.walk_branch(
                    |this| {
                        this.walk_block(then_block, branch_demand);
                        if let Some((node, entry_id)) = held {
                            this.held.pop(node, entry_id);
                        }
                    },
                    |this| {
                        if let Some(eb) = else_block {
                            this.walk_block(eb, branch_demand);
                        }
                    },
                );
            }
        }
    }

    fn walk_try(&mut self, scrutinee: &Expr, arms: &[tir::Arm], span: Span) {
        self.walk_expr(scrutinee, Demand::OwnPostfix);
        for arm in arms {
            for &b in &arm.bindings {
                let bind_root = self.empty.get_root(b);
                self.empty.clear_subtree(bind_root);
                self.roles[b.0] = LocalRole::OwnedBinding;
            }
        }
        // The failure arm returns, so check `mut` exits on that branch only.
        self.walk_branch(
            |this| {
                if let Some(err_arm) = arms.get(1) {
                    this.walk_block(&err_arm.body, Demand::Return);
                } else {
                    this.check_mut_param_exits(span);
                }
            },
            |_| {},
        );
    }

    fn walk_result_coalesce(&mut self, scrutinee: &Expr, bind: LocalId, else_block: &Block) {
        let ok_move_only = self.is_move_only(self.func.locals[bind.0].ty);
        self.walk_expr(
            scrutinee,
            if ok_move_only {
                Demand::Own
            } else {
                Demand::Read
            },
        );
        if bind.0 < self.roles.len() {
            self.roles[bind.0] = LocalRole::OwnedBinding;
        }
        self.walk_branch(
            |_| {},
            |this| {
                this.walk_block(else_block, Demand::Own);
            },
        );
    }

    #[expect(
        clippy::too_many_lines,
        reason = "handles match guards, owned vs read bindings, and arm joins in one loop"
    )]
    fn walk_match(&mut self, scrutinee: &Expr, arms: &[tir::Arm], demand: Demand) {
        let is_move = matches!(scrutinee.kind, ExprKind::Move { .. });
        let scrut_access = if is_move {
            None
        } else {
            self.extract_access_path(scrutinee)
        };
        self.walk_expr(scrutinee, Demand::Read);
        let branch_demand = demand;
        let scrut_text = self.source_text(scrutinee.span);
        let scrut_move_only = self.is_move_only(scrutinee.ty);
        let base_mark = self.empty.trail.len();
        let mut surviving = Vec::new();
        let mut guard_first: FxHashMap<u32, (usize, MoveOrigin)> = FxHashMap::default();
        for arm in arms {
            let arm_mark = self.empty.trail.len();
            for &b in &arm.bindings {
                let bind_root = self.empty.get_root(b);
                self.empty.clear_subtree(bind_root);
            }
            let mut g_emptied = Vec::new();
            if let Some(guard) = &arm.guard {
                // In a guard, all pattern bindings only read, and the scrutinee is held.
                for &b in &arm.bindings {
                    self.roles[b.0] = LocalRole::ReadBinding {
                        scrutinee: scrut_text.clone(),
                        is_for: false,
                        is_guard: true,
                        is_safe_access: false,
                        fix_target: None,
                    };
                }
                let gh = if !is_move
                    && scrut_move_only
                    && let Some((root, ref steps)) = scrut_access
                {
                    let fields = Self::truncated_fields(steps);
                    Some(
                        self.held
                            .push(root, &fields, guard.span, OverlapEarlier::Guard),
                    )
                } else {
                    None
                };
                self.walk_expr(guard, Demand::Read);
                if let Some((node, entry_id)) = gh {
                    self.held.pop(node, entry_id);
                }
                // Record only newly-emptied nodes from this guard so refills stay arm-local.
                let mut seen = FxHashSet::default();
                for entry in self.empty.trail[arm_mark..].iter().rev() {
                    if seen.insert(entry.node)
                        && let Some(o) = self.empty.nodes[entry.node as usize].empty
                    {
                        g_emptied.push((entry.node, o));
                    }
                }
                if self.diverged {
                    self.empty.rollback(arm_mark);
                    self.diverged = false;
                    let b = surviving.len();
                    for (node, o) in g_emptied {
                        self.empty.set_empty_raw(node, Some(o.as_branch()));
                        guard_first.entry(node).or_insert((b, o));
                    }
                    break;
                }
            }
            let arm_idx = surviving.len();
            let mut arm_held = Vec::new();
            for &b in &arm.bindings {
                let b_ty = self.func.locals[b.0].ty;
                let b_move_only = self.is_move_only(b_ty);
                if let Some((root, steps)) = scrut_access.as_ref().filter(|_| !is_move) {
                    let fields = Self::truncated_fields(steps);
                    if b_move_only || (scrut_move_only && self.may_be_counted(b_ty)) {
                        let h = self.held.push(
                            *root,
                            &fields,
                            scrutinee.span,
                            OverlapEarlier::ReadBinding {
                                binding: self.local_name(b),
                            },
                        );
                        arm_held.push(h);
                    }
                    let fix_target =
                        self.make_scrutinee_fix(*root, steps, &fields, scrutinee.span, b_move_only);
                    self.roles[b.0] = LocalRole::ReadBinding {
                        scrutinee: scrut_text.clone(),
                        is_for: false,
                        is_guard: false,
                        is_safe_access: false,
                        fix_target,
                    };
                } else {
                    self.roles[b.0] = LocalRole::OwnedBinding;
                }
            }
            self.walk_block(&arm.body, branch_demand);
            for (node, entry_id) in arm_held.into_iter().rev() {
                self.held.pop(node, entry_id);
            }
            if !self.diverged {
                surviving.push(self.empty.snapshot_changes(arm_mark));
            }
            // Roll back guard refills and body; keep only guard moves for later arms.
            self.empty.rollback(arm_mark);
            self.diverged = false;
            for (node, o) in g_emptied {
                self.empty.set_empty_raw(node, Some(o.as_branch()));
                guard_first.entry(node).or_insert((arm_idx, o));
            }
        }
        self.empty.rollback(base_mark);
        let k = surviving.len();
        if k == 0 {
            self.diverged = true;
        } else {
            // Single linear pass across all surviving arms (avoids pairwise O(m^2) join).
            let mut merged: FxHashMap<u32, (usize, usize, Option<MoveOrigin>)> =
                FxHashMap::default();
            for (idx, arm_changes) in surviving.into_iter().enumerate() {
                for (node, val) in arm_changes {
                    tick();
                    let entry = merged.entry(node).or_insert((0, 0, None));
                    if let Some(o) = val {
                        if entry.2.is_none() {
                            entry.2 = Some(o.as_branch());
                        }
                    } else {
                        entry.0 += 1;
                        if let Some(&(b, _)) = guard_first.get(&node)
                            && idx >= b
                        {
                            entry.1 += 1;
                        }
                    }
                }
            }
            for (node, (b, o)) in guard_first {
                let entry = merged.entry(node).or_insert((0, 0, None));
                if entry.1 < k - b && entry.2.is_none() {
                    entry.2 = Some(o.as_branch());
                }
            }
            for (node, (fill_count, _guard_fills, empty_origin)) in merged {
                tick();
                if let Some(o) = empty_origin {
                    self.empty.set_empty_raw(node, Some(o));
                } else if fill_count == k {
                    self.empty.set_empty_raw(node, None);
                }
            }
        }
    }

    fn walk_loop(&mut self, expr: &Expr, body: &Block) {
        let key = std::ptr::from_ref(expr) as usize;
        self.apply_loop_summary(key);
        self.loop_depth += 1;
        let entry_hist = self.empty.history.len();
        let target = JumpTarget::new(entry_hist);
        self.loops.push(LoopCtx {
            break_target: target,
            min_escaped_target: usize::MAX,
        });
        let mark = self.empty.trail.len();
        self.walk_block(body, Demand::Discard);
        let ctx = self.loops.pop().expect("loop ctx should match push");
        let has_break = ctx.break_target.has_jump;
        self.empty.rollback(mark);
        if ctx.min_escaped_target >= self.loops.len() {
            self.empty.history.truncate(entry_hist);
        } else if let Some(parent) = self.loops.last_mut() {
            parent.min_escaped_target = parent.min_escaped_target.min(ctx.min_escaped_target);
        }
        if has_break {
            self.diverged = false;
            ctx.break_target.apply_to(&mut self.empty);
        } else {
            self.diverged = true;
        }
        self.loop_depth -= 1;
    }

    /// Models a unified `If` condition chain in the loop prepass using `O(changes)` deltas.
    #[expect(
        clippy::too_many_lines,
        reason = "handles single-clause fast paths and multi-clause delta join in one place"
    )]
    fn prepass_if(
        &mut self,
        clauses: &[tir::CondClause],
        then_block: &Block,
        else_block: Option<&Block>,
        state: &mut PreState,
    ) {
        if let [tir::CondClause::Cond { expr, .. }] = clauses {
            self.prepass_expr(expr, state);
            self.prepass_branch(
                |this, s| this.prepass_block_in(then_block, s),
                |this, s| {
                    if let Some(eb) = else_block {
                        this.prepass_block_in(eb, s);
                    }
                },
                state,
            );
            return;
        }
        if let [
            tir::CondClause::LetSome {
                bind, scrutinee, ..
            },
        ] = clauses
        {
            self.prepass_expr(scrutinee, state);
            self.prepass_branch(
                |this, s| {
                    this.prepass_block_in(then_block, s);
                    s.clear_root(*bind);
                },
                |this, s| {
                    if let Some(eb) = else_block {
                        this.prepass_block_in(eb, s);
                    }
                },
                state,
            );
            return;
        }
        let base_mark = state.trail.len();
        let mut clause_gen: FxHashMap<u32, MoveOrigin> = FxHashMap::default();
        let mut refutable_count = 0usize;
        for clause in clauses {
            let clause_mark = state.trail.len();
            self.prepass_expr(clause.expr(), state);
            let (gen_diff, _, diverged) = state.snapshot_changes(clause_mark);
            for (node, origin) in gen_diff {
                if let Some(o) = origin {
                    clause_gen.entry(node).or_insert(o);
                }
            }
            if diverged {
                break;
            }
            if !clause.is_irrefutable() {
                refutable_count += 1;
            }
        }
        if !state.diverged {
            self.prepass_block_in(then_block, state);
            for clause in clauses {
                for &b in clause.bindings() {
                    state.clear_root(b);
                }
            }
        }
        let then_snap = state.snapshot_changes(base_mark);
        state.rollback(base_mark);

        let else_snap = if refutable_count > 0 {
            let fail_mark = state.trail.len();
            for (&node, &o) in &clause_gen {
                state.set_gen_raw(node, Some(o.as_branch()), true);
            }
            for clause in clauses {
                for &b in clause.bindings() {
                    state.clear_root(b);
                }
            }
            if let Some(eb) = else_block {
                self.prepass_block_in(eb, state);
            }
            let snap = state.snapshot_changes(fail_mark);
            state.rollback(fail_mark);
            Some(snap)
        } else {
            None
        };

        let Some(else_snap) = else_snap else {
            if then_snap.2 {
                state.set_diverged(true);
            } else {
                for node in then_snap.1 {
                    state.clear_gen_subtree(node);
                    state.set_fill_raw(node, state.current_loop_id, true);
                }
                for (node, v) in then_snap.0 {
                    state.set_gen_raw(node, v, true);
                }
            }
            return;
        };

        match (then_snap.2, else_snap.2) {
            (true, true) => state.set_diverged(true),
            (true, false) => {
                for node in else_snap.1 {
                    state.clear_gen_subtree(node);
                    state.set_fill_raw(node, state.current_loop_id, true);
                }
                for (node, v) in else_snap.0 {
                    state.set_gen_raw(node, v, true);
                }
            }
            (false, true) => {
                for node in then_snap.1 {
                    state.clear_gen_subtree(node);
                    state.set_fill_raw(node, state.current_loop_id, true);
                }
                for (node, v) in then_snap.0 {
                    state.set_gen_raw(node, v, true);
                }
            }
            (false, false) => {
                for node in then_snap.1 {
                    if else_snap.1.contains(&node) {
                        state.clear_gen_subtree(node);
                        state.set_fill_raw(node, state.current_loop_id, true);
                    }
                }
                for (node, v) in then_snap.0 {
                    if let Some(o) = v {
                        state.set_gen_raw(node, Some(o.as_branch()), true);
                    }
                }
                for (node, v) in else_snap.0 {
                    if let Some(o) = v {
                        state.set_gen_raw(node, Some(o.as_branch()), true);
                    }
                }
            }
        }
    }

    /// Walks a unified `If` condition chain, enforcing read holds across later clauses and
    /// `then_block` and joining all refutable failure states in `O(n + sum |delta_i|)`.
    #[expect(
        clippy::too_many_lines,
        reason = "handles single-clause fast paths, clause holds, linear failure join, and branch merge"
    )]
    fn walk_if(
        &mut self,
        clauses: &[tir::CondClause],
        then_block: &Block,
        else_block: Option<&Block>,
        demand: Demand,
        result_ty: Type,
        expr_span: Span,
    ) {
        if let [tir::CondClause::Cond { expr, .. }] = clauses {
            self.walk_expr(expr, Demand::Read);
            let branch_demand = value_branch_demand(demand, result_ty);
            self.walk_branch(
                |this| this.walk_block(then_block, branch_demand),
                |this| {
                    if let Some(eb) = else_block {
                        this.walk_block(eb, branch_demand);
                    }
                },
            );
            return;
        }
        if let [
            tir::CondClause::LetSome {
                bind, scrutinee, ..
            },
        ] = clauses
        {
            self.walk_if_some(
                IfSomeOrigin::IfLet,
                *bind,
                scrutinee,
                then_block,
                else_block,
                demand,
                result_ty,
                expr_span,
            );
            return;
        }
        let branch_demand = value_branch_demand(demand, result_ty);
        let base_mark = self.empty.trail.len();
        let mut clause_deltas: Vec<Vec<(u32, Option<MoveOrigin>)>> =
            Vec::with_capacity(clauses.len());
        let mut refutable_flags: Vec<bool> = Vec::with_capacity(clauses.len());
        let mut held: Vec<(u32, u32)> = Vec::new();
        let mut any_diverged = false;

        for clause in clauses {
            let clause_mark = self.empty.trail.len();
            let scrutinee = clause.expr();
            let is_move = matches!(scrutinee.kind, ExprKind::Move { .. });
            let scrut_access = if clause.is_let() && !is_move {
                self.extract_access_path(scrutinee)
            } else {
                None
            };
            self.walk_expr(scrutinee, Demand::Read);
            let delta = self.empty.snapshot_changes(clause_mark);
            let refutable = !self.diverged && !clause.is_irrefutable();
            clause_deltas.push(delta);
            refutable_flags.push(refutable);
            if self.diverged {
                any_diverged = true;
                break;
            }
            match clause {
                tir::CondClause::Cond { .. } => {}
                tir::CondClause::LetSome {
                    bind, scrutinee, ..
                } => {
                    let bind_ty = self.func.locals[bind.0].ty;
                    let is_move_only_bind = self.is_move_only(bind_ty);
                    let bind_root = self.empty.get_root(*bind);
                    self.empty.clear_subtree(bind_root);
                    if !is_move
                        && is_move_only_bind
                        && let Some((root, ref steps)) = scrut_access
                    {
                        let fields = Self::truncated_fields(steps);
                        held.push(self.held.push(
                            root,
                            &fields,
                            scrutinee.span,
                            OverlapEarlier::ReadBinding {
                                binding: self.local_name(*bind),
                            },
                        ));
                    }
                    if let Some((root, steps)) = scrut_access.as_ref().filter(|_| !is_move) {
                        let fields = Self::truncated_fields(steps);
                        let fix_target = self.make_scrutinee_fix(
                            *root,
                            steps,
                            &fields,
                            scrutinee.span,
                            is_move_only_bind,
                        );
                        self.roles[bind.0] = LocalRole::ReadBinding {
                            scrutinee: self.source_text(scrutinee.span),
                            is_for: false,
                            is_guard: false,
                            is_safe_access: false,
                            fix_target,
                        };
                    } else {
                        self.roles[bind.0] = LocalRole::OwnedBinding;
                    }
                }
                tir::CondClause::LetPattern {
                    bindings,
                    scrutinee,
                    ..
                } => {
                    let scrut_move_only = self.is_move_only(scrutinee.ty);
                    let scrut_text = self.source_text(scrutinee.span);
                    for &b in bindings {
                        let bind_root = self.empty.get_root(b);
                        self.empty.clear_subtree(bind_root);
                        let b_ty = self.func.locals[b.0].ty;
                        let b_move_only = self.is_move_only(b_ty);
                        if let Some((root, steps)) = scrut_access.as_ref().filter(|_| !is_move) {
                            let fields = Self::truncated_fields(steps);
                            if b_move_only || (scrut_move_only && self.may_be_counted(b_ty)) {
                                held.push(self.held.push(
                                    *root,
                                    &fields,
                                    scrutinee.span,
                                    OverlapEarlier::ReadBinding {
                                        binding: self.local_name(b),
                                    },
                                ));
                            }
                            let fix_target = self.make_scrutinee_fix(
                                *root,
                                steps,
                                &fields,
                                scrutinee.span,
                                b_move_only,
                            );
                            self.roles[b.0] = LocalRole::ReadBinding {
                                scrutinee: scrut_text.clone(),
                                is_for: false,
                                is_guard: false,
                                is_safe_access: false,
                                fix_target,
                            };
                        } else {
                            self.roles[b.0] = LocalRole::OwnedBinding;
                        }
                    }
                }
            }
        }

        if !any_diverged {
            self.walk_block(then_block, branch_demand);
        }
        for (node, entry_id) in held.into_iter().rev() {
            self.held.pop(node, entry_id);
        }
        let then_changes = (!self.diverged).then(|| self.empty.snapshot_changes(base_mark));
        self.empty.rollback(base_mark);
        self.diverged = false;

        // Compute the joined state across all refutable clause failure edges in one linear pass.
        let mut total_after = vec![0usize; refutable_flags.len()];
        let mut acc = 0usize;
        for i in (0..refutable_flags.len()).rev() {
            if refutable_flags[i] {
                acc += 1;
            }
            total_after[i] = acc;
        }
        let fail_count = acc;
        let else_changes = if fail_count == 0 {
            None
        } else {
            let mut tracker: FxHashMap<
                u32,
                (Option<MoveOrigin>, usize, usize, Option<MoveOrigin>),
            > = FxHashMap::default();
            for (i, delta) in clause_deltas.into_iter().enumerate() {
                let rem = total_after[i];
                for (node, val) in delta {
                    tick();
                    let entry = tracker.entry(node).or_insert_with(|| {
                        let initial = self.empty.nodes[node as usize].empty;
                        (initial, fail_count, 0, initial)
                    });
                    let span_fails = entry.1 - rem;
                    if entry.0.is_some() {
                        entry.2 += span_fails;
                    }
                    entry.0 = val;
                    entry.1 = rem;
                    if entry.3.is_none() {
                        entry.3 = val;
                    }
                }
            }
            for (node, (cur, rem, mut empty_fails, first_empty)) in tracker {
                if cur.is_some() {
                    empty_fails += rem;
                }
                let joined = if empty_fails == 0 {
                    None
                } else if empty_fails == fail_count {
                    first_empty
                } else {
                    first_empty.map(MoveOrigin::as_branch)
                };
                self.empty.set_empty_raw(node, joined);
            }
            if let Some(eb) = else_block {
                self.walk_block(eb, branch_demand);
            }
            let snap = (!self.diverged).then(|| self.empty.snapshot_changes(base_mark));
            self.empty.rollback(base_mark);
            self.diverged = false;
            snap
        };

        match (then_changes, else_changes) {
            (None, None) => self.diverged = true,
            (Some(tc), None) => {
                self.diverged = false;
                self.empty.apply_changes(&tc);
            }
            (None, Some(ec)) => {
                self.diverged = false;
                self.empty.apply_changes(&ec);
            }
            (Some(tc), Some(ec)) => {
                self.diverged = false;
                self.empty.join_branches(&tc, &ec);
            }
        }
    }

    fn walk_branch(&mut self, a: impl FnOnce(&mut Self), b: impl FnOnce(&mut Self)) {
        let mark = self.empty.trail.len();
        let start_div = self.diverged;
        a(self);
        let a_div = self.diverged;
        let a_changes = (!a_div).then(|| self.empty.snapshot_changes(mark));
        self.empty.rollback(mark);
        self.diverged = start_div;

        b(self);
        let b_div = self.diverged;
        let b_changes = (!b_div).then(|| self.empty.snapshot_changes(mark));
        self.empty.rollback(mark);

        match (a_changes, b_changes) {
            (None, None) => self.diverged = true,
            (Some(ac), None) => {
                self.diverged = false;
                self.empty.apply_changes(&ac);
            }
            (None, Some(bc)) => {
                self.diverged = false;
                self.empty.apply_changes(&bc);
            }
            (Some(ac), Some(bc)) => {
                self.diverged = false;
                self.empty.join_branches(&ac, &bc);
            }
        }
    }

    fn check_mut_param_exits(&mut self, exit_span: Span) {
        if self.empty.active_empty_mut_roots.is_empty() {
            return;
        }
        let mut active_ids = self.empty.active_empty_mut_roots.clone();
        active_ids.sort_by_key(|id| id.0);
        let mut empties = Vec::with_capacity(active_ids.len());
        for id in active_ids {
            tick();
            let declared = self.mut_param_declared[&id];
            let node = self.empty.get_root(id);
            let origin = self
                .empty
                .find_empty_descendant(node)
                .expect("active empty mut root should have an empty descendant");
            let (mroot, mfields) = self.empty.root_and_fields(origin.moved_node);
            empties.push((
                self.local_name(id),
                self.format_path(mroot, &mfields),
                origin.span,
                declared,
            ));
        }
        for (name, moved_path, moved_at, declared) in empties {
            if let Some(at) = declared {
                self.checker.diagnostics.remove_never_reassigned_at(at);
                self.checker
                    .unused_mut
                    .params
                    .retain(|(_, d)| d.span() != at);
            } else {
                let func = self.func_id;
                self.checker.unused_mut.selves.retain(|(f, ..)| *f != func);
            }
            self.checker.error(DiagnosticKind::MutParamEmptyAtExit {
                name,
                at: exit_span,
                moved_path,
                moved_at,
            });
        }
    }

    fn emit_use_after_move(
        &mut self,
        root: LocalId,
        fields: &[u32],
        at: Span,
        origin: MoveOrigin,
        reason: EmptyReason,
    ) {
        let name = self.local_name(root);
        let path = self.format_path(root, fields);
        let (mr, mf) = self.empty.root_and_fields(origin.moved_node);
        let moved_path = self.format_path(mr, &mf);
        self.checker.error(DiagnosticKind::UseAfterMove {
            name,
            path,
            moved_path,
            at,
            moved_at: origin.span,
            origin: origin.kind,
            reason,
        });
    }

    // =========================================================================
    // Lazy safe-fix liveness index (built once on first E0183 / scrutinee E0185)
    // =========================================================================

    fn is_used_later(&mut self, root: LocalId, fields: &[u32], after_span: Span) -> bool {
        if self.loop_depth > 0 {
            return true;
        }
        let index = self.use_index.get_or_insert_with(|| {
            let mut builder = UseIndexBuilder {
                index: UseIndex::new(self.func.locals.len()),
                order: 0,
                seen_spans: FxHashSet::default(),
                signatures: &self.checker.signatures,
            };
            builder.visit_block(&self.func.body);
            builder.index
        });
        index.is_used_later(root, fields, after_span)
    }
}

struct UseTrieNode {
    parent: u32,
    children: FxHashMap<u32, u32>,
    /// Maximum order of a read, move, take, or non-pure assignment directly at this node.
    max_self_order: u32,
    /// Maximum order of a read, move, take, or non-pure assignment anywhere in this subtree.
    max_subtree_order: u32,
    /// Maximum order of a pure-field assignment to a strict descendant of this node.
    max_strict_desc_assign: u32,
}

/// Single-pass per-root use trie answering `is_used_later` queries in `O(depth)`.
struct UseIndex {
    nodes: Vec<UseTrieNode>,
    roots: Vec<u32>,
    /// Exit order of the first expression visited with each span.
    span_exit_order: FxHashMap<Span, u32>,
}

impl UseIndex {
    fn new(num_locals: usize) -> Self {
        Self {
            nodes: Vec::new(),
            roots: vec![NO_NODE; num_locals],
            span_exit_order: FxHashMap::default(),
        }
    }

    fn root_node(&mut self, local: LocalId) -> u32 {
        let idx = local.0;
        let existing = self.roots[idx];
        if existing != NO_NODE {
            return existing;
        }
        let id = to_u32(self.nodes.len());
        self.nodes.push(UseTrieNode {
            parent: NO_NODE,
            children: FxHashMap::default(),
            max_self_order: 0,
            max_subtree_order: 0,
            max_strict_desc_assign: 0,
        });
        self.roots[idx] = id;
        id
    }

    fn intern(&mut self, root: LocalId, fields: &[u32]) -> u32 {
        let mut cur = self.root_node(root);
        for &field in fields {
            tick();
            if let Some(&child) = self.nodes[cur as usize].children.get(&field) {
                cur = child;
            } else {
                let id = to_u32(self.nodes.len());
                self.nodes.push(UseTrieNode {
                    parent: cur,
                    children: FxHashMap::default(),
                    max_self_order: 0,
                    max_subtree_order: 0,
                    max_strict_desc_assign: 0,
                });
                self.nodes[cur as usize].children.insert(field, id);
                cur = id;
            }
        }
        cur
    }

    fn record_use(&mut self, root: LocalId, fields: &[u32], order: u32) {
        let node = self.intern(root, fields);
        self.nodes[node as usize].max_self_order = order;
        let mut cur = node;
        while cur != NO_NODE {
            tick();
            let c = &mut self.nodes[cur as usize];
            c.max_subtree_order = order;
            cur = c.parent;
        }
    }

    fn record_pure_assign(&mut self, root: LocalId, fields: &[u32], order: u32) {
        let node = self.intern(root, fields);
        // Assigning to `node` refills `node` and its ancestors, so only strict ancestors count it
        // as a non-refill use of a descendant field.
        let mut cur = self.nodes[node as usize].parent;
        while cur != NO_NODE {
            tick();
            let c = &mut self.nodes[cur as usize];
            c.max_strict_desc_assign = order;
            cur = c.parent;
        }
    }

    fn is_used_later(&self, root: LocalId, fields: &[u32], after_span: Span) -> bool {
        let Some(&after_order) = self.span_exit_order.get(&after_span) else {
            return true;
        };
        let root_node = self.roots[root.0];
        if root_node == NO_NODE {
            return false;
        }
        let mut cur = root_node;
        for &field in fields {
            tick();
            if self.nodes[cur as usize].max_self_order > after_order {
                return true;
            }
            let Some(&child) = self.nodes[cur as usize].children.get(&field) else {
                return false;
            };
            cur = child;
        }
        tick();
        self.nodes[cur as usize].max_subtree_order > after_order
            || self.nodes[cur as usize].max_strict_desc_assign > after_order
    }
}

struct UseIndexBuilder<'a> {
    index: UseIndex,
    order: u32,
    seen_spans: FxHashSet<Span>,
    signatures: &'a [super::Signature],
}

impl UseIndexBuilder<'_> {
    fn next_order(&mut self) -> u32 {
        self.order += 1;
        self.order
    }

    fn is_move_self_call(&self, func: FuncId) -> bool {
        self.signatures
            .get(func.0)
            .is_some_and(|sig| sig.self_mode.is_move())
    }

    fn truncated_place_fields(place: &Place) -> (LocalId, Vec<u32>, bool) {
        let mut steps = Vec::new();
        let mut cur = place;
        let mut has_some = false;
        let mut has_index = false;
        let root = loop {
            match cur {
                Place::Local(id) => break *id,
                Place::StructField { base, index } => {
                    steps.push(to_u32(*index));
                    cur = base;
                }
                Place::Index { base, .. } => {
                    steps.clear();
                    has_index = true;
                    cur = base;
                }
                Place::Some(base) => {
                    has_some = true;
                    cur = base;
                }
            }
        };
        steps.reverse();
        (root, steps, !has_some && !has_index)
    }

    fn truncated_expr_access(e: &Expr) -> Option<(LocalId, Vec<u32>)> {
        let mut fields = Vec::new();
        let mut cur = e;
        let root = loop {
            if let ExprKind::Local(id) = &cur.kind {
                break *id;
            } else if let ExprKind::StructField { base, index } = &cur.kind {
                fields.push(to_u32(*index));
                cur = base;
            } else if let ExprKind::Index { base, .. } = &cur.kind {
                fields.clear();
                cur = base;
            } else {
                return None;
            }
        };
        fields.reverse();
        Some((root, fields))
    }

    fn visit_block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            self.visit_stmt(stmt);
        }
        if let Some(val) = &block.value {
            self.visit_expr(val);
        }
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        tick();
        match stmt {
            Stmt::Let { init, .. } => self.visit_expr(init),
            Stmt::Assign { place, value, .. } => {
                self.visit_place_operands(place);
                self.visit_expr(value);
                let (root, fields, is_pure_field) = Self::truncated_place_fields(place);
                let ord = self.next_order();
                if is_pure_field {
                    self.index.record_pure_assign(root, &fields, ord);
                } else {
                    self.index.record_use(root, &fields, ord);
                }
            }
            Stmt::Append { place, value, .. }
            | Stmt::Push { place, value, .. }
            | Stmt::Compound { place, value, .. } => {
                self.visit_place_operands(place);
                let (root, fields, _) = Self::truncated_place_fields(place);
                let ord = self.next_order();
                self.index.record_use(root, &fields, ord);
                self.visit_expr(value);
            }
            Stmt::LetElse {
                scrutinee,
                else_block,
                ..
            } => {
                self.visit_expr(scrutinee);
                self.visit_block(else_block);
            }
            Stmt::ForArray { iterable, body, .. } | Stmt::ForIter { iterable, body, .. } => {
                self.visit_expr(iterable);
                self.visit_block(body);
            }
            Stmt::Expr(e) => self.visit_expr(e),
        }
    }

    fn visit_place_operands(&mut self, place: &Place) {
        match place {
            Place::Local(_) => {}
            Place::StructField { base, .. } | Place::Some(base) => self.visit_place_operands(base),
            Place::Index { base, index } => {
                self.visit_place_operands(base);
                self.visit_expr(index);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one match arm per tir::ExprKind to build the single-pass use index"
    )]
    fn visit_expr(&mut self, expr: &Expr) {
        tick();
        ensure_stack(|| {
            let is_first = self.seen_spans.insert(expr.span);
            match &expr.kind {
                ExprKind::Local(id) => {
                    let ord = self.next_order();
                    self.index.record_use(*id, &[], ord);
                }
                ExprKind::StructField { base, .. } => {
                    if let Some(fp) = MoveWalker::extract_field_path(expr) {
                        let ord = self.next_order();
                        self.index.record_use(fp.root, &fp.fields, ord);
                    } else {
                        self.visit_expr(base);
                    }
                }
                ExprKind::Move { operand }
                | ExprKind::Unary { operand, .. }
                | ExprKind::Convert { operand, .. }
                | ExprKind::Print { operand, .. }
                | ExprKind::Dbg { operand, .. }
                | ExprKind::Panic(operand)
                | ExprKind::Wrap(operand)
                | ExprKind::ToAny(operand)
                | ExprKind::Len(operand)
                | ExprKind::Chars(operand)
                | ExprKind::Bytes(operand)
                | ExprKind::ToBytes { value: operand, .. }
                | ExprKind::FromBytes { bytes: operand, .. }
                | ExprKind::Words(operand)
                | ExprKind::Lines(operand)
                | ExprKind::FromChars(operand) => {
                    self.visit_expr(operand);
                }
                ExprKind::Assert { kind, message, .. } => {
                    match kind {
                        tir::AssertKind::Bool(cond) => self.visit_expr(cond),
                        tir::AssertKind::Compare { lhs, rhs, .. } => {
                            self.visit_expr(lhs);
                            self.visit_expr(rhs);
                        }
                    }
                    if let Some(msg) = message {
                        self.visit_expr(msg);
                    }
                }
                ExprKind::Call { func, args, .. } => {
                    if self.is_move_self_call(*func)
                        && !args.is_empty()
                        && MoveWalker::extract_field_path(&args[0]).is_some()
                    {
                        for arg in &args[1..] {
                            self.visit_expr(arg);
                        }
                        self.visit_expr(&args[0]);
                    } else {
                        for arg in args {
                            self.visit_expr(arg);
                        }
                    }
                }
                ExprKind::CallValue { callee, args, .. } => {
                    self.visit_expr(callee);
                    for arg in args {
                        self.visit_expr(arg);
                    }
                }
                ExprKind::InterfaceCall { args, .. }
                | ExprKind::DynCall { args, .. }
                | ExprKind::Variant { args, .. }
                | ExprKind::Struct { args, .. }
                | ExprKind::File { args, .. }
                | ExprKind::ArrayLit(args) => {
                    for arg in args {
                        self.visit_expr(arg);
                    }
                }
                ExprKind::Interpolate { parts, .. } => {
                    for part in parts {
                        self.visit_expr(part);
                    }
                }
                ExprKind::Compare { operands, .. } | ExprKind::Math { operands, .. } => {
                    for op in operands {
                        self.visit_expr(op);
                    }
                }
                ExprKind::Index { base, index }
                | ExprKind::ArrayFill {
                    value: base,
                    len: index,
                }
                | ExprKind::Binary {
                    lhs: base,
                    rhs: index,
                    ..
                }
                | ExprKind::Concat {
                    lhs: base,
                    rhs: index,
                }
                | ExprKind::Equal {
                    lhs: base,
                    rhs: index,
                    ..
                } => {
                    self.visit_expr(base);
                    self.visit_expr(index);
                }
                ExprKind::Slice {
                    base, start, end, ..
                } => {
                    self.visit_expr(base);
                    if let Some(s) = start {
                        self.visit_expr(s);
                    }
                    if let Some(e) = end {
                        self.visit_expr(e);
                    }
                }
                ExprKind::If {
                    clauses,
                    then_block,
                    else_block,
                    ..
                } => {
                    for clause in clauses {
                        self.visit_expr(clause.expr());
                    }
                    self.visit_block(then_block);
                    if let Some(eb) = else_block {
                        self.visit_block(eb);
                    }
                }
                ExprKind::IfSome {
                    scrutinee,
                    then_block,
                    else_block,
                    ..
                } => {
                    self.visit_expr(scrutinee);
                    self.visit_block(then_block);
                    if let Some(eb) = else_block {
                        self.visit_block(eb);
                    }
                }
                ExprKind::Match {
                    scrutinee, arms, ..
                } => {
                    self.visit_expr(scrutinee);
                    for arm in arms {
                        if let Some(g) = &arm.guard {
                            self.visit_expr(g);
                        }
                        self.visit_block(&arm.body);
                    }
                }
                ExprKind::Is { scrutinee, .. } => {
                    self.visit_expr(scrutinee);
                }
                ExprKind::Loop { body, .. } | ExprKind::Block(body) => {
                    self.visit_block(body);
                }
                ExprKind::Break { value: Some(v), .. } | ExprKind::Return(Some(v)) => {
                    self.visit_expr(v);
                }
                ExprKind::MutCall {
                    call, muts, safe, ..
                } => {
                    if let Some(s) = safe {
                        self.visit_place_operands(&s.place);
                        self.visit_block(&s.lets);
                    }
                    let temp_set: FxHashMap<LocalId, &tir::MutArg> =
                        muts.iter().map(|m| (m.temp, m)).collect();
                    if let ExprKind::Call { func, args, .. } = &call.kind {
                        let defer = self.is_move_self_call(*func)
                            && !args.is_empty()
                            && MoveWalker::extract_field_path(&args[0]).is_some();
                        for (i, arg) in args.iter().enumerate() {
                            if defer && i == 0 {
                                continue;
                            }
                            if let ExprKind::Local(id) = arg.kind
                                && let Some(m) = temp_set.get(&id)
                            {
                                for stmt in &m.setup {
                                    self.visit_stmt(stmt);
                                }
                                continue;
                            }
                            self.visit_expr(arg);
                        }
                        if defer {
                            self.visit_expr(&args[0]);
                        }
                    } else if let ExprKind::CallValue { callee, args, .. } = &call.kind {
                        self.visit_expr(callee);
                        for arg in args {
                            if let ExprKind::Local(id) = arg.kind
                                && let Some(m) = temp_set.get(&id)
                            {
                                for stmt in &m.setup {
                                    self.visit_stmt(stmt);
                                }
                                continue;
                            }
                            self.visit_expr(arg);
                        }
                    } else if let ExprKind::InterfaceCall { args, .. }
                    | ExprKind::DynCall { args, .. } = &call.kind
                    {
                        for arg in args {
                            if let ExprKind::Local(id) = arg.kind
                                && let Some(m) = temp_set.get(&id)
                            {
                                for stmt in &m.setup {
                                    self.visit_stmt(stmt);
                                }
                                continue;
                            }
                            self.visit_expr(arg);
                        }
                    } else {
                        self.visit_expr(call);
                    }
                    // `mut` copy-ins and write-backs run after args inside `call`.
                    if let Some(s) = safe {
                        let (root, fields, _) = Self::truncated_place_fields(&s.place);
                        let ord = self.next_order();
                        self.index.record_use(root, &fields, ord);
                    }
                    for m in muts {
                        if let Some((root, fields)) = Self::truncated_expr_access(&m.read) {
                            let ord = self.next_order();
                            self.index.record_use(root, &fields, ord);
                        }
                        self.visit_expr(&m.read);
                    }
                }
                ExprKind::Pop { place, .. } => {
                    self.visit_place_operands(place);
                    let (root, fields, _) = Self::truncated_place_fields(place);
                    let ord = self.next_order();
                    self.index.record_use(root, &fields, ord);
                }
                ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::Bool(_)
                | ExprKind::Char(_)
                | ExprKind::Str(_)
                | ExprKind::ByteStr(_)
                | ExprKind::None
                | ExprKind::Unit
                | ExprKind::ReadLine
                | ExprKind::TypeName(_)
                | ExprKind::FuncRef { .. }
                | ExprKind::Closure { .. }
                | ExprKind::Break { value: None, .. }
                | ExprKind::Continue { .. }
                | ExprKind::Return(None) => {}
                ExprKind::MainFailed { lines, left_out } => {
                    self.visit_expr(lines);
                    self.visit_expr(left_out);
                }
            }
            if is_first {
                self.index.span_exit_order.insert(expr.span, self.order);
            }
        });
    }
}

fn value_branch_demand(demand: Demand, ty: Type) -> Demand {
    match demand {
        Demand::Return | Demand::Own => demand,
        Demand::OwnPostfix => Demand::Own,
        Demand::Read if ty != Type::UNIT && ty != Type::NEVER => Demand::Own,
        Demand::Read | Demand::Discard => Demand::Discard,
    }
}

fn has_filled_ancestor(mut node: u32, filled: &FxHashSet<u32>, state: &PreState) -> bool {
    while node != NO_NODE {
        if filled.contains(&node) {
            return true;
        }
        node = state.nodes[node as usize].parent;
    }
    false
}

fn replay_pre_jump(
    target: &PreJumpTarget,
    may_empty: &FxHashMap<u32, MoveOrigin>,
    outer: &mut PreState,
    dest: &mut PreJumpTarget,
) {
    if !target.has_jump {
        return;
    }
    let mark = outer.trail.len();
    for (&node, &o) in may_empty {
        tick();
        if !has_filled_ancestor(node, &target.filled_on_all, outer) {
            outer.set_gen_raw(node, Some(o), true);
        }
    }
    for &node in &target.filled_on_all {
        tick();
        outer.clear_gen_subtree(node);
        outer.set_fill_raw(node, outer.current_loop_id, true);
    }
    for (&node, &o) in &target.emptied {
        tick();
        outer.set_gen_raw(node, Some(o), true);
    }
    dest.record_jump(outer);
    outer.rollback(mark);
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn slot_node_and_pre_state_should_cover_overlap_and_gen_edges() {
        assert!(!SlotStep::AnyIndex.is_exact_e0171_match(SlotStep::AnyIndex));
        assert!(SlotStep::Field(0).is_exact_e0171_match(SlotStep::Field(0)));
        assert!(!SlotStep::Field(0).is_exact_e0171_match(SlotStep::Field(1)));

        let mk_slot = |steps: Vec<SlotStep>, move_only: bool, may_be_counted: bool| CallSlot {
            root: LocalId(0),
            steps,
            span: Span::new(0, 1),
            move_only,
            is_move_recv: false,
            may_be_counted,
        };

        let mut trie = SlotNode::default();
        assert!(trie.pop_held(&[], 0, false).is_none());
        // Insert copyable counted entry and move-only child entries under field, lit, and dynamic.
        trie.insert_held(mk_slot(vec![], false, true), 0, false);
        trie.insert_held(mk_slot(vec![SlotStep::Field(0)], true, true), 0, false);
        trie.insert_held(mk_slot(vec![SlotStep::LitIndex(1)], false, true), 0, false);
        trie.insert_held(mk_slot(vec![SlotStep::AnyIndex], false, true), 0, false);
        // `is_move = false` skips copyable entry at root and finds move-only child in subtree.
        assert!(trie.find_held_overlap(&[], 0, false).is_some());
        assert!(trie.find_held_in_subtree(false).is_some());
        // `is_move = true` matches counted copyable entries at root and in lit/dynamic subtrees.
        assert!(trie.find_held_overlap(&[], 0, true).is_some());
        assert!(
            trie.find_held_overlap(&[SlotStep::LitIndex(1)], 0, true)
                .is_some()
        );
        assert!(
            trie.find_held_overlap(&[SlotStep::AnyIndex], 0, true)
                .is_some()
        );
        // Non-matching kind returns `None`.
        let mut copy_only = SlotNode::default();
        copy_only.insert_held(mk_slot(vec![SlotStep::Field(0)], false, false), 0, false);
        assert!(copy_only.find_held_in_subtree(false).is_none());
        assert!(copy_only.find_held_in_subtree(true).is_none());
        // `slot_pair_conflicts` with non-conflicting slots at subtree.
        let mut conflicts = Vec::new();
        insert_and_check_slot(
            &mut copy_only,
            &mk_slot(vec![SlotStep::Field(0)], false, false),
            0,
            &mut conflicts,
        );
        assert!(conflicts.is_empty());

        // `PreState`: out-of-bounds root growth, nested active children, re-empty with fill_id.
        let mut pre = PreState::new(1);
        pre.clear_root(LocalId(4));
        let origin = MoveOrigin {
            span: Span::new(0, 1),
            kind: MoveOriginKind::Branch,
            moved_node: 0,
        };
        let p_a = FieldPath {
            root: LocalId(2),
            fields: vec![0, 1],
        };
        let p_b = FieldPath {
            root: LocalId(2),
            fields: vec![0, 2],
        };
        pre.set_gen(&p_a, origin);
        pre.set_gen(&p_b, origin);
        let node_a = pre.intern(p_a.root, &p_a.fields);
        pre.current_loop_id = 1;
        pre.set_fill_raw(node_a, 1, true);
        // Re-setting same emptied origin while `fill_id != 0` clears `fill_id`.
        pre.set_gen_raw(node_a, Some(origin), true);
        assert_eq!(pre.nodes[node_a as usize].fill_id, 0);
        // Clearing `p_a` leaves `p_b` active, then clearing root removes remaining.
        pre.set_gen_raw(node_a, None, true);
        pre.clear_root(LocalId(2));
        assert_eq!(pre.nodes[pre.roots[2] as usize].emptied_count, 0);
    }

    #[test]
    fn slot_node_should_collapse_indexes_when_collapse_lit_is_true() {
        let mk_slot = |steps: Vec<SlotStep>| CallSlot {
            root: LocalId(0),
            steps,
            span: Span::new(0, 1),
            move_only: true,
            is_move_recv: false,
            may_be_counted: true,
        };

        let mut exact = SlotNode::default();
        let mut collapsed = SlotNode::default();
        let slots = [
            vec![SlotStep::LitIndex(0), SlotStep::Field(0)],
            vec![
                SlotStep::LocalIndex(1),
                SlotStep::LitIndex(0),
                SlotStep::Field(0),
            ],
            vec![SlotStep::LocalIndex(2), SlotStep::Field(0)],
        ];
        for steps in &slots {
            exact.insert_held(mk_slot(steps.clone()), 0, false);
            collapsed.insert_held(mk_slot(steps.clone()), 0, true);
        }
        assert_eq!(exact.dynamics.len(), 1);
        assert_eq!(collapsed.dynamics.len(), 1);
        assert!(collapsed.lit_indexes.is_empty());

        // Exact trie separates disjoint literal indexes and preserves original `LocalIndex` steps.
        assert!(
            exact
                .find_held_overlap(&[SlotStep::LitIndex(1), SlotStep::Field(0)], 0, false)
                .is_some_and(|hit| hit.steps == slots[2])
        );
        assert!(
            exact
                .find_held_overlap(
                    &[
                        SlotStep::LitIndex(0),
                        SlotStep::LitIndex(1),
                        SlotStep::Field(0)
                    ],
                    0,
                    false,
                )
                .is_none()
        );
        // Collapsed trie rejects disjoint fields in `O(depth)` and keeps original `LitIndex` steps.
        assert!(
            collapsed
                .find_held_overlap(&[SlotStep::LocalIndex(9), SlotStep::Field(1)], 0, false)
                .is_none()
        );
        assert!(
            collapsed
                .find_held_overlap(&[SlotStep::LocalIndex(9), SlotStep::Field(0)], 0, false)
                .is_some_and(|hit| hit.steps == slots[0])
        );

        for steps in slots.iter().rev() {
            assert!(exact.pop_held(steps, 0, false).is_some());
            assert!(collapsed.pop_held(steps, 0, true).is_some());
        }
        assert_eq!(exact.entry_count, 0);
        assert_eq!(collapsed.entry_count, 0);
        assert!(exact.dynamics.is_empty());
        assert!(exact.lit_indexes.is_empty());
        assert!(collapsed.dynamics.is_empty());
    }
}
