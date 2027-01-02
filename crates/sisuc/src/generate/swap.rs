//! The join-order check: the members of a join, in the other order. A join must not depend on the
//! order of its members. So a program with no error must still have no error when they swap. The
//! pairs come from the syntax tree of the program, which the clean check already passed.

use std::ops::Range;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::ast::{
    Arg, Arm, BinaryOp, Block, CondClause, Expr, ExprKind, ForSource, Function, Item, Member,
    Pattern, PatternKind, Program, Range as Rng, Stmt, StmtKind, TypeKind,
};
use crate::diagnostic::Severity;
use crate::source::Span;
use crate::symbol::Symbol;
use crate::{lexer, parser};

#[cfg(test)]
thread_local! {
    static VISIT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn tick_visit() {
    VISIT_STEPS.with(|steps| steps.set(steps.get() + 1));
}

/// `program` with the members of each join swapped (`swap_with`), each `??` that can swap included.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn swap_joins(program: &str) -> Option<String> {
    swap_with(program, |_| Vec::new())
}

/// `program` with the members of each join swapped, or None when it has no such join or does not
/// parse. The forms are:
/// - the two blocks of an `if` that has an `else` block; an `if let` keeps its order, because its
///   `else` block cannot see the binding, and an `else if` swaps only the blocks of its inner `if`;
/// - the first and last elements of an array literal;
/// - the first and last arms of a `match` that has no guard. Only the arms with a variant, `None`
///   or a literal as pattern count, so a catch-all arm stays last. The arms swap whole, with
///   their patterns;
/// - the first and last `break` value of a loop. No `break` of the loop may be bare. Neither
///   value may read a name that the loop binds;
/// - the first and last argument that a generic function takes at the places of one type
///   parameter;
/// - the operands of `+`, `*`, `==` and `!=`. The other operators have an order: `-`, `/`, `%`, a
///   comparison, `&&`, `||` and `is`;
/// - the sides of `??`, when neither is a `None`, a literal, an operator or a jump. `??` reads its
///   left side first, and that side must be optional. The syntax does not show two things. Both
///   sides must be optionals of one type. The right side must have a type of its own. So `errors`
///   checks probes (see `coalesce_errors`), and a `??` swaps when its probe has no error.
///
/// A pair that overlaps another is left out. `errors` gets a program. It tells where each error of
/// that program starts.
pub(crate) fn swap_with(
    program: &str,
    mut errors: impl FnMut(&str) -> Vec<usize>,
) -> Option<String> {
    let lexed = lexer::lex(program).ok()?;
    let parsed = parser::parse(lexed, false);
    // A warning, such as the W0007 that the generator writes, does not count.
    let no_error = (parsed.diagnostics.iter()).all(|d| d.severity() != Severity::Error);
    if !no_error || !parsed.checkable {
        return None;
    }
    let mut finder = Finder {
        source: program,
        newlines: program.match_indices('\n').map(|(i, _)| i).collect(),
        generics: FxHashMap::default(),
        untyped_lets: FxHashMap::default(),
        untyped_nones: FxHashSet::default(),
        undo: Vec::new(),
        next_id: 0,
        time: 0,
        read_times: FxHashMap::default(),
        loop_stack: Vec::new(),
        in_interpolate: 0,
        pairs: Vec::new(),
    };
    finder.program(&parsed.program);
    let mut pairs = compatible(finder.pairs);
    let refused = coalesce_errors(program, &pairs, &mut errors);
    let mut index = 0;
    pairs.retain(|_| {
        index += 1;
        !refused.contains(&(index - 1))
    });
    if pairs.is_empty() {
        return None;
    }
    Some(render(program, 0..program.len(), &pairs, &mut 0))
}

/// Two parts of the program that trade places.
struct Pair {
    first: Range<usize>,
    second: Range<usize>,
    /// The whole `a ?? b`, when the pair is the two sides of a `??`.
    coalesce: Option<Range<usize>>,
}

impl Pair {
    /// The three texts that the pair splits its range into.
    fn slots(&self) -> [Range<usize>; 3] {
        [
            self.first.clone(),
            self.first.end..self.second.start,
            self.second.clone(),
        ]
    }

    /// Whether the whole of `inner` lies in one part of `self`.
    fn holds(&self, inner: &Pair) -> bool {
        let hull = inner.first.start..inner.second.end;
        (self.slots().iter()).any(|slot| slot.start <= hull.start && hull.end <= slot.end)
    }
}

/// The pairs of `pairs` that `render` can swap together, an enclosing pair before the pairs inside
/// it. A pair that overlaps one before it is left out. The `break` values of a loop do this when
/// one of them sits in an `if` block that swaps. The pairs are in order of start, an enclosing
/// pair first. So a stack of the open pairs gives the one pair that the next pair must lie in.
/// The time is that of the sort and one walk. No pair is compared with all the others.
fn compatible(mut pairs: Vec<Pair>) -> Vec<Pair> {
    pairs.sort_by_key(|p| (p.first.start, std::cmp::Reverse(p.second.end)));
    let mut kept: Vec<Pair> = Vec::new();
    // The indices into `kept` of the pairs that enclose the next pair, the innermost last.
    let mut open: Vec<usize> = Vec::new();
    for pair in pairs {
        while open
            .last()
            .is_some_and(|&top| kept[top].second.end <= pair.first.start)
        {
            open.pop();
        }
        if open.last().is_none_or(|&top| kept[top].holds(&pair)) {
            open.push(kept.len());
            kept.push(pair);
        }
    }
    kept
}

/// The block that holds the `a ?? b` at `whole` for a probe, with `a` and `b` the two sides of the
/// pair `sides`:
///
/// `({ let join_right = b; let mut join_probe = a ?? b; join_probe = a; join_probe })`
///
/// The parentheses keep a block that ends a function body or a block of an `if` from being a
/// statement (E0081).
///
/// The `let` of `b` has no error only when `b` has a type of its own. So `id(None)`, `first([])`
/// and the `None` of a `Some(None)` fail it. They take their type from `a`, and no type from `a`
/// reaches them on the left. The assignment of `a` has no error only when `a ?? b` has the type
/// of `a`. Then both sides are optionals of one type.
fn probe_block(program: &str, whole: &Range<usize>, sides: &Pair) -> String {
    format!(
        "({{ let join_right = {}; let mut join_probe = {}; join_probe = {}; join_probe }})",
        &program[sides.second.clone()],
        &program[whole.clone()],
        &program[sides.first.clone()],
    )
}

/// The indices into `pairs` of the `??` pairs that the swap must leave as written. The probe of
/// each (see `probe_block`) replaces its `a ?? b`. The probes of the `??` that no other `??` holds
/// go in one program. So do those at each depth below. So `errors` runs once for each depth of
/// nested `??`, on a text of the size of the program. Each probe is a block of its own. An error
/// that starts in a block refuses that probe alone.
///
/// The result of a failed block is silent in the probes that read it. So the check goes on with
/// the blocks that are left, until a check has no error. An error outside every block cannot be
/// told to a probe. Then each probe of that depth is checked alone.
///
/// This is the fifth recorded exception to "A pass is linear in the program" (user, 2026-11-22).
/// The pass runs at most 2C + D checks of a text of O(N) bytes. C is the number of `??` that can
/// swap, and D is how deep they nest. So the time is O((2C + D) * N). The generated programs
/// give few rounds and no error outside a block. The worst inputs are:
/// - a chain of `??` nested on the left, d deep, as in `id(id(a ?? b) ?? b) ?? b`. Each depth
///   holds one `??`, and a refused one costs two checks, the second after its block is gone;
/// - a depth of C probes with an error outside every block. That costs one check of them all and
///   one for each probe.
///
/// `swap_with_should_check_the_probes_within_the_recorded_bound` counts the checks of both.
fn coalesce_errors(
    program: &str,
    pairs: &[Pair],
    errors: &mut impl FnMut(&str) -> Vec<usize>,
) -> FxHashSet<usize> {
    let mut found: Vec<(usize, &Range<usize>)> = (pairs.iter().enumerate())
        .filter_map(|(i, p)| p.coalesce.as_ref().map(|whole| (i, whole)))
        .collect();
    // A `??` holds the `??` after it in the list that start inside it.
    found.sort_by_key(|(_, whole)| (whole.start, std::cmp::Reverse(whole.end)));
    let mut levels: Vec<Vec<(usize, &Range<usize>)>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (i, whole) in found {
        while open.last().is_some_and(|&end| end <= whole.start) {
            open.pop();
        }
        if open.len() == levels.len() {
            levels.push(Vec::new());
        }
        levels[open.len()].push((i, whole));
        open.push(whole.end);
    }
    let mut refused = FxHashSet::default();
    for level in levels {
        let mut left = level;
        // An error in a block stays silent in the blocks that read its result. So the probes that
        // pass are known only when a round has no error. The refused blocks go back to the text
        // that they replaced, and the others are checked again.
        loop {
            let mut text = String::new();
            let (mut at, mut blocks) = (0, Vec::new());
            for &(i, whole) in &left {
                text += &program[at..whole.start];
                let start = text.len();
                text += &probe_block(program, whole, &pairs[i]);
                blocks.push(start..text.len());
                at = whole.end;
            }
            text += &program[at..];
            let starts = errors(&text);
            if starts.is_empty() {
                break;
            }
            let mut here = FxHashSet::default();
            let mut told = true;
            for start in starts {
                // The blocks are in order: the block of an error is the last one that starts at
                // or before it.
                let block = blocks.partition_point(|b| b.start <= start).checked_sub(1);
                match block.filter(|&b| start < blocks[b].end) {
                    Some(b) => {
                        here.insert(left[b].0);
                    }
                    None => told = false,
                }
            }
            if told {
                left.retain(|(i, _)| !here.contains(i));
                refused.extend(here);
                continue;
            }
            for &(i, whole) in &left {
                let alone = format!(
                    "{}{}{}",
                    &program[..whole.start],
                    probe_block(program, whole, &pairs[i]),
                    &program[whole.end..]
                );
                if !errors(&alone).is_empty() {
                    refused.insert(i);
                }
            }
            break;
        }
    }
    refused
}

/// Untyped-local effects collected bottom-up from one subtree.
#[derive(Default)]
struct Effects {
    /// Binding IDs of outer untyped locals settled in this subtree.
    settles: FxHashSet<usize>,
    /// Binding IDs of outer untyped locals read in a type-dependent way in this subtree.
    dep_reads: FxHashSet<usize>,
    /// Binding IDs of outer untyped locals read anywhere in this subtree.
    reads: FxHashSet<usize>,
    /// Binding IDs present in both `settles` and `dep_reads`.
    conflicts: FxHashSet<usize>,
}

impl Effects {
    fn add_settle(&mut self, id: usize) {
        self.settles.insert(id);
        if self.dep_reads.contains(&id) {
            self.conflicts.insert(id);
        }
    }

    fn merge(&mut self, mut other: Effects) {
        merge_set(&mut self.conflicts, &mut other.conflicts);
        insert_intersection(&self.settles, &other.dep_reads, &mut self.conflicts);
        insert_intersection(&other.settles, &self.dep_reads, &mut self.conflicts);
        merge_set(&mut self.settles, &mut other.settles);
        merge_set(&mut self.dep_reads, &mut other.dep_reads);
        merge_set(&mut self.reads, &mut other.reads);
    }

    fn promote_reads(&mut self) {
        insert_intersection(&self.settles, &self.reads, &mut self.conflicts);
        merge_set(&mut self.dep_reads, &mut self.reads);
    }

    fn remove_id(&mut self, id: usize) {
        self.settles.remove(&id);
        self.dep_reads.remove(&id);
        self.reads.remove(&id);
        self.conflicts.remove(&id);
    }
}

fn insert_intersection(a: &FxHashSet<usize>, b: &FxHashSet<usize>, out: &mut FxHashSet<usize>) {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    for &item in small {
        #[cfg(test)]
        tick_visit();
        if big.contains(&item) {
            out.insert(item);
        }
    }
}

fn merge_set<T: Eq + std::hash::Hash>(dst: &mut FxHashSet<T>, src: &mut FxHashSet<T>) {
    if src.is_empty() {
        return;
    }
    if dst.len() < src.len() {
        std::mem::swap(dst, src);
    }
    #[cfg(test)]
    for _ in 0..src.len() {
        tick_visit();
    }
    dst.extend(src.drain());
}

fn sets_intersect<T: Eq + std::hash::Hash>(a: &FxHashSet<T>, b: &FxHashSet<T>) -> bool {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    for item in small {
        #[cfg(test)]
        tick_visit();
        if big.contains(item) {
            return true;
        }
    }
    false
}

/// Whether one side settles an outer untyped local while the other reads it in a type-dependent
/// way.
fn has_pair_conflict(left: &Effects, right: &Effects) -> bool {
    sets_intersect(&left.settles, &right.dep_reads)
        || sets_intersect(&right.settles, &left.dep_reads)
}

/// Whether one member settles an outer untyped local while a different member reads it in a
/// type-dependent way, in O(m + total symbols) time.
fn has_member_conflict(members: &[Effects]) -> bool {
    if members.len() < 2 {
        return false;
    }
    if let [left, right] = members {
        return has_pair_conflict(left, right);
    }
    // `Some(i)` when only member `i` settles the ID; `None` when two or more members settle it.
    let mut settlers: FxHashMap<usize, Option<usize>> = FxHashMap::default();
    for (i, member) in members.iter().enumerate() {
        #[cfg(test)]
        tick_visit();
        for &id in &member.settles {
            #[cfg(test)]
            tick_visit();
            settlers
                .entry(id)
                .and_modify(|owner| *owner = None)
                .or_insert(Some(i));
        }
    }
    if settlers.is_empty() {
        return false;
    }
    for (i, member) in members.iter().enumerate() {
        for &id in &member.dep_reads {
            #[cfg(test)]
            tick_visit();
            if let Some(&owner) = settlers.get(&id)
                && owner != Some(i)
            {
                return true;
            }
        }
    }
    false
}

struct ScopeUndo {
    name: Symbol,
    prev_let: Option<usize>,
    prev_none: bool,
    created_id: Option<usize>,
}

struct BreakInfo {
    span: Span,
    reads_range: (usize, usize),
    in_interpolate: bool,
}

#[derive(Default)]
struct LoopInfo {
    has_bare_break: bool,
    first: Option<BreakInfo>,
    last: Option<BreakInfo>,
    in_break: usize,
    bound_names: FxHashSet<Symbol>,
}

/// Finds the pairs of one program in a single bottom-up pass.
struct Finder<'a> {
    source: &'a str,
    /// Sorted byte offsets of `\n` in the program for O(log n) multiline span checks.
    newlines: Vec<usize>,
    /// The generic functions that the program declares, by name.
    generics: FxHashMap<Symbol, &'a Function>,
    /// Visible untyped `let` locals in enclosing scopes, mapped to unique binding IDs.
    untyped_lets: FxHashMap<Symbol, usize>,
    /// Visible untyped `let` locals initialized with `None` in enclosing scopes.
    untyped_nones: FxHashSet<Symbol>,
    /// Undo log for scope entry and exit.
    undo: Vec<ScopeUndo>,
    next_id: usize,
    /// Monotonic read clock incremented at each `ExprKind::Name`.
    time: usize,
    /// Strictly increasing read timestamps for each referenced name.
    read_times: FxHashMap<Symbol, Vec<usize>>,
    /// Enclosing loops: `Some` for a value `loop`, `None` for `while`, `while let` and `for`.
    loop_stack: Vec<Option<LoopInfo>>,
    /// Nesting depth inside `ExprKind::Interpolate`, where swapped expressions must stay one line.
    in_interpolate: usize,
    pairs: Vec<Pair>,
}

impl<'a> Finder<'a> {
    fn program(&mut self, program: &'a Program) {
        for item in &program.items {
            if let Item::Function(f) = item
                && !f.type_params.is_empty()
            {
                self.generics.insert(f.name.name, f);
            }
        }
        for item in &program.items {
            match item {
                Item::Function(f) => drop(self.visit_block(&f.body)),
                Item::Struct(s) => self.members(&s.members),
                Item::Enum(e) => self.methods(&e.methods),
                Item::Extend(e) => self.methods(&e.methods),
                Item::Const(c) => drop(self.visit_expr(&c.value)),
                Item::Alias(_) | Item::Interface(_) => {}
            }
        }
    }

    fn methods(&mut self, methods: &'a [Function]) {
        for f in methods {
            drop(self.visit_block(&f.body));
        }
    }

    fn members(&mut self, members: &'a [Member]) {
        for member in members {
            if let Member::Method(f) = member {
                drop(self.visit_block(&f.body));
            }
        }
    }

    fn add(&mut self, first: Span, second: Span) -> &mut Pair {
        self.pairs.push(Pair {
            first: first.range(),
            second: second.range(),
            coalesce: None,
        });
        self.pairs
            .last_mut()
            .expect("pushed pair should be present")
    }

    fn record_loop_binding(&mut self, name: Symbol) {
        if let Some(Some(info)) = self.loop_stack.last_mut()
            && info.in_break == 0
        {
            info.bound_names.insert(name);
        }
    }

    fn bind_untyped(&mut self, name: Symbol, is_none: bool) {
        let id = self.next_id;
        self.next_id += 1;
        let prev_let = self.untyped_lets.insert(name, id);
        let prev_none = if is_none {
            !self.untyped_nones.insert(name)
        } else {
            self.untyped_nones.remove(&name)
        };
        self.record_loop_binding(name);
        self.undo.push(ScopeUndo {
            name,
            prev_let,
            prev_none,
            created_id: Some(id),
        });
    }

    fn shadow_name(&mut self, name: Symbol) {
        let prev_let = self.untyped_lets.remove(&name);
        let prev_none = self.untyped_nones.remove(&name);
        self.record_loop_binding(name);
        self.undo.push(ScopeUndo {
            name,
            prev_let,
            prev_none,
            created_id: None,
        });
    }

    fn restore_scope(&mut self, mark: usize, eff: &mut Effects) {
        for entry in self.undo.drain(mark..).rev() {
            match entry.prev_let {
                Some(id) => {
                    self.untyped_lets.insert(entry.name, id);
                }
                None => {
                    self.untyped_lets.remove(&entry.name);
                }
            }
            if entry.prev_none {
                self.untyped_nones.insert(entry.name);
            } else {
                self.untyped_nones.remove(&entry.name);
            }
            if let Some(id) = entry.created_id {
                eff.remove_id(id);
            }
        }
    }

    fn visit_block(&mut self, b: &'a Block) -> Effects {
        let mark = self.undo.len();
        let mut eff = Effects::default();
        for s in &b.stmts {
            eff.merge(self.visit_stmt(s));
        }
        self.restore_scope(mark, &mut eff);
        eff
    }

    fn visit_stmt(&mut self, s: &'a Stmt) -> Effects {
        match &s.kind {
            StmtKind::Let { name, ty, init, .. } => {
                let mut eff = self.visit_expr(init);
                if ty.is_some()
                    && let ExprKind::Name(src) = &init.kind
                    && let Some(&id) = self.untyped_lets.get(src)
                {
                    eff.add_settle(id);
                }
                if ty.is_none() {
                    self.bind_untyped(name.name, is_open_none(init));
                } else {
                    self.shadow_name(name.name);
                }
                eff
            }
            StmtKind::LetElse {
                pattern,
                value,
                else_block,
                ..
            } => {
                let mut eff = self.visit_expr(value);
                if let Some(block) = else_block {
                    eff.merge(self.visit_block(block));
                }
                let mut names = Vec::new();
                collect_pattern_names(pattern, &mut names);
                for &name in &names {
                    self.shadow_name(name);
                }
                eff
            }
            StmtKind::While { clauses, body, .. } => {
                self.loop_stack.push(None);
                let mut eff = Effects::default();
                let mark = self.undo.len();
                let mut names = Vec::new();
                for clause in clauses {
                    match clause {
                        CondClause::Cond(cond) => eff.merge(self.visit_expr(cond)),
                        CondClause::Let { pattern, value, .. } => {
                            eff.merge(self.visit_expr(value));
                            collect_pattern_names(pattern, &mut names);
                            for &name in &names {
                                self.shadow_name(name);
                            }
                            names.clear();
                        }
                    }
                }
                let mut body_eff = self.visit_block(body);
                self.restore_scope(mark, &mut body_eff);
                eff.merge(body_eff);
                self.loop_stack.pop();
                eff
            }
            StmtKind::For {
                name, source, body, ..
            } => {
                self.loop_stack.push(None);
                let mut eff = match source {
                    ForSource::Array(e) => self.visit_expr(e),
                    ForSource::Range(r) => self.visit_range(r),
                };
                let mark = self.undo.len();
                self.shadow_name(name.name);
                let mut body_eff = self.visit_block(body);
                self.restore_scope(mark, &mut body_eff);
                eff.merge(body_eff);
                self.loop_stack.pop();
                eff
            }
            StmtKind::Assign { target, value } | StmtKind::CompoundAssign { target, value, .. } => {
                let mut eff = self.visit_expr(target);
                if let Some(root) = root_name(target)
                    && let Some(&id) = self.untyped_lets.get(&root)
                {
                    eff.add_settle(id);
                }
                eff.merge(self.visit_expr(value));
                eff
            }
            StmtKind::Expr(e) => self.visit_expr(e),
        }
    }

    fn visit_range(&mut self, r: &'a Rng) -> Effects {
        let mut eff = Effects::default();
        if let Some(start) = &r.start {
            eff.merge(self.visit_expr(start));
        }
        if let Some(end) = &r.end {
            eff.merge(self.visit_expr(end));
        }
        eff
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive ExprKind match for swap effects"
    )]
    fn visit_expr(&mut self, e: &'a Expr) -> Effects {
        #[cfg(test)]
        tick_visit();
        match &e.kind {
            ExprKind::Int { .. }
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Byte(_)
            | ExprKind::ByteStr(_)
            | ExprKind::Str(_)
            | ExprKind::Applied { .. }
            | ExprKind::SelfValue
            | ExprKind::NoneLit
            | ExprKind::Continue { .. } => Effects::default(),
            ExprKind::Closure(closure) => {
                // Closure bodies cannot jump to an enclosing loop and shadow outer names with
                // params.
                let saved_loops = std::mem::take(&mut self.loop_stack);
                let mark = self.undo.len();
                for param in &closure.params {
                    self.shadow_name(param.name.name);
                }
                let mut eff = self.visit_expr(&closure.body);
                self.restore_scope(mark, &mut eff);
                self.loop_stack = saved_loops;
                eff
            }
            ExprKind::Name(name) => {
                let mut eff = Effects::default();
                if let Some(&id) = self.untyped_lets.get(name) {
                    eff.reads.insert(id);
                }
                self.time += 1;
                self.read_times.entry(*name).or_default().push(self.time);
                eff
            }
            ExprKind::Interpolate(parts) => {
                self.in_interpolate += 1;
                let eff = self.visit_exprs(parts.iter().map(|p| &p.value));
                self.in_interpolate -= 1;
                eff
            }
            ExprKind::Todo { args, .. } => self.visit_exprs(args.iter().map(|a| &a.value)),
            ExprKind::Call { callee, args, .. } => self.visit_call(callee.name, args),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.visit_method_call(receiver, method.name.as_str(), args),
            ExprKind::Field { base, .. } => {
                let mut eff = self.visit_expr(base);
                eff.promote_reads();
                eff
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::Move { operand, .. }
            | ExprKind::Fail { operand, .. }
            | ExprKind::Try { operand, .. } => self.visit_expr(operand),
            ExprKind::Binary { op, lhs, rhs, .. } => self.visit_binary(*op, lhs, rhs),
            ExprKind::Coalesce { lhs, rhs, .. } => self.visit_coalesce(e.span, lhs, rhs),
            ExprKind::Compare { operands, .. } => self.visit_exprs(operands),
            ExprKind::ArrayLit(items) => self.visit_array_lit(items),
            ExprKind::ArrayFill { value, len } => {
                let mut eff = self.visit_expr(value);
                eff.merge(self.visit_expr(len));
                eff
            }
            ExprKind::Index { base, index } => {
                let mut eff = self.visit_expr(base);
                if !matches!(base.kind, ExprKind::Name(_)) {
                    eff.promote_reads();
                }
                eff.merge(self.visit_expr(index));
                eff
            }
            ExprKind::Range(r) => self.visit_range(r),
            ExprKind::If {
                clauses,
                then_block,
                else_block,
            } => match clauses.as_slice() {
                [CondClause::Cond(cond)] => self.visit_if(cond, then_block, else_block.as_ref()),
                [CondClause::Let { pattern, value, .. }] => {
                    self.visit_if_let(pattern, value, then_block, else_block.as_ref())
                }
                _ => {
                    let mut eff = Effects::default();
                    let mark = self.undo.len();
                    let mut names = Vec::new();
                    for clause in clauses {
                        match clause {
                            CondClause::Cond(cond) => eff.merge(self.visit_expr(cond)),
                            CondClause::Let { pattern, value, .. } => {
                                eff.merge(self.visit_expr(value));
                                collect_pattern_names(pattern, &mut names);
                                for &name in &names {
                                    self.shadow_name(name);
                                }
                                names.clear();
                            }
                        }
                    }
                    let mut then_eff = self.visit_block(then_block);
                    self.restore_scope(mark, &mut then_eff);
                    eff.merge(then_eff);
                    if let Some(eb) = else_block {
                        eff.merge(self.visit_block(eb));
                    }
                    eff
                }
            },
            ExprKind::DotVariant { args, .. } => {
                let mut eff = Effects::default();
                if let Some((args, _)) = args {
                    for arg in args {
                        eff.merge(self.visit_expr(&arg.value));
                    }
                }
                eff
            }
            ExprKind::Is { scrutinee, .. } => self.visit_expr(scrutinee),
            ExprKind::Match {
                scrutinee, arms, ..
            } => self.visit_match(scrutinee, arms),
            ExprKind::Loop { body, .. } => self.visit_loop(body),
            ExprKind::Block(body) => self.visit_block(body),
            ExprKind::Return { value, .. } => value
                .as_deref()
                .map_or_else(Effects::default, |v| self.visit_expr(v)),
            ExprKind::Break { label, value, .. } => {
                self.visit_break(label.is_some(), value.as_deref())
            }
        }
    }

    fn visit_exprs(&mut self, exprs: impl IntoIterator<Item = &'a Expr>) -> Effects {
        let mut eff = Effects::default();
        for expr in exprs {
            eff.merge(self.visit_expr(expr));
        }
        eff
    }

    fn visit_break(&mut self, labeled: bool, value: Option<&'a Expr>) -> Effects {
        if !labeled && let Some(Some(info)) = self.loop_stack.last_mut() {
            info.in_break += 1;
        }
        let start = self.time;
        let val_eff = value.map_or_else(Effects::default, |v| self.visit_expr(v));
        let end = self.time;
        if !labeled && let Some(Some(info)) = self.loop_stack.last_mut() {
            info.in_break -= 1;
            if let Some(v) = value {
                let break_info = BreakInfo {
                    span: v.span,
                    reads_range: (start, end),
                    in_interpolate: self.in_interpolate > 0,
                };
                if info.first.is_none() {
                    info.first = Some(break_info);
                } else {
                    info.last = Some(break_info);
                }
            } else {
                info.has_bare_break = true;
            }
        }
        val_eff
    }

    fn visit_call(&mut self, callee: Symbol, args: &'a [Arg]) -> Effects {
        let builtin = matches!(callee.as_str(), "print" | "dbg");
        let mut arg_effects = Vec::with_capacity(args.len());
        for arg in args {
            let mut eff = self.visit_expr(&arg.value);
            if let ExprKind::Name(src) = &arg.value.kind
                && let Some(&id) = self.untyped_lets.get(src)
                && (arg.mut_keyword.is_some() || !builtin)
            {
                eff.add_settle(id);
            }
            arg_effects.push(eff);
        }
        if let Some(f) = self.generics.get(&callee)
            && let Some((i, j)) = one_type_parameter(f, args)
            && !has_member_conflict(&arg_effects)
        {
            self.add(args[i].value.span, args[j].value.span);
        }
        let mut combined = Effects::default();
        for eff in arg_effects {
            combined.merge(eff);
        }
        combined
    }

    fn visit_method_call(&mut self, receiver: &'a Expr, method: &str, args: &'a [Arg]) -> Effects {
        let mut eff = self.visit_expr(receiver);
        if matches!(method, "push" | "pop" | "clear" | "remove" | "insert") {
            if let Some(root) = root_name(receiver)
                && let Some(&id) = self.untyped_lets.get(&root)
            {
                eff.add_settle(id);
            }
            // Still check an inner indexed/field receiver such as `v[0].push(1)`.
            if !matches!(receiver.kind, ExprKind::Name(_)) {
                eff.promote_reads();
            }
        } else {
            let allow_bare = matches!(
                method,
                "len" | "is_empty" | "is_none" | "is_some" | "reverse"
            );
            if !(allow_bare && matches!(receiver.kind, ExprKind::Name(_))) {
                eff.promote_reads();
            }
        }
        for arg in args {
            eff.merge(self.visit_expr(&arg.value));
        }
        eff
    }

    fn visit_binary(&mut self, op: BinaryOp, lhs: &'a Expr, rhs: &'a Expr) -> Effects {
        let mut left_eff = self.visit_expr(lhs);
        let mut right_eff = self.visit_expr(rhs);
        for (side, eff) in [(lhs, &mut left_eff), (rhs, &mut right_eff)] {
            if matches!(
                side.kind,
                ExprKind::Index { .. } | ExprKind::Field { .. } | ExprKind::MethodCall { .. }
            ) {
                eff.promote_reads();
            }
        }
        if matches!(
            op,
            BinaryOp::Add | BinaryOp::Mul | BinaryOp::Eq | BinaryOp::Ne
        ) && Self::moves(lhs, rhs, |side| same_level(side, op))
            && !has_pair_conflict(&left_eff, &right_eff)
        {
            self.add(lhs.span, rhs.span);
        }
        left_eff.merge(right_eff);
        left_eff
    }

    fn visit_coalesce(&mut self, span: Span, lhs: &'a Expr, rhs: &'a Expr) -> Effects {
        let mut left_eff = self.visit_expr(lhs);
        if !matches!(lhs.kind, ExprKind::Name(_)) {
            left_eff.promote_reads();
        }
        let right_eff = self.visit_expr(rhs);
        if Self::moves(lhs, rhs, |side| {
            matches!(side.kind, ExprKind::Coalesce { .. }) || not_optional(side)
        }) {
            let rhs_open_none =
                matches!(&rhs.kind, ExprKind::Name(n) if self.untyped_nones.contains(n));
            if !rhs_open_none && !has_pair_conflict(&left_eff, &right_eff) {
                self.add(lhs.span, rhs.span).coalesce = Some(span.range());
            }
        }
        left_eff.merge(right_eff);
        left_eff
    }

    fn visit_array_lit(&mut self, items: &'a [Expr]) -> Effects {
        let mut item_effects = Vec::with_capacity(items.len());
        for item in items {
            item_effects.push(self.visit_expr(item));
        }
        if let [first, .., last] = items
            && !has_member_conflict(&item_effects)
        {
            self.add(first.span, last.span);
        }
        let mut combined = Effects::default();
        for eff in item_effects {
            combined.merge(eff);
        }
        combined
    }

    fn visit_if(
        &mut self,
        cond: &'a Expr,
        then_block: &'a Block,
        else_block: Option<&'a Block>,
    ) -> Effects {
        let mut eff = self.visit_expr(cond);
        let then_eff = self.visit_block(then_block);
        if let Some(else_block) = else_block {
            let else_eff = self.visit_block(else_block);
            // `else if` has an `else` block that holds the inner `if`, and no `{` of its own.
            if self.source[else_block.span.range()].starts_with('{')
                && !has_pair_conflict(&then_eff, &else_eff)
            {
                self.add(then_block.span, else_block.span);
            }
            eff.merge(then_eff);
            eff.merge(else_eff);
        } else {
            eff.merge(then_eff);
        }
        eff
    }

    fn visit_if_let(
        &mut self,
        pattern: &'a Pattern,
        value: &'a Expr,
        then_block: &'a Block,
        else_block: Option<&'a Block>,
    ) -> Effects {
        let mut eff = self.visit_expr(value);
        let mark = self.undo.len();
        let mut names = Vec::new();
        collect_pattern_names(pattern, &mut names);
        for &name in &names {
            self.shadow_name(name);
        }
        let mut then_eff = self.visit_block(then_block);
        self.restore_scope(mark, &mut then_eff);
        eff.merge(then_eff);
        if let Some(else_block) = else_block {
            eff.merge(self.visit_block(else_block));
        }
        eff
    }

    fn visit_match(&mut self, scrutinee: &'a Expr, arms: &'a [Arm]) -> Effects {
        let mut eff = self.visit_expr(scrutinee);
        let mut arm_effects = Vec::with_capacity(arms.len());
        for arm in arms {
            let mark = self.undo.len();
            let mut names = Vec::new();
            collect_pattern_names(&arm.pattern, &mut names);
            for &name in &names {
                self.shadow_name(name);
            }
            let mut arm_eff = Effects::default();
            if let Some(guard) = &arm.guard {
                arm_eff.merge(self.visit_expr(guard));
            }
            arm_eff.merge(self.visit_expr(&arm.body));
            self.restore_scope(mark, &mut arm_eff);
            arm_effects.push(arm_eff);
        }
        if arms.iter().all(|a| a.guard.is_none()) && !has_member_conflict(&arm_effects) {
            let mut plain = arms.iter().filter(|a| {
                matches!(
                    a.pattern.kind,
                    PatternKind::Variant { .. } | PatternKind::None | PatternKind::Literal(_)
                )
            });
            if let (Some(first), Some(last)) = (plain.next(), plain.next_back()) {
                let whole = |arm: &Arm| Span::new(arm.pattern.span.start(), arm.body.span.end());
                self.add(whole(first), whole(last));
            }
        }
        for arm_eff in arm_effects {
            eff.merge(arm_eff);
        }
        eff
    }

    fn reads_any_bound(
        &self,
        bound_names: &FxHashSet<Symbol>,
        (start, end): (usize, usize),
    ) -> bool {
        if start == end {
            return false;
        }
        for sym in bound_names {
            #[cfg(test)]
            tick_visit();
            if let Some(times) = self.read_times.get(sym) {
                let lo = times.partition_point(|&t| t <= start);
                if times.get(lo).is_some_and(|&t| t <= end) {
                    return true;
                }
            }
        }
        false
    }

    fn visit_loop(&mut self, body: &'a Block) -> Effects {
        self.loop_stack.push(Some(LoopInfo::default()));
        let body_eff = self.visit_block(body);
        let info = self
            .loop_stack
            .pop()
            .flatten()
            .expect("pushed loop frame should stay on `loop_stack`");
        let breaks_line = |b: &BreakInfo| {
            let i = self.newlines.partition_point(|&pos| pos < b.span.start());
            self.newlines.get(i).is_some_and(|&pos| pos < b.span.end())
        };
        if !info.has_bare_break
            && let (Some(first), Some(last)) = (&info.first, &info.last)
            && !(first.in_interpolate && breaks_line(last))
            && !(last.in_interpolate && breaks_line(first))
            && !self.reads_any_bound(&info.bound_names, first.reads_range)
            && !self.reads_any_bound(&info.bound_names, last.reads_range)
            && body_eff.conflicts.is_empty()
        {
            self.add(first.span, last.span);
        }
        body_eff
    }

    /// Whether the operands `lhs` and `rhs` of an operator can trade places without a change of
    /// how the text groups: neither is a jump, which takes all that follows it, and neither is one
    /// that `not_swapped` names. The right side may not start with a block, which would start a
    /// statement.
    fn moves(lhs: &Expr, rhs: &Expr, not_swapped: impl Fn(&Expr) -> bool) -> bool {
        let block = |e: &Expr| {
            matches!(
                e.kind,
                ExprKind::If { .. }
                    | ExprKind::Match { .. }
                    | ExprKind::Loop { .. }
                    | ExprKind::Block(_)
            )
        };
        ![lhs, rhs]
            .into_iter()
            .any(|e| e.is_jump() || not_swapped(e))
            && !block(rhs)
    }
}

fn collect_pattern_names(pattern: &Pattern, out: &mut Vec<Symbol>) {
    match &pattern.kind {
        PatternKind::Name(name) => out.push(name.name),
        PatternKind::Variant { fields, .. } | PatternKind::Or(fields) => {
            for field in fields {
                collect_pattern_names(field, out);
            }
        }
        PatternKind::Wild
        | PatternKind::None
        | PatternKind::Literal(_)
        | PatternKind::Range { .. } => {}
    }
}

fn root_name(mut e: &Expr) -> Option<Symbol> {
    loop {
        match &e.kind {
            ExprKind::Name(n) => return Some(*n),
            ExprKind::Index { base, .. } | ExprKind::Field { base, .. } => e = base,
            _ => return None,
        }
    }
}

/// How tightly `op` binds: operators of one level group with their neighbour on the left.
fn level(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Or => 1,
        BinaryOp::And => 2,
        BinaryOp::Eq | BinaryOp::Ne => 3,
        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor | BinaryOp::Shl | BinaryOp::Shr => 6,
        BinaryOp::Add | BinaryOp::Sub => 7,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => 8,
    }
}

/// Whether `side` is an operator of the level of `op`, which would group in another way beside
/// the other side. A parenthesized one is too.
fn same_level(side: &Expr, op: BinaryOp) -> bool {
    matches!(&side.kind, ExprKind::Binary { op: other, .. } if level(*other) == level(op))
}

/// Whether `e` has a form that is never an optional, or that no type comes from: a `None` takes
/// the type of its other side, and `??` reads its left side first.
fn not_optional(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::NoneLit
            | ExprKind::Int { .. }
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Byte(_)
            | ExprKind::ByteStr(_)
            | ExprKind::Str(_)
            | ExprKind::Interpolate(_)
            | ExprKind::Unary { .. }
            | ExprKind::Move { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Compare { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::ArrayFill { .. }
            | ExprKind::Range(_)
    )
}

/// The first and last place of `f` that a call with `args` fills with a value of one type
/// parameter of `f`. Each place has the type `T` or `T?`. None when no type parameter has two
/// places.
fn one_type_parameter(f: &Function, args: &[Arg]) -> Option<(usize, usize)> {
    if f.params.len() != args.len() {
        return None;
    }
    let place = |at: usize| match &f.params[at].ty.kind {
        TypeKind::Name(name)
            if f.params[at].mode == crate::ast::ParamMode::Plain
                && args[at].mut_keyword.is_none()
                && f.type_params.iter().any(|t| t.name.name == *name) =>
        {
            Some((*name, f.params[at].ty.optional))
        }
        _ => None,
    };
    (0..args.len()).find_map(|first| {
        let own = place(first)?;
        let last = (first + 1..args.len())
            .rev()
            .find(|&at| place(at) == Some(own))?;
        Some((first, last))
    })
}

fn is_open_none(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::NoneLit => true,
        ExprKind::DotVariant {
            name, args: None, ..
        } if name.name.as_str() == "None" => true,
        ExprKind::Field { base, name, .. } => {
            matches!(&base.kind, ExprKind::Name(n) if n.as_str() == "Option")
                && name.name.as_str() == "None"
        }
        _ => false,
    }
}

/// The text of `range` of `program` with each pair from `pairs[*next]` on that starts in it
/// swapped, the pairs inside each part swapped too. `pairs` is in order of start, an enclosing
/// pair first, and two pairs either nest or do not overlap.
fn render(program: &str, range: Range<usize>, pairs: &[Pair], next: &mut usize) -> String {
    let mut out = String::new();
    let mut at = range.start;
    while let Some(pair) = pairs.get(*next).filter(|p| p.first.start < range.end) {
        let (a, b) = (pair.first.clone(), pair.second.clone());
        *next += 1;
        out += &program[at..a.start];
        let first = render(program, a.clone(), pairs, next);
        let between = render(program, a.end..b.start, pairs, next);
        let second = render(program, b.clone(), pairs, next);
        out += &second;
        out += &between;
        out += &first;
        at = b.end;
    }
    out += &program[at..range.end];
    out
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{swap_joins, swap_with};

    /// `swap_joins` of `program`, which holds the statements of a `main` unless it starts with an
    /// item. The text that comes back is that of `program`.
    fn swap(program: &str) -> Option<String> {
        if program.starts_with("fn ") {
            return swap_joins(program);
        }
        let (head, tail) = ("fn main() {\n", "}\n");
        let swapped = swap_joins(&format!("{head}{program}{tail}"))?;
        let body = swapped.strip_prefix(head)?;
        Some(body.strip_suffix(tail)?.to_string())
    }

    fn swapped(program: &str) -> String {
        swap(program).unwrap_or_else(|| program.to_string())
    }

    #[test]
    fn swap_joins_should_swap_the_blocks_of_an_if() {
        assert_eq!(
            swapped("let x = if c { 1 } else { None }\n"),
            "let x = if c { None } else { 1 }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_the_first_and_last_elements_of_an_array() {
        assert_eq!(swapped("f([a, g(b, c), d])\n"), "f([d, g(b, c), a])\n");
    }

    #[test]
    fn swap_joins_should_swap_inside_each_swapped_part() {
        assert_eq!(
            swapped("if c { [1, None] } else { if d { [x, y] } else { z } }\n"),
            "if c { if d { z } else { [y, x] } } else { [None, 1] }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_only_the_inner_if_of_an_else_if() {
        assert_eq!(
            swapped("if a { 1 } else if b { 2 } else { 3 }\n"),
            "if a { 1 } else if b { 3 } else { 2 }\n"
        );
    }

    #[test]
    fn swap_joins_should_leave_other_forms_as_written() {
        let program =
            "if let Some(v) = o { v } else { 0 }\nlet xs: [i64] = [0; 3]\nxs[0]\nif c { 1 }\n[1]\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_leave_an_array_type_as_written() {
        let program = "fn f(x: [Pair<i64, u8>]) {}\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_leave_a_match_guard_as_written() {
        let program = "match n { v if v > 0 => 1; _ => 2 }\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_read_a_bracket_in_a_condition() {
        assert_eq!(
            swapped("if xs[(i)] < 1 { a } else { b }\n"),
            "if xs[(i)] < 1 { b } else { a }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_an_array_literal_that_holds_a_less_than() {
        assert_eq!(
            swapped("fn main() {\n    let xs = [1 < 2, false]\n}\n"),
            "fn main() {\n    let xs = [false, 1 < 2]\n}\n"
        );
    }

    #[test]
    fn swap_joins_should_ignore_a_trailing_comma() {
        assert_eq!(swapped("[1, 2,]\n"), "[2, 1,]\n");
    }

    #[test]
    fn swap_joins_should_keep_a_comma_inside_a_call_in_its_element() {
        assert_eq!(swapped("[f(a, b), c]\n"), "[c, f(a, b)]\n");
    }

    #[test]
    fn swap_joins_should_swap_the_fills_of_an_array_literal() {
        assert_eq!(swapped("[[0; 2], [1; 3]]\n"), "[[1; 3], [0; 2]]\n");
    }

    #[test]
    fn swap_joins_should_swap_an_if_whose_condition_is_an_if() {
        assert_eq!(
            swapped("if (if c { true } else { false }) { a } else { b }\n"),
            "if (if c { false } else { true }) { b } else { a }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_an_if_in_a_condition() {
        assert_eq!(
            swapped("if if c { true } else { false } { 1 } else { 2 }\n"),
            "if if c { false } else { true } { 2 } else { 1 }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_an_if_after_a_match_guard() {
        assert_eq!(
            swapped("match n { v if v > 0 => if c { 1 } else { 2 }; _ => 3 }\n"),
            "match n { v if v > 0 => if c { 2 } else { 1 }; _ => 3 }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_an_if_whose_condition_is_a_match() {
        assert_eq!(
            swapped("if (match n { _ => true }) { a } else { b }\n"),
            "if (match n { _ => true }) { b } else { a }\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_the_arms_of_a_match() {
        assert_eq!(
            swapped("match n {\n    Some(v) => v\n    None => 0\n}\n"),
            "match n {\n    None => 0\n    Some(v) => v\n}\n"
        );
        // A catch-all arm stays last: before another arm it would hide that arm.
        assert_eq!(
            swapped("match n { 1 => a; 2 => b; _ => c }\n"),
            "match n { 2 => b; 1 => a; _ => c }\n"
        );
    }

    #[test]
    fn swap_joins_should_leave_a_guarded_match_as_written() {
        assert_eq!(
            swap("match n { 1 => a; 2 => b; v if v > 3 => c; _ => d }\n"),
            None
        );
    }

    #[test]
    fn swap_joins_should_swap_the_break_values_of_a_loop() {
        assert_eq!(
            swapped("let x = loop {\n    if c { break a }\n    break 1\n}\n"),
            "let x = loop {\n    if c { break 1 }\n    break a\n}\n"
        );
    }

    #[test]
    fn swap_joins_should_drop_a_pair_that_overlaps_an_earlier_one() {
        // The `break` values `a` and `1` would swap through the blocks of the `if`, which swap too.
        assert_eq!(
            swapped("let x = loop {\n    if c { break a } else { 0 }\n    break 1\n}\n"),
            "let x = loop {\n    if c { 0 } else { break a }\n    break 1\n}\n"
        );
    }

    #[test]
    fn swap_joins_should_leave_a_break_value_that_reads_a_binding_of_the_loop_as_written() {
        let program = "let x = loop {\n    if let Some(v) = o { break v }\n    break 1\n}\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_not_move_a_multiline_break_into_an_interpolation() {
        // GIVEN a loop with a multiline break and a break inside a string interpolation
        let last_in_interp = "let x = loop {\n    if c { break ({\n        let y = 1\n        y\n    }) }\n    print(\"{break 1}\")\n}\n";
        let first_in_interp = "let x = loop {\n    if c { print(\"{break 1}\") }\n    break ({\n        let y = 1\n        y\n    })\n}\n";
        // WHEN swap_joins runs
        // THEN neither direction moves a multiline break into the interpolation
        assert_eq!(swap(last_in_interp), None);
        assert_eq!(swap(first_in_interp), None);
    }

    #[test]
    fn swap_joins_should_swap_the_arguments_of_one_type_parameter() {
        let program = "fn pick<T, U>(a: T, b: U, c: T) -> T { a }\nfn main() {\n    let x = pick(i, 2, 1)\n}\n";
        assert_eq!(
            swap(program).as_deref(),
            Some(
                "fn pick<T, U>(a: T, b: U, c: T) -> T { a }\nfn main() {\n    let x = pick(1, 2, i)\n}\n"
            )
        );
    }

    #[test]
    fn swap_joins_should_leave_arguments_of_different_type_parameters_as_written() {
        let program =
            "fn two<T, U>(a: T, b: U) -> T { a }\nfn main() {\n    let x = two(i, 2)\n}\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_swap_the_operands_of_a_commutative_operator() {
        assert_eq!(
            swapped("let x = a + 1\nlet y = a * 2\nlet z = a == 3\nlet w = a != 4\n"),
            "let x = 1 + a\nlet y = 2 * a\nlet z = 3 == a\nlet w = 4 != a\n"
        );
    }

    #[test]
    fn swap_joins_should_leave_the_other_operators_as_written() {
        let program = "let x = a - b\nlet y = a / b\nlet z = a % b\nlet u = a < b\nlet v = a && b\nlet w = a || b\nlet t = a is b\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_swap_the_sides_of_a_coalesce_of_two_optionals() {
        assert_eq!(swapped("let x = a ?? b\n"), "let x = b ?? a\n");
    }

    /// `swap_with` where `errors` tells that a probe has an error at `at` of its text, or none.
    const PAIR: &str = "fn main() {\n    let x = a ?? b\n}\n";

    #[test]
    fn swap_with_should_leave_a_coalesce_that_the_probe_refuses_as_written() {
        assert_eq!(swap_with(PAIR, |_| vec![0]), None);
    }

    #[test]
    fn swap_with_should_give_the_probe_the_coalesce_in_a_block_that_checks_both_sides() {
        let mut probes = Vec::new();
        let swapped = swap_with(PAIR, |probe| {
            probes.push(probe.to_string());
            Vec::new()
        });
        assert_eq!(
            probes,
            [
                "fn main() {\n    let x = ({ let join_right = b; let mut join_probe = a ?? b; join_probe = a; join_probe })\n}\n"
            ]
        );
        assert_eq!(
            swapped.as_deref(),
            Some("fn main() {\n    let x = b ?? a\n}\n")
        );
    }

    #[test]
    fn swap_with_should_check_the_coalesces_of_one_depth_in_one_probe() {
        let program =
            "fn main() {\n    let x = a ?? b\n    let y = c ?? d\n    let z = e ?? f\n}\n";
        let mut probes = 0;
        let swapped = swap_with(program, |_| {
            probes += 1;
            Vec::new()
        });
        assert_eq!(probes, 1);
        assert_eq!(
            swapped.as_deref(),
            Some("fn main() {\n    let x = b ?? a\n    let y = d ?? c\n    let z = f ?? e\n}\n")
        );
    }

    #[test]
    fn swap_with_should_refuse_the_coalesce_whose_block_has_the_error() {
        let program =
            "fn main() {\n    let x = a ?? b\n    let y = c ?? d\n    let z = e ?? f\n}\n";
        // An error in the probe of `c ?? d`.
        let swapped = swap_with(program, |probe| {
            probe.find("let mut join_probe = c").into_iter().collect()
        });
        assert_eq!(
            swapped.as_deref(),
            Some("fn main() {\n    let x = b ?? a\n    let y = c ?? d\n    let z = f ?? e\n}\n")
        );
    }

    #[test]
    fn swap_with_should_check_each_coalesce_alone_when_an_error_is_in_no_block() {
        let program = "fn main() {\n    let x = a ?? b\n    let y = c ?? d\n}\n";
        let mut probes = Vec::new();
        let swapped = swap_with(program, |probe| {
            probes.push(probe.to_string());
            // An error at the start of the first probe, which is in no block, and in the probe
            // of `a ?? b` when it stands alone.
            if probes.len() == 1 || probe.contains("join_right = b") {
                vec![0]
            } else {
                Vec::new()
            }
        });
        assert_eq!(probes.len(), 3);
        assert_eq!(
            swapped.as_deref(),
            Some("fn main() {\n    let x = a ?? b\n    let y = d ?? c\n}\n")
        );
    }

    #[test]
    fn swap_with_should_check_each_coalesce_alone_when_an_error_starts_at_the_end_of_a_block() {
        let program = "fn main() {\n    let x = a ?? b\n    let y = c ?? d\n}\n";
        let mut probes = 0;
        let swapped = swap_with(program, |probe| {
            probes += 1;
            // The offset just after the first block: it lies in no block.
            let end = "join_probe })";
            match probes {
                1 => vec![probe.find(end).unwrap() + end.len()],
                _ => Vec::new(),
            }
        });
        assert_eq!(probes, 3);
        assert_eq!(
            swapped.as_deref(),
            Some("fn main() {\n    let x = b ?? a\n    let y = d ?? c\n}\n")
        );
    }

    /// `fn main` with `let x = id(id(a ?? b) ?? b) ?? b`, the `??` nested `depth` deep on the left.
    fn chain(depth: usize) -> String {
        let mut e = "a ?? b".to_string();
        for _ in 1..depth {
            e = format!("id({e}) ?? b");
        }
        format!("fn main() {{\n    let x = {e}\n}}\n")
    }

    /// `fn main` with `count` lets, each of an `a ?? b`.
    fn level(count: usize) -> String {
        let lets = "    let x = a ?? b\n".repeat(count);
        format!("fn main() {{\n{lets}}}\n")
    }

    /// How many times `swap_with` of `program` calls `errors`, which `refuse` answers.
    fn checks(program: &str, refuse: impl Fn(&str) -> Vec<usize>) -> usize {
        let mut calls = 0;
        swap_with(program, |probe| {
            calls += 1;
            refuse(probe)
        });
        calls
    }

    /// The error that refuses the first block of a probe, and none when it has no block.
    fn first_block(probe: &str) -> Vec<usize> {
        probe.find("({ let join_right").into_iter().collect()
    }

    #[test]
    fn swap_with_should_check_the_probes_within_the_recorded_bound() {
        for depth in [1, 2, 4, 8] {
            let program = chain(depth);
            // Each `??` is a depth of its own: C = D = depth.
            let bound = 2 * depth + depth;
            assert_eq!(
                checks(&program, |_| Vec::new()),
                depth,
                "accepted, depth {depth}"
            );
            let refused = checks(&program, first_block);
            assert_eq!(refused, 2 * depth, "refused, depth {depth}");
            assert!(refused <= bound, "depth {depth}");
        }
        // C `??` at one depth: D = 1.
        let program = level(5);
        let bound = 2 * 5 + 1;
        assert_eq!(checks(&program, |_| Vec::new()), 1);
        // One block is refused in a round, so the C blocks take C + 1 checks.
        assert_eq!(checks(&program, first_block), 6);
        // An error in no block: all the probes at once, then each alone.
        let outside = checks(&program, |_| vec![0]);
        assert_eq!(outside, 6);
        assert!(outside <= bound);
    }

    #[test]
    fn swap_with_should_check_a_coalesce_in_a_coalesce_in_a_probe_of_its_own() {
        let program = "fn main() {\n    let x = f(a ?? b) ?? g(c ?? d)\n}\n";
        let mut probes = 0;
        swap_with(program, |_| {
            probes += 1;
            Vec::new()
        });
        assert_eq!(probes, 2);
    }

    #[test]
    fn swap_joins_should_leave_a_coalesce_with_a_none_as_written() {
        assert_eq!(swap("let x = a ?? None\nlet y = None ?? a\n"), None);
    }

    #[test]
    fn swap_joins_should_swap_an_array_literal_that_holds_a_less_than_in_a_program_with_a_warning()
    {
        assert_eq!(
            swapped("fn main() {\n    let xs = [1 < 2, false];\n}\n"),
            "fn main() {\n    let xs = [false, 1 < 2];\n}\n"
        );
    }

    #[test]
    fn swap_joins_should_swap_open_local_members_across_join_forms() {
        assert_eq!(
            swapped(
                "fn main() {\n    let v = None\n    let a = if true { v } else { Some(1) }\n}\n"
            ),
            "fn main() {\n    let v = None\n    let a = if true { Some(1) } else { v }\n}\n"
        );
        assert_eq!(
            swapped("fn main() {\n    let v = []\n    let a = [v, [1]]\n}\n"),
            "fn main() {\n    let v = []\n    let a = [[1], v]\n}\n"
        );
        assert_eq!(
            swapped(
                "fn main() {\n    let v = 1\n    let a = match true { true => v; false => u8(2) ?? 2 }\n}\n"
            ),
            "fn main() {\n    let v = 1\n    let a = match true { false => u8(2) ?? 2; true => v }\n}\n"
        );
        assert_eq!(
            swapped(
                "fn main() {\n    let v = None\n    let a = loop { if true { break v }; break Some(1) }\n}\n"
            ),
            "fn main() {\n    let v = None\n    let a = loop { if true { break Some(1) }; break v }\n}\n"
        );
        assert_eq!(
            swapped("fn pair<T>(a: T, b: T) {}\nfn main() {\n    let v = 1\n    pair(v, 2)\n}\n"),
            "fn pair<T>(a: T, b: T) {}\nfn main() {\n    let v = 1\n    pair(2, v)\n}\n"
        );
        assert_eq!(
            swapped("fn main() {\n    let v = 1\n    let a = v + 2\n}\n"),
            "fn main() {\n    let v = 1\n    let a = 2 + v\n}\n"
        );
        assert_eq!(
            swapped("fn main() {\n    let v = 1\n    let a = v == 2\n}\n"),
            "fn main() {\n    let v = 1\n    let a = 2 == v\n}\n"
        );
    }

    #[test]
    fn swap_joins_should_leave_order_dependent_open_local_joins_unswapped() {
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = if true { v.push(\"a\"); 1 } else { v[0].len() }\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = [{ v.push(\"a\"); 1 }, v[0].len()]\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = [2, { v.push(\"a\"); 1 }, v[0].len()]\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = match true { true => { v.push(\"a\"); 1 }; false => v[0].len() }\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = loop { if true { v.push(\"a\"); break 1 }; break v[0].len() }\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn pair<T>(a: T, b: T) -> i64 { 0 }\nfn main() {\n    let mut v = []\n    let a = pair({ v.push(\"a\"); 1 }, v[0].len())\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = { v.push(\"a\"); 1 } + v[0].len()\n}\n"
            ),
            None
        );
        assert_eq!(
            swap(
                "fn main() {\n    let v = None\n    let x: i64?? = Some(Some(1))\n    let a = x ?? v\n}\n"
            ),
            None
        );
    }

    #[test]
    fn swap_joins_should_swap_symmetric_push_or_read_branches_on_open_array() {
        assert_eq!(
            swapped(
                "fn main() {\n    let mut v = []\n    let a = if true { v.push(\"a\"); 1 } else { v.push(\"b\"); 2 }\n}\n"
            ),
            "fn main() {\n    let mut v = []\n    let a = if true { v.push(\"b\"); 2 } else { v.push(\"a\"); 1 }\n}\n"
        );
        assert_eq!(
            swapped(
                "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(\"b\")\n    let a = if true { v[0].len() } else { v[1].len() }\n}\n"
            ),
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(\"b\")\n    let a = if true { v[1].len() } else { v[0].len() }\n}\n"
        );
    }

    #[test]
    fn swap_joins_should_walk_nested_and_wide_joins_linearly() {
        let steps_of = |program: &str| {
            super::VISIT_STEPS.set(0);
            assert!(swap_joins(program).is_some());
            super::VISIT_STEPS.get()
        };
        let nested_if = |depth: usize| {
            let mut expr = "1".to_string();
            for _ in 0..depth {
                expr = format!("if true {{ {expr} }} else {{ 1 }}");
            }
            format!("fn main() {{\n    let x = 1\n    let a = {expr}\n}}\n")
        };
        let nested_array = |depth: usize| {
            let mut expr = "1".to_string();
            for _ in 0..depth {
                expr = format!("[{expr}, 2]");
            }
            format!("fn main() {{\n    let x = 1\n    let a = {expr}\n}}\n")
        };
        let nested_add = |depth: usize| {
            let mut expr = "1".to_string();
            for _ in 0..depth {
                expr = format!("(1 + {expr})");
            }
            format!("fn main() {{\n    let x = 1\n    let a = {expr}\n}}\n")
        };
        let nested_loop = |depth: usize| {
            let mut expr = "1".to_string();
            for _ in 0..depth {
                expr = format!("loop {{ if true {{ break 1 }}\n break {expr} }}");
            }
            format!("fn main() {{\n    let x = 1\n    let a = {expr}\n}}\n")
        };
        let wide_array = |width: usize| {
            use std::fmt::Write as _;

            let mut body = String::new();
            let mut elems = Vec::with_capacity(width);
            for i in 0..width {
                let _ = writeln!(body, "    let mut v{i} = []");
                elems.push(format!("{{ v{i}.push(1); 1 }}"));
            }
            format!(
                "fn main() {{\n{body}    let a = [{}]\n}}\n",
                elems.join(", ")
            )
        };
        for (label, one, two, three) in [
            (
                "nested if: ",
                steps_of(&nested_if(10)),
                steps_of(&nested_if(20)),
                steps_of(&nested_if(30)),
            ),
            (
                "nested array: ",
                steps_of(&nested_array(10)),
                steps_of(&nested_array(20)),
                steps_of(&nested_array(30)),
            ),
            (
                "nested add: ",
                steps_of(&nested_add(10)),
                steps_of(&nested_add(20)),
                steps_of(&nested_add(30)),
            ),
            (
                "nested loop: ",
                steps_of(&nested_loop(10)),
                steps_of(&nested_loop(20)),
                steps_of(&nested_loop(30)),
            ),
            (
                "wide array: ",
                steps_of(&wide_array(20)),
                steps_of(&wide_array(40)),
                steps_of(&wide_array(60)),
            ),
        ] {
            crate::mir::tests::assert_near_linear_for(label, one, two, three);
        }
    }

    #[test]
    fn swap_joins_should_walk_chained_methods_and_break_blocks_linearly() {
        use std::fmt::Write as _;

        let steps_of = |program: &str| {
            super::VISIT_STEPS.set(0);
            assert!(swap_joins(program).is_some());
            super::VISIT_STEPS.get()
        };
        let chained_methods = |size: usize| {
            let mut body = String::new();
            let mut elems = Vec::with_capacity(size);
            for i in 0..size {
                let _ = writeln!(body, "    let v{i} = None");
                elems.push(format!("v{i}"));
            }
            let mut expr = format!("[{}]", elems.join(", "));
            for _ in 0..size {
                expr.push_str(".next()");
            }
            format!("fn main() {{\n{body}    let a = {expr}\n}}\n")
        };
        let nested_break_blocks = |depth: usize| {
            let mut body = String::new();
            for i in 0..depth {
                let _ = writeln!(body, "    let v{i} = None");
            }
            let mut expr = "1".to_string();
            for i in 0..depth {
                expr = format!(
                    "loop {{ let b{i} = 1; if true {{ break v{i}.f }}; break {{ let k{i} = 2; {expr} }} }}"
                );
            }
            format!("fn main() {{\n{body}    let a = {expr}\n}}\n")
        };
        let nested_disjoint_loops = |depth: usize| {
            let mut body = String::new();
            for i in 0..depth {
                let _ = writeln!(body, "    let mut s{i} = []\n    let r{i} = None");
            }
            let mut expr = "1".to_string();
            for i in 0..depth {
                expr = format!(
                    "loop {{ s{i}.push(1); let _ = r{i}.f; if true {{ break 1 }}\n break {expr} }}"
                );
            }
            format!("fn main() {{\n{body}    let a = {expr}\n}}\n")
        };
        for (label, one, two, three) in [
            (
                "chained methods: ",
                steps_of(&chained_methods(20)),
                steps_of(&chained_methods(40)),
                steps_of(&chained_methods(60)),
            ),
            (
                "nested break blocks: ",
                steps_of(&nested_break_blocks(20)),
                steps_of(&nested_break_blocks(40)),
                steps_of(&nested_break_blocks(60)),
            ),
            (
                "nested disjoint loops: ",
                steps_of(&nested_disjoint_loops(20)),
                steps_of(&nested_disjoint_loops(40)),
                steps_of(&nested_disjoint_loops(60)),
            ),
        ] {
            crate::mir::tests::assert_near_linear_for(label, one, two, three);
        }
    }

    #[test]
    fn swap_joins_should_swap_when_open_local_is_shadowed_by_pattern_or_loop() {
        let rows = [
            (
                "if let",
                "fn main() {\n    let v = None\n    if let Some(v) = Some(Some(1)) {\n        let a = Some(Some(2)) ?? v\n    }\n}\n",
                "fn main() {\n    let v = None\n    if let Some(v) = Some(Some(1)) {\n        let a = v ?? Some(Some(2))\n    }\n}\n",
            ),
            (
                "while let",
                "fn main() {\n    let v = None\n    while let Some(v) = Some(Some(1)) {\n        let a = Some(Some(2)) ?? v\n    }\n}\n",
                "fn main() {\n    let v = None\n    while let Some(v) = Some(Some(1)) {\n        let a = v ?? Some(Some(2))\n    }\n}\n",
            ),
            (
                "for binding",
                "fn main() {\n    let v = None\n    for v in [Some(1)] {\n        let a = Some(Some(2)) ?? v\n    }\n}\n",
                "fn main() {\n    let v = None\n    for v in [Some(1)] {\n        let a = v ?? Some(Some(2))\n    }\n}\n",
            ),
            (
                "let else",
                "fn main() {\n    let v = None\n    let Some(v) = Some(Some(1)) else {\n        return\n    }\n    let a = Some(Some(2)) ?? v\n}\n",
                "fn main() {\n    let v = None\n    let Some(v) = Some(Some(1)) else {\n        return\n    }\n    let a = v ?? Some(Some(2))\n}\n",
            ),
            (
                "match arm",
                "fn main() {\n    let v = None\n    let a = match Some(Some(1)) {\n        Some(v) => Some(Some(2)) ?? v\n        None => Some(1)\n    }\n}\n",
                "fn main() {\n    let v = None\n    let a = match Some(Some(1)) {\n        None => Some(1)\n        Some(v) => v ?? Some(Some(2))\n    }\n}\n",
            ),
        ];
        for (row, input, want) in rows {
            assert_eq!(swap(input).as_deref(), Some(want), "row `{row}`");
        }
    }

    #[test]
    fn swap_joins_should_leave_single_arg_call_dependent_join_unswapped() {
        assert_eq!(
            swap(
                "fn take(xs: [string]) {}\nfn main() {\n    let mut v = []\n    let a = if true { take(v); 1 } else { v[0].len() }\n}\n"
            ),
            None
        );
    }

    #[test]
    fn swap_joins_should_respect_loop_bindings_and_middle_break_dep_reads() {
        assert_eq!(
            swap("let x = loop {\n    let k = 1\n    if c { break k }\n    break 2\n}\n"),
            None
        );
        assert_eq!(
            swapped("let x = loop {\n    if c { break { let k = 1; k } }\n    break 2\n}\n"),
            "let x = loop {\n    if c { break 2 }\n    break { let k = 1; k }\n}\n"
        );
        assert_eq!(
            swap(
                "fn main() {\n    let mut v = []\n    let a = if true { loop { if c { break 1 }; if d { break v[0].len() }; break 2 } } else { v.push(\"a\"); 3 }\n}\n"
            )
            .as_deref(),
            Some(
                "fn main() {\n    let mut v = []\n    let a = if true { loop { if c { break 2 }; if d { break v[0].len() }; break 1 } } else { v.push(\"a\"); 3 }\n}\n"
            )
        );
    }

    #[test]
    fn swap_joins_should_leave_a_break_that_reads_a_name_bound_later_in_the_loop_as_written() {
        let program = "fn main() {\n    let k = \"s\"\n    let x = loop {\n        if c { break k }\n        let k = 1\n        break \"t\"\n    }\n}\n";
        assert_eq!(swap(program), None);
    }

    #[test]
    fn swap_joins_should_leave_an_inner_join_with_a_break_dep_read_as_written() {
        let rows = [
            (
                "break dep_read in then branch",
                "fn main() {\n    let mut v = []\n    let x = loop {\n        let a = if c { break v[0].len() } else { v.push(\"a\"); 3 }\n        break a\n    }\n}\n",
            ),
            (
                "break dep_read in else branch",
                "fn main() {\n    let mut v = []\n    let x = loop {\n        if c {\n            let _ = if d { v.push(\"a\"); 1 } else { break v[0].len() }\n        }\n        break 2\n    }\n}\n",
            ),
        ];
        for (row, program) in rows {
            assert_eq!(swap(program), None, "row `{row}`");
        }
    }

    #[test]
    fn swap_joins_should_handle_single_line_interp_break_or_and_mismatched_generic_calls() {
        // Loop with a single-line break inside string interpolation and a plain break.
        let interp_single = "let x = loop {\n    if c { print(\"{break 1}\") }\n    break 2\n}\n";
        assert!(swap(interp_single).is_some());
        // Logical `||` + wrong-arity / `mut`-arg generic call in `one_type_parameter`.
        let calls = "\
fn f<T>(a: T, b: T) -> i64 { 0 }
fn main() {
    let _ = a || b
    let _ = f(1)
    let _ = f(mut a, b)
}
";
        assert_eq!(swap(calls), None);
    }

    #[test]
    fn swap_joins_should_treat_dot_none_as_open_none() {
        let src = "\
fn main() {
    let a = .None
    let b = .Other
}
";
        assert_eq!(swap(src), None);
    }
}
