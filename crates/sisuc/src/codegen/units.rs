//! Codegen units: the size rule that picks how many units a program builds in, and the
//! assignment of its functions to those units.

#[cfg(test)]
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::num::NonZeroUsize;
use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use rustc_hash::FxHashSet;

use super::OptLevel;
use crate::mir;
use crate::tir;

/// The mir size of one unit. It matches 25k raw IR instructions.
///
/// The generated program of `make compile-speed` with 100 copies has 195,729 raw IR instructions
/// in `--emit ir-raw`. Its mir size in all is 38,903. So the value is 25,000 * 38,903 / 195,729,
/// which is 4,969. That program gets 7 units.
pub(crate) const UNIT_SIZE: usize = 4969;

/// The most units a program builds in when the flag is not given.
pub(crate) const MAX_UNITS: usize = 8;

/// The largest mir size of a function that a unit may copy from another unit (C6). The spike
/// copied functions of at most 40 raw IR instructions. A mir size of `UNIT_SIZE` (4,969) matches
/// 25,000 raw IR instructions, so 40 raw IR instructions are 40 * 4,969 / 25,000 = 7.95 mir
/// size, which rounds to 8.
pub(crate) const SMALL: usize = 8;

/// The mir size of `function`: its statements, and one terminator for each block. Every
/// function has a block, so the size is at least 1.
pub(crate) fn size(function: &mir::Function) -> usize {
    function
        .blocks
        .iter()
        .map(|block| block.stmts.len() + 1)
        .sum()
}

/// The number of units for functions of `sizes`: `flag` if it is given, else one unit for each
/// `UNIT_SIZE`, from 1 to `MAX_UNITS`. A unit always holds a function, so the number is at most
/// the function count.
pub(crate) fn count(sizes: &[usize], flag: Option<usize>) -> usize {
    let wanted =
        flag.unwrap_or_else(|| (sizes.iter().sum::<usize>() / UNIT_SIZE).clamp(1, MAX_UNITS));
    wanted.min(sizes.len()).max(1)
}

/// The unit of each function of `sizes`, indexed by the function's id. The largest function goes
/// first, and each goes to the unit with the least size so far; ties go to the lower index.
///
/// # Panics
///
/// If `count` is 0 and `sizes` is not empty: a function needs a unit.
pub(crate) fn assign(sizes: &[usize], count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    // The sort is stable, so equal sizes stay in id order.
    order.sort_by_key(|&function| Reverse(sizes[function]));
    // The least loaded unit pops first; a tie pops the lower unit index.
    let mut loads: BinaryHeap<Reverse<(usize, usize)>> =
        (0..count).map(|unit| Reverse((0, unit))).collect();
    let mut units = vec![0; sizes.len()];
    for function in order {
        let Reverse((load, unit)) = loads.pop().expect("`count` should be at least 1");
        units[function] = unit;
        loads.push(Reverse((load + sizes[function], unit)));
    }
    units
}

/// The root of the group of `function` in `parent`, by path halving.
fn root(parent: &mut [usize], mut function: usize) -> usize {
    while parent[function] != function {
        parent[function] = parent[parent[function]];
        function = parent[function];
    }
    function
}

/// The group of each function, as the lowest function id in the group. A function with exactly
/// one direct call site, in another function `c`, joins the group of `c` when the two groups
/// together are at most `cap` in size. Both then stay in one unit, where LLVM can inline the
/// function and use its constant arguments. `sizes[f]` is the size of `f`. `callees[f]` lists
/// the functions that `f` calls, one entry for each call. Functions are visited in id order, and
/// the result depends only on `sizes` and `callees`. The groups are joined by size, with path
/// halving: the work is linear in the calls, apart from a logarithmic factor in the worst case.
pub(crate) fn groups(sizes: &[usize], callees: &[Vec<usize>], cap: usize) -> Vec<usize> {
    // For each function, its number of call sites and the function of the last one.
    let mut calls = vec![(0_usize, 0_usize); sizes.len()];
    for (caller, list) in callees.iter().enumerate() {
        for &callee in list {
            calls[callee] = (calls[callee].0 + 1, caller);
        }
    }
    // For each root: the functions in its group, its total size and its lowest function id.
    let mut parent: Vec<usize> = (0..sizes.len()).collect();
    let mut members = vec![1_usize; sizes.len()];
    let mut total = sizes.to_vec();
    let mut lowest: Vec<usize> = (0..sizes.len()).collect();
    for (function, &(count, caller)) in calls.iter().enumerate() {
        if count != 1 || caller == function {
            continue;
        }
        let (a, b) = (root(&mut parent, function), root(&mut parent, caller));
        if a != b && total[a] + total[b] <= cap {
            // The smaller group joins the larger one.
            let (small, large) = if members[a] < members[b] {
                (a, b)
            } else {
                (b, a)
            };
            parent[small] = large;
            members[large] += members[small];
            total[large] += total[small];
            lowest[large] = lowest[large].min(lowest[small]);
        }
    }
    (0..sizes.len())
        .map(|function| lowest[root(&mut parent, function)])
        .collect()
}

/// What a unit does with a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    /// The unit defines the function.
    Own,
    /// The unit defines a copy so that LLVM can inline it: `internal` for an `@inline` function,
    /// or `available_externally` for a small non-`@inline` function. Another unit defines the
    /// function.
    Copy,
    /// The unit declares the function; another unit defines it.
    Other,
}

/// One codegen unit of a build.
#[derive(Clone, Debug)]
pub(crate) struct Unit {
    /// The place of this unit among the `count` units, from 0.
    pub(crate) index: usize,
    /// The number of units in the build.
    pub(crate) count: usize,
    /// What this unit does with each function, indexed by the function's id.
    pub(crate) placement: Vec<Placement>,
    /// For each function, indexed by its id: whether another unit refers to it, so that the unit
    /// that owns it must give it external linkage (see `exported`). One list serves every unit.
    pub(crate) exported: Arc<[bool]>,
}

impl Unit {
    /// The only unit of a build with one unit: it defines all `functions`.
    pub(crate) fn whole(functions: usize) -> Unit {
        Unit {
            index: 0,
            count: 1,
            placement: vec![Placement::Own; functions],
            exported: vec![false; functions].into(),
        }
    }

    /// Whether the build has more than one unit.
    pub(crate) fn is_split(&self) -> bool {
        self.count > 1
    }
}

/// The functions, by id, that a helper may call although no `Call` of the mir names them. These
/// are the written `Eq` and `Display` methods, which the release, `eq` and `to_string` helpers
/// call, and the methods in the `any` tables. A helper is made in the unit that needs it, so any
/// unit may call these functions.
pub(crate) fn helper_methods(program: &tir::Program, functions: usize) -> Vec<bool> {
    let mut pinned = vec![false; functions];
    let lang = &program.lang;
    for (interface, conformance) in program.conformances.iter() {
        if interface == lang.eq || interface == lang.display {
            for method in &conformance.methods {
                pinned[method.func().0] = true;
            }
        }
    }
    for table in &program.any_tables {
        for method in table.methods.iter().flatten().flatten() {
            pinned[method.0] = true;
        }
    }
    pinned
}

/// For each function, whether the unit that owns it must export it. A function is exported when
/// a unit other than its owner emits (owns or copies) a function that calls it. It is also
/// exported when it is `main`, the entry function (`mir.main`), and unit 0, which holds the C
/// `main` that calls it, is not its owner. A `pinned` function (see `helper_methods`) is exported
/// too. `unit_of[f]` is the unit that owns `f`, `copied[u]` the functions that unit `u` copies,
/// and `callees[f]` the functions that `f` calls.
pub(crate) fn exported(
    unit_of: &[usize],
    copied: &[Vec<usize>],
    callees: &[Vec<usize>],
    inlining: &[tir::Inlining],
    pinned: &[bool],
    main: Option<usize>,
    is_test: &[bool],
) -> Vec<bool> {
    let mut exported: Vec<bool> = (0..unit_of.len())
        .map(|function| pinned.get(function).copied().unwrap_or(false))
        .collect();
    if let Some(main) = main {
        exported[main] |= unit_of[main] != 0;
    }
    for (function, &test) in is_test.iter().enumerate() {
        if test {
            exported[function] |= unit_of[function] != 0;
        }
    }
    // A function that a unit emits calls `callee`, which another unit owns. An `@inline` callee
    // gets an internal copy in every unit that calls it, so it stays internal unless pinned or
    // `main` (which are marked above).
    let mut mark = |unit: usize, function: usize| {
        for &callee in &callees[function] {
            if unit_of[callee] != unit && inlining[callee] != tir::Inlining::Always {
                exported[callee] = true;
            }
        }
    };
    for (function, &unit) in unit_of.iter().enumerate() {
        mark(unit, function);
    }
    for (unit, list) in copied.iter().enumerate() {
        for &function in list {
            mark(unit, function);
        }
    }
    exported
}

/// The units of `mir` for the flag `flag` (see `count`) and the optimization level `level`. It
/// measures the functions once.
pub(crate) fn split(
    mir: &mir::Program,
    program: &tir::Program,
    flag: Option<usize>,
    level: OptLevel,
) -> Vec<Unit> {
    let sizes: Vec<usize> = mir.functions.iter().map(size).collect();
    let count = count(&sizes, flag);
    // One unit has no other unit to export to.
    let pinned = if count > 1 {
        let mut pinned = helper_methods(program, sizes.len());
        for adapter in mir.adapters() {
            pinned[adapter.0] = true;
        }
        pinned
    } else {
        Vec::new()
    };
    partition(mir, &sizes, count, level, &pinned)
}

/// The `count` units of `mir`, whose functions have the sizes `sizes`; `pinned` is from
/// `helper_methods`. One unit is `Unit::whole`, with no assignment. With more, a unit copies
/// `@inline` callees at every level. Above `O0`, it also copies small callees from other units
/// (see `copies`).
///
/// A function with exactly one call site goes to the group of its caller, but only while the
/// group stays at most `cap` in size (see `groups`). The cap is one unit's share of the program
/// plus the largest function. It bounds each group. It does not bound the load of a unit, which
/// can be larger than the greedy rule gives for single functions. A function that joined its
/// caller's group is internal to the unit unless `exported` says another unit refers to it: a
/// pinned function is external wherever it is.
///
/// # Panics
///
/// With `count > 1`, if two functions have one name: a split build links by name.
pub(crate) fn partition(
    mir: &mir::Program,
    sizes: &[usize],
    count: usize,
    level: OptLevel,
    pinned: &[bool],
) -> Vec<Unit> {
    if count == 1 {
        return vec![Unit::whole(mir.functions.len())];
    }
    let mut names = FxHashSet::default();
    for function in &mir.functions {
        assert!(
            names.insert(function.name.as_str()),
            "two functions are named `{}`; a split build links by name",
            function.name
        );
    }
    let callees: Vec<Vec<usize>> = mir.functions.iter().map(mir::Function::callees).collect();
    let references: Vec<Vec<usize>> = mir
        .functions
        .iter()
        .map(mir::Function::references)
        .collect();
    // A function with one call site goes with its caller, up to one unit's share of the program
    // and the largest function. The cap bounds a group, not the load of a unit.
    let largest = sizes.iter().copied().max().unwrap_or(0);
    let group = groups(
        sizes,
        &callees,
        sizes.iter().sum::<usize>() / count + largest,
    );
    // The groups are the items of the greedy assignment, each with its total size.
    let mut totals = vec![0; sizes.len()];
    for (function, &root) in group.iter().enumerate() {
        totals[root] += sizes[function];
    }
    // A unit is never empty: a program of fewer groups than `count` gets that many units.
    let count = count.min(totals.iter().filter(|&&total| total > 0).count());
    if count == 1 {
        return vec![Unit::whole(mir.functions.len())];
    }
    let unit_of_group = assign(&totals, count);
    let owner: Vec<usize> = group.iter().map(|&root| unit_of_group[root]).collect();
    let inlining: Vec<tir::Inlining> = mir.functions.iter().map(|f| f.inlining).collect();
    let is_test: Vec<bool> = mir.functions.iter().map(|f| f.is_test).collect();
    let copied = copies(sizes, &inlining, &callees, &owner, count, level);
    let exported: Arc<[bool]> = exported(
        &owner,
        &copied,
        &references,
        &inlining,
        pinned,
        mir.main,
        &is_test,
    )
    .into();
    copied
        .into_iter()
        .enumerate()
        .map(|(index, copied)| {
            let mut placement: Vec<Placement> = (owner.iter())
                .map(|&unit| {
                    if unit == index {
                        Placement::Own
                    } else {
                        Placement::Other
                    }
                })
                .collect();
            for function in copied {
                placement[function] = Placement::Copy;
            }
            Unit {
                index,
                count,
                placement,
                exported: Arc::clone(&exported),
            }
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How many callee edges `copies` has visited on this thread.
    static COPY_STEPS: Cell<usize> = const { Cell::new(0) };
    /// How many stack pops and callee edges `inline_order` has visited on this thread.
    static INLINE_ORDER_STEPS: Cell<usize> = const { Cell::new(0) };
}

/// The declaration order of the functions of `mir`: each function without `Inlining::Always` in
/// id order, then the `Always` functions callers first. LLVM's `always-inline` pass walks the
/// module in order. It copies a callee into its caller first. Declaring callers first avoids
/// quadratic work on a chain written callees first. Cycles terminate because visited functions
/// are skipped.
pub(crate) fn inline_order(mir: &mir::Program) -> Vec<usize> {
    let n = mir.functions.len();
    let is_always = |id: usize| mir.functions[id].inlining == tir::Inlining::Always;
    let mut order: Vec<usize> = (0..n).filter(|&id| !is_always(id)).collect();
    if order.len() == n {
        return order;
    }
    let mut visited = vec![false; n];
    let mut post = Vec::with_capacity(n - order.len());
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for start in 0..n {
        if !is_always(start) || visited[start] {
            continue;
        }
        stack.push((start, false));
        while let Some((node, exiting)) = stack.pop() {
            #[cfg(test)]
            INLINE_ORDER_STEPS.set(INLINE_ORDER_STEPS.get() + 1);
            if exiting {
                post.push(node);
                continue;
            }
            if visited[node] {
                continue;
            }
            visited[node] = true;
            stack.push((node, true));
            for callee in mir.functions[node].callees() {
                #[cfg(test)]
                INLINE_ORDER_STEPS.set(INLINE_ORDER_STEPS.get() + 1);
                if is_always(callee) && !visited[callee] {
                    stack.push((callee, false));
                }
            }
        }
    }
    order.extend(post.into_iter().rev());
    order
}

/// For each of the `count` units, the functions it copies (C6). A unit copies a function that it
/// does not own in two cases. It copies a function marked `@inline` at any level and of any size.
/// Above `O0`, it also copies a function not marked `@noinline` whose size is at most `SMALL`. It
/// copies the ones that its functions call, and the ones that its copies call. `callees[f]` lists
/// the functions that `f` calls, in the order of its calls, and may repeat one. `unit_of[f]` is
/// the unit that owns `f`. The copies of a unit depend only on these, never on a hash map.
///
/// A function is marked when it is pushed on the unit's work list, so each is expanded at most
/// once for each unit. One list of marks serves every unit and is cleared through the unit's own
/// list. The work is O(units * (copied functions + their edges)) plus every edge once.
pub(crate) fn copies(
    sizes: &[usize],
    inlining: &[tir::Inlining],
    callees: &[Vec<usize>],
    unit_of: &[usize],
    count: usize,
    level: OptLevel,
) -> Vec<Vec<usize>> {
    let mut owned = vec![Vec::new(); count];
    for (function, &unit) in unit_of.iter().enumerate() {
        owned[unit].push(function);
    }
    let mut marked = vec![false; sizes.len()];
    (0..count)
        .map(|unit| {
            let mut list: Vec<usize> = Vec::new();
            // Pushes the eligible callees of `source` that `unit` does not own and has not met.
            let mut expand = |source: usize, list: &mut Vec<usize>| {
                for &callee in &callees[source] {
                    #[cfg(test)]
                    COPY_STEPS.set(COPY_STEPS.get() + 1);
                    let copyable = inlining[callee] == tir::Inlining::Always
                        || (level != OptLevel::O0
                            && inlining[callee] != tir::Inlining::Never
                            && sizes[callee] <= SMALL);
                    if copyable && unit_of[callee] != unit && !marked[callee] {
                        marked[callee] = true;
                        list.push(callee);
                    }
                }
            };
            for &function in &owned[unit] {
                expand(function, &mut list);
            }
            // The list grows while it is read: a copy's own eligible callees follow it.
            let mut at = 0;
            while let Some(&function) = list.get(at) {
                expand(function, &mut list);
                at += 1;
            }
            for &function in &list {
                marked[function] = false;
            }
            list
        })
        .collect()
}

/// How the units of a build run. `Forward` and `Reverse` are for tests of the order of units (the
/// `SISU_UNIT_ORDER` hook): they run every unit on one thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Order {
    /// On several threads.
    Threads,
    /// On one thread, unit 0 first.
    Forward,
    /// On one thread, the last unit first.
    Reverse,
}

impl Order {
    /// The order that `SISU_UNIT_ORDER` names: `forward` or `reverse`. Any other value, or none,
    /// gives `Threads`.
    pub(crate) fn from_env() -> Order {
        Order::named(std::env::var("SISU_UNIT_ORDER").ok().as_deref())
    }

    /// The order that the value `value` of `SISU_UNIT_ORDER` names; `None` is a variable that is
    /// not set.
    pub(crate) fn named(value: Option<&str>) -> Order {
        match value {
            Some("forward") => Order::Forward,
            Some("reverse") => Order::Reverse,
            _ => Order::Threads,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Whether `schedule` on this thread starts no worker, as when the system cannot start one.
    static REFUSE_THREADS: Cell<bool> = const { Cell::new(false) };
}

/// Whether a test asks `schedule` to start no worker. Never true outside a test.
fn refuses_threads() -> bool {
    #[cfg(test)]
    {
        REFUSE_THREADS.get()
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// The number of threads for `count` units: one for each unit, and at most one for each core.
pub(crate) fn threads(count: usize) -> usize {
    count.min(thread::available_parallelism().map_or(1, NonZeroUsize::get))
}

/// Runs `work` for each unit from 0 to `count - 1`, and returns the results in unit order,
/// whatever the order in which the units end. With one unit, `work` runs on the calling thread.
/// Else every worker thread has a stack of `STACK_SIZE` and the name `codegen`. With `Threads`, up
/// to `threads` workers take the units one by one. With `Forward` or `Reverse`, one worker runs
/// every unit in that order.
///
/// A thread that the system cannot start is no error. Then no more threads start, and the calling
/// thread, which has the stack of the compiler, takes the units that are left.
///
/// # Panics
///
/// If `work` panics, the panic goes on in the caller. A panic on a worker names the thread
/// `codegen`.
pub(crate) fn schedule<T: Send>(
    count: usize,
    threads: usize,
    order: Order,
    work: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    if count == 1 {
        return vec![work(0)];
    }
    // Every worker takes the next turn from `next`. `Reverse` counts the turns from the last unit.
    let next = AtomicUsize::new(0);
    let workers = if order == Order::Threads {
        threads.min(count).max(1)
    } else {
        1
    };
    let take_turns = || {
        let mut done = Vec::new();
        loop {
            let turn = next.fetch_add(1, Ordering::Relaxed);
            if turn >= count {
                break done;
            }
            let unit = if order == Order::Reverse {
                count - 1 - turn
            } else {
                turn
            };
            done.push((unit, work(unit)));
        }
    };
    let mut done: Vec<(usize, T)> = thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let spawned = if refuses_threads() {
                Err(std::io::Error::other("a test refuses to start a thread"))
            } else {
                thread::Builder::new()
                    .name("codegen".to_owned())
                    .stack_size(crate::STACK_SIZE)
                    .spawn_scoped(scope, take_turns)
            };
            match spawned {
                Ok(handle) => handles.push(handle),
                Err(_) => break,
            }
        }
        // The calling thread takes a turn too only when a worker did not start.
        let mut done = if handles.len() < workers {
            take_turns()
        } else {
            Vec::new()
        };
        for handle in handles {
            done.extend(handle.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        done
    });
    done.sort_unstable_by_key(|&(unit, _)| unit);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::front_end::{PRELUDE_SOURCE, prelude_program};
    use crate::mir::tests::{assert_near_linear, assert_near_linear_at};
    use crate::parser::parse_ok;
    use std::fmt::Write as _;
    use std::fs;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    /// The mir of `source`, built as `codegen` builds it.
    fn mir_of(source: &str) -> mir::Program {
        let program = parse_ok(source);
        let (program, diagnostics) =
            crate::check::check(&program, &prelude_program(PRELUDE_SOURCE), source, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
        mir::build(&program)
    }

    /// The sizes of the functions of `mir`.
    fn sizes_of(mir: &mir::Program) -> Vec<usize> {
        mir.functions.iter().map(size).collect()
    }

    /// A program of six functions.
    const SIX: &str = "fn a(n: i64) -> i64 { n + 1 }
fn b(n: i64) -> i64 { a(n) + 2 }
fn c(n: i64) -> i64 { b(n) + 3 }
fn d(n: i64) -> i64 { c(n) + 4 }
fn e(n: i64) -> i64 { d(n) + 5 }
fn main() { print(e(1)) }";

    #[test]
    fn bench_programs_should_stay_one_module() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let mut paths = vec![format!("{root}/selfhost/lexer.sisu")];
        let mut found = [0, 0];
        for (at, dir) in [format!("{root}/bench"), format!("{root}/bench/features")]
            .iter()
            .enumerate()
        {
            for entry in fs::read_dir(dir).expect("the bench directory exists") {
                let path = entry
                    .expect("the entry is readable")
                    .path()
                    .join("main.sisu");
                if path.is_file() {
                    paths.push(path.display().to_string());
                    found[at] += 1;
                }
            }
        }
        // The selfhost_lexer benchmark runs `selfhost/lexer.sisu`, and has no `main.sisu`.
        assert_eq!(found, [12, 15], "the benchmark programs: {paths:?}");
        for path in paths {
            let mir = mir_of(&fs::read_to_string(&path).expect("the program is readable"));
            let sizes: Vec<usize> = mir.functions.iter().map(size).collect();
            assert_eq!(
                count(&sizes, None),
                1,
                "{path}: {} in all",
                sizes.iter().sum::<usize>()
            );
        }
    }

    /// `main` of `SIX`, with `blocks` in place of its body.
    fn function_of(blocks: Vec<mir::Block>) -> mir::Function {
        let mut function = mir_of(SIX)
            .functions
            .into_iter()
            .find(|function| function.name == "main")
            .expect("the program has a main");
        function.blocks = blocks;
        function
    }

    fn statement() -> mir::Statement {
        mir::Statement::Assign {
            dest: None,
            value: mir::Rvalue::Use(mir::Operand::Const(mir::Const::Bool(true))),
        }
    }

    fn block(statements: usize, term: mir::Terminator) -> mir::Block {
        mir::Block {
            stmts: (0..statements).map(|_| statement()).collect(),
            term,
        }
    }

    #[test]
    fn size_should_count_each_statement_and_one_terminator_per_block() {
        let ret = || mir::Terminator::Return(None);
        let go = |to| mir::Terminator::Goto(mir::BlockId(to));
        // A block of 4 statements and its terminator.
        assert_eq!(size(&function_of(vec![block(4, ret())])), 5);
        // Blocks of 2, 0 and 3 statements: 5 statements and 3 terminators.
        let three = vec![block(2, go(1)), block(0, go(2)), block(3, ret())];
        assert_eq!(size(&function_of(three)), 8);
        // The smallest function: one block, no statement.
        assert_eq!(size(&function_of(vec![block(0, ret())])), 1);
    }

    #[test]
    fn count_should_split_at_the_limit() {
        assert_eq!(count(&vec![1; 2 * UNIT_SIZE - 1], None), 1);
        assert_eq!(count(&vec![1; 2 * UNIT_SIZE], None), 2);
        assert_eq!(count(&vec![UNIT_SIZE; 100], None), 8);
    }

    #[test]
    fn count_should_be_one_with_the_flag_1() {
        assert_eq!(count(&vec![UNIT_SIZE; 100], Some(1)), 1);
    }

    #[test]
    fn count_should_never_pass_the_function_count() {
        assert_eq!(count(&[5, 5, 5], Some(64)), 3);
        assert_eq!(count(&[UNIT_SIZE * 20], None), 1);
    }

    #[test]
    fn assign_should_put_the_largest_first_on_the_lightest_unit() {
        assert_eq!(assign(&[5, 3, 3, 1], 2), [0, 1, 1, 0]);
        assert_eq!(assign(&[2, 2], 2), [0, 1]);
        // The sizes are not in order: the largest still goes first.
        assert_eq!(assign(&[1, 3, 3, 5], 2), [0, 1, 1, 0]);
    }

    #[test]
    fn assign_should_give_every_unit_a_function() {
        for sizes in [vec![1; 10], vec![9, 1, 1]] {
            let count = sizes.len();
            let units = assign(&sizes, count);
            for unit in 0..count {
                assert!(
                    units.contains(&unit),
                    "{sizes:?}: unit {unit} is empty in {units:?}"
                );
            }
        }
    }

    #[test]
    fn partition_should_own_each_function_in_one_unit() {
        let mir = mir_of(SIX);
        let units = partition(&mir, &sizes_of(&mir), 3, OptLevel::O0, &[]);
        assert_eq!(units.len(), 3);
        for (index, unit) in units.iter().enumerate() {
            assert_eq!((unit.index, unit.count), (index, 3));
            assert!(unit.is_split(), "unit {index} of 3");
            assert_eq!(unit.placement.len(), mir.functions.len());
        }
        for function in 0..mir.functions.len() {
            let owners = units
                .iter()
                .filter(|unit| unit.placement[function] == Placement::Own)
                .count();
            let others = units
                .iter()
                .filter(|unit| unit.placement[function] == Placement::Other)
                .count();
            assert_eq!((owners, others), (1, 2), "function {function}");
        }
    }

    #[test]
    #[should_panic(expected = "two functions are named")]
    fn partition_should_reject_two_functions_with_one_name() {
        let mut mir = mir_of(SIX);
        mir.functions[1].name = mir.functions[0].name.clone();
        partition(&mir, &sizes_of(&mir), 2, OptLevel::O0, &[]);
    }

    #[test]
    fn whole_should_own_every_function_in_one_unit() {
        let unit = Unit::whole(4);
        assert_eq!((unit.index, unit.count, unit.is_split()), (0, 1, false));
        assert_eq!(unit.placement, [Placement::Own; 4]);
    }

    /// Adds the caller to those that arrived, and waits until two have. Returns whether two did
    /// within `timeout`. The timeout is a guard against a hang, never a measure of speed.
    fn rendezvous(arrived: &(Mutex<usize>, Condvar), timeout: Duration) -> bool {
        let (lock, condvar) = arrived;
        let mut count = lock.lock().expect("the lock should not be poisoned");
        *count += 1;
        condvar.notify_all();
        let (count, _) = condvar
            .wait_timeout_while(count, timeout, |count| *count < 2)
            .expect("the lock should not be poisoned");
        *count == 2
    }

    #[test]
    fn units_should_run_at_the_same_time() {
        let arrived = (Mutex::new(0), Condvar::new());
        let met = schedule(2, 2, Order::Threads, |_| {
            rendezvous(&arrived, Duration::from_secs(10))
        });
        assert_eq!(met, [true, true]);
    }

    #[test]
    fn one_thread_should_not_meet_the_other_unit() {
        let arrived = (Mutex::new(0), Condvar::new());
        let met = schedule(2, 1, Order::Threads, |_| {
            rendezvous(&arrived, Duration::from_millis(100))
        });
        assert_eq!(met, [false, true]);
    }

    #[test]
    fn schedule_should_return_results_in_unit_order() {
        for order in [Order::Threads, Order::Forward, Order::Reverse] {
            let log = Mutex::new(Vec::new());
            let results = schedule(9, 4, order, |unit| {
                log.lock()
                    .expect("the lock should not be poisoned")
                    .push(unit);
                unit
            });
            assert_eq!(results, (0..9).collect::<Vec<_>>(), "{order:?}");
            let log = log.into_inner().expect("the lock should not be poisoned");
            match order {
                Order::Threads => {
                    let mut sorted = log;
                    sorted.sort_unstable();
                    assert_eq!(sorted, (0..9).collect::<Vec<_>>(), "{order:?}");
                }
                Order::Forward => assert_eq!(log, (0..9).collect::<Vec<_>>(), "{order:?}"),
                Order::Reverse => assert_eq!(log, (0..9).rev().collect::<Vec<_>>(), "{order:?}"),
            }
        }
    }

    #[test]
    fn schedule_should_run_one_unit_on_the_calling_thread() {
        let ids = schedule(1, 4, Order::Threads, |_| thread::current().id());
        assert_eq!(ids, [thread::current().id()]);
    }

    #[test]
    fn threads_should_be_at_least_one_and_at_most_the_unit_count() {
        assert_eq!(threads(1), 1);
        assert!((1..=64).all(|count| (1..=count).contains(&threads(count))));
    }

    #[test]
    fn one_worker_should_run_the_units_of_forward_and_reverse_in_turn() {
        for (order, want) in [
            (Order::Forward, [false, true]),
            (Order::Reverse, [true, false]),
        ] {
            let arrived = (Mutex::new(0), Condvar::new());
            let met = schedule(2, 2, order, |_| {
                rendezvous(&arrived, Duration::from_millis(100))
            });
            assert_eq!(met, want, "{order:?}");
        }
    }

    /// Recurses with a 64 KiB array in each of 65 frames: about 4 MiB of stack. The 2 MiB stack of
    /// a default thread overflows.
    #[expect(
        clippy::large_stack_arrays,
        reason = "the test needs a frame that holds much stack"
    )]
    fn deep(frames: usize) -> usize {
        let array = std::hint::black_box([1_u8; 64 << 10]);
        let below = if frames == 0 { 0 } else { deep(frames - 1) };
        below + usize::from(std::hint::black_box(array)[0])
    }

    #[test]
    fn workers_should_have_the_stack_of_the_compiler() {
        assert_eq!(schedule(2, 2, Order::Threads, |_| deep(64)), [65, 65]);
    }

    /// The copy list of each unit, sorted, so that a test does not depend on the order in which
    /// `copies` finds the functions.
    fn sorted(mut copied: Vec<Vec<usize>>) -> Vec<Vec<usize>> {
        for list in &mut copied {
            list.sort_unstable();
        }
        copied
    }

    /// A function that is small.
    const S: usize = SMALL;
    /// A function that is not.
    const L: usize = SMALL + 1;

    #[test]
    fn copies_should_close_over_small_callees() {
        // a -> b -> c -> d, each in its own unit; b and c are small, d is not.
        let callees = [vec![1], vec![2], vec![3], vec![]];
        let copied = sorted(copies(
            &[S, S, S, L],
            &[tir::Inlining::Default; 4],
            &callees,
            &[0, 1, 2, 3],
            4,
            OptLevel::O2,
        ));
        // `a` copies `b` and, through `b`, `c`, but not the large `d`. `b` copies `c`. No unit
        // copies a function it owns.
        assert_eq!(copied, [vec![1, 2], vec![2], vec![], vec![]]);
    }

    #[test]
    fn copies_should_copy_an_inline_callee_of_any_size() {
        // a -> b -> c, each in its own unit; b is large and `@inline`, c is small and default,
        // and d is small and `@noinline` called by a.
        let callees = [vec![1, 3], vec![2], vec![], vec![]];
        let sizes = [S, L, S, S];
        let inlining = [
            tir::Inlining::Default,
            tir::Inlining::Always,
            tir::Inlining::Default,
            tir::Inlining::Never,
        ];
        let at_o0 = sorted(copies(
            &sizes,
            &inlining,
            &callees,
            &[0, 1, 2, 3],
            4,
            OptLevel::O0,
        ));
        assert_eq!(at_o0, [vec![1], vec![], vec![], vec![]]);
        let at_o2 = sorted(copies(
            &sizes,
            &inlining,
            &callees,
            &[0, 1, 2, 3],
            4,
            OptLevel::O2,
        ));
        assert_eq!(at_o2, [vec![1, 2], vec![2], vec![], vec![]]);
    }

    #[test]
    fn copies_should_end_on_a_cycle() {
        // a -> b <-> c, in three units, all small.
        let callees = [vec![1], vec![2], vec![1]];
        let copied = sorted(copies(
            &[S, S, S],
            &[tir::Inlining::Default; 3],
            &callees,
            &[0, 1, 2],
            3,
            OptLevel::O2,
        ));
        assert_eq!(copied, [vec![1, 2], vec![2], vec![1]]);
    }

    #[test]
    fn copies_should_expand_a_shared_callee_once() {
        // a -> b, c; b -> d; c -> d; d -> e; each in its own unit, all small.
        let callees = [vec![1, 2], vec![3], vec![3], vec![4], vec![]];
        COPY_STEPS.set(0);
        let copied = copies(
            &[S; 5],
            &[tir::Inlining::Default; 5],
            &callees,
            &[0, 1, 2, 3, 4],
            5,
            OptLevel::O2,
        );
        assert_eq!(copied[0], [1, 2, 3, 4]);
        // The steps of each unit: `a` 5 (a->b, a->c, b->d, c->d, d->e), `b` 2 (b->d, d->e),
        // `c` 2 (c->d, d->e), `d` 1 (d->e), `e` 0. An expansion for each push gives 11.
        assert_eq!(COPY_STEPS.get(), 10);
    }

    /// The steps `copies` takes for `callees`, whose functions are all small, in 64 units round
    /// robin.
    fn copy_steps(callees: &[Vec<usize>]) -> usize {
        let unit_of: Vec<usize> = (0..callees.len()).map(|function| function % 64).collect();
        let inlining = vec![tir::Inlining::Default; callees.len()];
        COPY_STEPS.set(0);
        copies(
            &vec![S; callees.len()],
            &inlining,
            callees,
            &unit_of,
            64,
            OptLevel::O2,
        );
        COPY_STEPS.get()
    }

    #[test]
    fn copies_should_take_linear_steps() {
        // A chain: each function calls the next.
        let chain = |n: usize| -> Vec<Vec<usize>> {
            (0..n)
                .map(|f| if f + 1 < n { vec![f + 1] } else { vec![] })
                .collect()
        };
        assert_near_linear(
            copy_steps(&chain(200)),
            copy_steps(&chain(400)),
            copy_steps(&chain(600)),
        );
        // Layers of two: each function calls both functions of the next layer. A function that
        // is expanded once for each caller makes 2^layers steps.
        let layers = |n: usize| -> Vec<Vec<usize>> {
            (0..n)
                .map(|f| {
                    let next = (f / 2 + 1) * 2;
                    if next < n {
                        vec![next, next + 1]
                    } else {
                        vec![]
                    }
                })
                .collect()
        };
        assert_near_linear(
            copy_steps(&layers(200)),
            copy_steps(&layers(400)),
            copy_steps(&layers(600)),
        );
    }

    /// A chain of 16,000 small functions in 64 units makes about a million steps. A step counter
    /// does not see a scan of the unit's list for a repeat in place of its mark: each edge still
    /// takes one step, and the scan makes the work quadratic. Before `opt-level = 1`, a chain of
    /// 1,600 already took 13 times longer with the scan (0.134 s against 0.010 s). The load and
    /// the profile of these two figures were not recorded. This input is 10 times that size. At
    /// `opt-level = 1`, alone, the run takes 0.03 s at a load average of 41 to 53. With the scan
    /// it takes 3.3 s at a load average of 32 to 35. These two were measured in the default
    /// profile.
    #[test]
    fn copies_should_finish_a_long_chain_in_linear_time() {
        let n = 16_000;
        let callees: Vec<Vec<usize>> = (0..n)
            .map(|f| if f + 1 < n { vec![f + 1] } else { vec![] })
            .collect();
        let unit_of: Vec<usize> = (0..n).map(|function| function % 64).collect();
        let copied = copies(
            &vec![S; n],
            &vec![tir::Inlining::Default; n],
            &callees,
            &unit_of,
            64,
            OptLevel::O2,
        );
        // Unit 0 owns the functions 0, 64, 128 and so on, and copies all the others after 0.
        let owned_after_0 = (n - 1) / 64;
        assert_eq!(copied[0].len(), n - 1 - owned_after_0);
    }

    #[test]
    fn partition_should_copy_no_plain_callee_at_o0() {
        let mir = mir_of(CALLS_STEP);
        let units = partition(&mir, &sizes_of(&mir), 2, OptLevel::O0, &[]);
        assert!(
            units
                .iter()
                .all(|unit| !unit.placement.contains(&Placement::Copy)),
            "{units:?}"
        );
    }

    /// A `main` that calls the small function `step` twice: a function with one call site would go
    /// to the unit of its caller.
    const CALLS_STEP: &str = "fn step(i: i64) -> i64 { i * 3 + 1 }
fn main() {
    let mut sum = 0
    for i in 0..10 {
        sum += step(i) % 7 + step(i + 1)
    }
    print(sum)
}";

    #[test]
    fn partition_should_copy_a_small_callee_at_o2_and_o3() {
        let mir = mir_of(CALLS_STEP);
        let at = |name: &str| {
            (mir.functions.iter().position(|f| f.name == name)).expect("the program has it")
        };
        let (step, main) = (at("step"), at("main"));
        for level in [OptLevel::O2, OptLevel::O3] {
            let units = partition(&mir, &sizes_of(&mir), 2, level, &[]);
            let own = (units
                .iter()
                .position(|u| u.placement[main] == Placement::Own))
            .expect("a unit owns `main`");
            assert_eq!(units[own].placement[step], Placement::Copy);
            assert_eq!(units[1 - own].placement[step], Placement::Own);
        }
    }

    #[test]
    fn groups_should_join_a_one_call_site_function_to_its_caller() {
        // main -> a -> b, each called once: one group, named by its lowest id.
        assert_eq!(
            groups(&[1, 1, 1], &[vec![1], vec![2], vec![]], 100),
            [0, 0, 0]
        );
        // The same chain with the ids reversed: 0 is called by 3, and 3 by 2, and 2 by 1.
        let callees = [vec![], vec![2], vec![3], vec![0]];
        assert_eq!(groups(&[1; 4], &callees, 100), [0, 0, 0, 0]);
    }

    #[test]
    fn groups_should_keep_a_function_with_two_call_sites_apart() {
        // main calls `b` twice.
        assert_eq!(groups(&[1, 1], &[vec![1, 1], vec![]], 100), [0, 1]);
        // `c` is called by `a` and by `b`.
        assert_eq!(groups(&[1; 3], &[vec![2], vec![2], vec![]], 100), [0, 1, 2]);
    }

    #[test]
    fn groups_should_stop_at_the_cap() {
        // main -> a -> b -> c, each of size 2 and called once, with a cap of 6. `a` and `b` join
        // `main` (4, then 6). `c` would make 8, so it stays out.
        let callees = [vec![1], vec![2], vec![3], vec![]];
        assert_eq!(groups(&[2; 4], &callees, 6), [0, 0, 0, 3]);
    }

    #[test]
    fn groups_should_end_on_a_cycle() {
        // a and b call only each other.
        assert_eq!(groups(&[1, 1], &[vec![1], vec![0]], 100), [0, 0]);
        // `c` is called by `b`. The group of `a` and `b` has size 2, and `c` makes 3, under the
        // cap of 4. A group that meets itself again must not count its size twice (2 + 2 = 4 fits
        // the cap, and 4 + 1 would stop `c`).
        let callees = [vec![1], vec![0, 2], vec![]];
        assert_eq!(groups(&[1; 3], &callees, 4), [0, 0, 0]);
    }

    #[test]
    fn groups_should_not_join_a_self_call() {
        // The one call site of `b` is in `b`, so `b` has no caller and `main` does not call it.
        assert_eq!(groups(&[1, 1], &[vec![], vec![1]], 100), [0, 1]);
        // `b` is called by `main` and by itself: two call sites.
        assert_eq!(groups(&[1, 1], &[vec![1], vec![1]], 100), [0, 1]);
    }

    /// A program of ten functions: `main` calls `helper` once, and eight functions that nothing
    /// calls are large, so that a unit of one eighth of the program holds `main` and `helper`.
    fn one_call_site_program() -> String {
        let mut source =
            "fn helper(n: i64) -> i64 { n + 1 }\nfn main() { print(helper(1)) }\n".to_owned();
        for pad in 0..8 {
            let sum = (0..20)
                .map(|k| format!("n + {k}"))
                .collect::<Vec<_>>()
                .join(" + ");
            let _ = writeln!(source, "fn pad{pad}(n: i64) -> i64 {{ {sum} }}");
        }
        source
    }

    #[test]
    fn partition_should_put_a_one_call_site_function_with_its_caller() {
        let mir = mir_of(&one_call_site_program());
        let sizes = sizes_of(&mir);
        let at = |name: &str| {
            (mir.functions.iter().position(|f| f.name == name)).expect("the program has it")
        };
        let (helper, main) = (at("helper"), at("main"));
        assert_eq!(mir.functions.len(), 10);
        assert!(
            sizes[helper] + sizes[main] <= sizes.iter().sum::<usize>() / 8,
            "the premise: a unit's share holds both: {sizes:?}"
        );
        for (level, name) in [(OptLevel::O0, "O0"), (OptLevel::O2, "O2")] {
            let units = partition(&mir, &sizes, 8, level, &[]);
            let owner = |function: usize| {
                (units.iter())
                    .position(|unit| unit.placement[function] == Placement::Own)
                    .expect("a unit owns it")
            };
            assert_eq!(owner(helper), owner(main), "{name}");
            // Every unit still owns a function.
            for unit in &units {
                assert!(unit.placement.contains(&Placement::Own), "{unit:?}");
            }
        }
    }

    #[test]
    fn exported_should_mark_a_function_called_from_another_unit() {
        // main (unit 0) calls a (unit 1); a calls b (unit 1). Only `a` is called across units.
        let callees = [vec![1], vec![2], vec![]];
        let inlining = [tir::Inlining::Default; 3];
        let exported = exported(
            &[0, 1, 1],
            &[vec![], vec![]],
            &callees,
            &inlining,
            &[],
            None,
            &[],
        );
        assert_eq!(exported, [false, true, false]);
    }

    #[test]
    fn exported_should_not_mark_a_function_called_only_from_its_own_unit() {
        let callees = [vec![1, 1], vec![], vec![]];
        let inlining = [tir::Inlining::Default; 3];
        let exported = exported(
            &[0, 0, 1],
            &[vec![], vec![]],
            &callees,
            &inlining,
            &[],
            None,
            &[],
        );
        assert_eq!(exported, [false, false, false]);
    }

    #[test]
    fn exported_should_count_the_calls_of_a_copy() {
        // Unit 1 owns `b` and copies `a` (unit 0), which calls `c` (unit 0): `a` and `c` are
        // referenced from unit 1 (the copy calls `c`, and `b` calls `a`).
        let callees = [vec![2], vec![0], vec![]];
        let inlining = [tir::Inlining::Default; 3];
        let exported = exported(
            &[0, 1, 0],
            &[vec![], vec![0]],
            &callees,
            &inlining,
            &[],
            None,
            &[],
        );
        assert_eq!(exported, [true, false, true]);
    }

    #[test]
    fn exported_should_mark_main_when_the_c_main_is_in_another_unit() {
        let callees = [vec![], vec![]];
        let inlining = [tir::Inlining::Default; 2];
        let unit_of = [0, 1];
        let at = |main| {
            exported(
                &unit_of,
                &[vec![], vec![]],
                &callees,
                &inlining,
                &[],
                Some(main),
                &[],
            )
        };
        // The C `main` is in unit 0.
        assert_eq!(at(0), [false, false]);
        assert_eq!(at(1), [false, true]);
    }

    #[test]
    fn exported_should_mark_test_functions_outside_unit_zero() {
        let callees = [vec![], vec![], vec![]];
        let inlining = [
            tir::Inlining::Default,
            tir::Inlining::Always,
            tir::Inlining::Default,
        ];
        let exported = exported(
            &[0, 1, 1],
            &[vec![], vec![]],
            &callees,
            &inlining,
            &[],
            None,
            &[true, true, false],
        );
        assert_eq!(exported, [false, true, false]);
    }

    #[test]
    fn exported_should_mark_a_pinned_function() {
        let callees = [vec![], vec![]];
        let inlining = [tir::Inlining::Default; 2];
        let exported = exported(
            &[0, 0],
            &[vec![]],
            &callees,
            &inlining,
            &[false, true],
            None,
            &[],
        );
        assert_eq!(exported, [false, true]);
    }

    #[test]
    fn exported_should_skip_an_inline_callee_unless_pinned() {
        // Unit 0 calls `@inline` function 1 (unit 1) and pinned `@inline` function 2 (unit 1).
        let callees = [vec![1, 2], vec![], vec![]];
        let inlining = [
            tir::Inlining::Default,
            tir::Inlining::Always,
            tir::Inlining::Always,
        ];
        let exported = exported(
            &[0, 1, 1],
            &[vec![1, 2], vec![]],
            &callees,
            &inlining,
            &[false, false, true],
            None,
            &[],
        );
        assert_eq!(exported, [false, false, true]);
    }

    /// A program of three functions: `big` of 101 steps, `other` of 100, and `main`,
    /// which calls both once. `big` is the largest, so the greedy rule puts `other` and `main`
    /// together, apart from `big`.
    fn big_and_main_program() -> String {
        let function = |name: &str, steps: usize| {
            let body: Vec<String> = (0..steps).map(|k| format!("    s += n + {k}")).collect();
            let body = body.join("\n");
            format!("fn {name}(n: i64) -> i64 {{\n    let mut s = n\n{body}\n    s\n}}\n")
        };
        format!(
            "{}{}fn main() {{ print(big(1) + other(2)) }}\n",
            function("big", 101),
            function("other", 100)
        )
    }

    #[test]
    fn partition_should_cap_a_group_at_a_share_and_the_largest_function() {
        let mir = mir_of(&big_and_main_program());
        let sizes = sizes_of(&mir);
        let at = |name: &str| {
            (mir.functions.iter().position(|f| f.name == name)).expect("the program has it")
        };
        let (big, other, main) = (at("big"), at("other"), at("main"));
        let total = sizes.iter().sum::<usize>();
        // The premise: `big` and `main` do not fit in a share of 2 units, but fit in a share
        // plus the largest function.
        assert!(sizes[big] + sizes[main] > total / 2, "{sizes:?}");
        assert!(
            sizes[big] + sizes[main] <= total / 2 + sizes[big],
            "{sizes:?}"
        );
        // All three together do not fit in it.
        assert!(total > total / 2 + sizes[big], "{sizes:?}");
        let units = partition(&mir, &sizes, 2, OptLevel::O0, &[]);
        assert_eq!(units.len(), 2, "{sizes:?}");
        let owner = |function: usize| {
            (units.iter())
                .position(|unit| unit.placement[function] == Placement::Own)
                .expect("a unit owns it")
        };
        assert_eq!(owner(big), owner(main));
        assert_ne!(owner(big), owner(other));
    }

    #[test]
    fn partition_should_export_only_what_another_unit_calls() {
        let mir = mir_of(&one_call_site_program());
        let sizes = sizes_of(&mir);
        let at = |name: &str| {
            (mir.functions.iter().position(|f| f.name == name)).expect("the program has it")
        };
        let (helper, main) = (at("helper"), at("main"));
        let units = partition(&mir, &sizes, 8, OptLevel::O0, &[]);
        // `helper` is in the unit of `main`, so nothing calls across units; unit 0 holds the C
        // `main`, and `main` is exported unless its unit is 0.
        let owner = (units.iter())
            .position(|unit| unit.placement[main] == Placement::Own)
            .expect("a unit owns `main`");
        let exported = &units[0].exported;
        assert!(!exported[helper]);
        assert_eq!(exported[main], owner != 0);
        assert!(
            units
                .iter()
                .all(|unit| Arc::ptr_eq(&unit.exported, exported))
        );
    }

    /// Two large functions that nothing calls, a small `main` that calls `helper` twice, so that
    /// the greedy rule puts `main` in the last of 3 units.
    fn main_in_a_late_unit_program() -> String {
        let pad = |name: &str| {
            let body: Vec<String> = (0..100).map(|k| format!("    s += n + {k}")).collect();
            format!(
                "fn {name}(n: i64) -> i64 {{\n    let mut s = n\n{}\n    s\n}}\n",
                body.join("\n")
            )
        };
        format!(
            "{}{}fn helper(n: i64) -> i64 {{ n + 1 }}\nfn main() {{ print(helper(1) + helper(2)) }}\n",
            pad("pad0"),
            pad("pad1")
        )
    }

    #[test]
    fn partition_should_export_the_entry_function_that_mir_names() {
        let mut mir = mir_of(&main_in_a_late_unit_program());
        let main = mir.main.expect("a built program has an entry function");
        // The entry is the id in `mir`, not the function with the name `main`.
        mir.functions[main].name = "start".to_owned();
        let units = partition(&mir, &sizes_of(&mir), 3, OptLevel::O0, &[]);
        assert_eq!(units.len(), 3);
        assert_ne!(
            units[0].placement[main],
            Placement::Own,
            "the premise: not in unit 0"
        );
        assert!(units[0].exported[main]);
    }

    #[test]
    fn named_should_read_the_order_of_the_variable() {
        assert_eq!(Order::named(Some("forward")), Order::Forward);
        assert_eq!(Order::named(Some("reverse")), Order::Reverse);
        for other in [
            None,
            Some(""),
            Some("Forward"),
            Some("threads"),
            Some("both"),
        ] {
            assert_eq!(Order::named(other), Order::Threads, "{other:?}");
        }
    }

    #[test]
    fn threads_should_use_a_thread_for_each_unit_up_to_the_cores() {
        let cores = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        assert_eq!(threads(1), 1);
        assert_eq!(threads(cores), cores);
        assert_eq!(threads(cores + 5), cores);
    }

    #[test]
    fn schedule_should_run_every_unit_on_the_calling_thread_when_no_worker_starts() {
        REFUSE_THREADS.set(true);
        let results = schedule(5, 3, Order::Threads, |unit| (unit, thread::current().id()));
        let here = thread::current().id();
        assert_eq!(results, (0..5).map(|unit| (unit, here)).collect::<Vec<_>>());
    }

    #[test]
    fn helper_methods_should_pin_only_eq_display_and_any_table_methods() {
        let src = "interface Tag {\n    fn tag(self) -> i64\n}\n\
            struct S {\n    v: i64\n}\n\
            extend S: Tag {\n    fn tag(self) -> i64 { self.v }\n}\n\
            extend S: Eq {\n    fn eq(self, other: S) -> bool { self.v == other.v }\n}\n\
            extend S: Display {\n    fn to_string(self) -> string { \"s\" }\n}\n\
            fn main() {\n    let s = S(v: 1)\n    print(s.tag())\n    print(s == s)\n    print(s)\n}\n";
        let ast = parse_ok(src);
        let (program, diagnostics) =
            crate::check::check(&ast, &prelude_program(PRELUDE_SOURCE), src, &[]);
        let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
        let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
        let pinned = helper_methods(&program, program.functions.len());
        let eq_methods = program
            .conformances
            .iter()
            .filter(|&(iface, _)| iface == program.lang.eq || iface == program.lang.display)
            .flat_map(|(_, c)| c.methods.iter().map(|m| m.func()))
            .collect::<Vec<_>>();
        let tag_methods = program
            .conformances
            .iter()
            .filter(|&(iface, _)| iface != program.lang.eq && iface != program.lang.display)
            .flat_map(|(_, c)| c.methods.iter().map(|m| m.func()))
            .collect::<Vec<_>>();
        assert_eq!(eq_methods.len(), 2);
        assert_eq!(tag_methods.len(), 1);
        assert!(eq_methods.iter().all(|id| pinned[id.0]));
        assert!(tag_methods.iter().all(|id| !pinned[id.0]));
    }

    fn check_inline_order(row: &str, src: &str, acyclic: bool) {
        let mir = mir_of(src);
        let order = inline_order(&mir);
        let n = mir.functions.len();
        let mut sorted_order = order.clone();
        sorted_order.sort_unstable();
        assert_eq!(
            sorted_order,
            (0..n).collect::<Vec<_>>(),
            "row `{row}`: result should be a permutation of ids: {order:?}"
        );
        let mut pos = vec![0; n];
        for (at, &id) in order.iter().enumerate() {
            pos[id] = at;
        }
        let non_always: Vec<usize> = (0..n)
            .filter(|&id| mir.functions[id].inlining != tir::Inlining::Always)
            .collect();
        assert_eq!(
            &order[..non_always.len()],
            non_always.as_slice(),
            "row `{row}`: non-inline functions should come first in id order: {order:?}"
        );
        if acyclic {
            for (caller, function) in mir.functions.iter().enumerate() {
                if function.inlining != tir::Inlining::Always {
                    continue;
                }
                for callee in function.callees() {
                    if mir.functions[callee].inlining == tir::Inlining::Always {
                        assert!(
                            pos[caller] < pos[callee],
                            "row `{row}`: caller `{}` ({caller} at {}) should precede callee `{}` ({callee} at {}) in {order:?}",
                            function.name,
                            pos[caller],
                            mir.functions[callee].name,
                            pos[callee]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn inline_order_should_put_each_inline_caller_before_its_callee() {
        check_inline_order(
            "callees first",
            "@inline\nfn f1(x: i64) -> i64 { x + 1 }\n\
             @inline\nfn f2(x: i64) -> i64 { f1(x) + 1 }\n\
             @inline\nfn f3(x: i64) -> i64 { f2(x) + 1 }\n\
             @inline\nfn f4(x: i64) -> i64 { f3(x) + 1 }\n\
             fn g() {}\n\
             fn main() {\n    print(f4(0))\n    g()\n}\n",
            true,
        );
        check_inline_order(
            "callers first",
            "@inline\nfn h3(x: i64) -> i64 { h2(x) + 1 }\n\
             @inline\nfn h2(x: i64) -> i64 { h1(x) + 1 }\n\
             @inline\nfn h1(x: i64) -> i64 { x + 1 }\n\
             fn main() { print(h3(0)) }\n",
            true,
        );
        check_inline_order(
            "triangle",
            "@inline\nfn a(x: i64) -> i64 { c(x) + b(x) }\n\
             @inline\nfn b(x: i64) -> i64 { c(x) + 1 }\n\
             @inline\nfn c(x: i64) -> i64 { x + 1 }\n\
             fn main() { print(a(0)) }\n",
            true,
        );
        check_inline_order(
            "direct recursion",
            "@inline\nfn r(n: i64) -> i64 { if n <= 0 { 0 } else { r(n - 1) } }\n\
             fn main() { print(r(3)) }\n",
            false,
        );
        check_inline_order(
            "mutual recursion",
            "@inline\nfn ea(n: i64) -> i64 { if n <= 0 { 0 } else { eb(n - 1) } }\n\
             @inline\nfn eb(n: i64) -> i64 { if n <= 0 { 1 } else { ea(n - 1) } }\n\
             fn main() { print(ea(3)) }\n",
            false,
        );
    }

    fn synthetic_inline_program(callees: &[Vec<usize>]) -> mir::Program {
        let functions = callees
            .iter()
            .enumerate()
            .map(|(id, list)| {
                let stmts = list
                    .iter()
                    .map(|&callee| mir::Statement::Assign {
                        dest: None,
                        value: mir::Rvalue::Call {
                            func: tir::FuncId(callee),
                            args: Vec::new(),
                            borrowed: Vec::new(),
                            span: crate::source::Span::new(0, 0),
                            quiet: false,
                        },
                    })
                    .collect();
                mir::Function {
                    name: format!("f{id}"),
                    params: 0,
                    borrowed: Vec::new(),
                    move_params: Vec::new(),
                    muts: Vec::new(),
                    ret: tir::Type::UNIT,
                    is_test: false,
                    prelude: false,
                    quiet: false,
                    fixed: false,
                    raw_receiver: false,
                    env: Vec::new(),
                    inlining: tir::Inlining::Always,
                    locals: Vec::new(),
                    blocks: vec![mir::Block {
                        stmts,
                        term: mir::Terminator::Return(None),
                    }],
                    loops: Vec::new(),
                    owners: rustc_hash::FxHashMap::default(),
                }
            })
            .collect();
        mir::Program {
            functions,
            main: None,
            display_adapters: rustc_hash::FxHashMap::default(),
            eq_adapters: rustc_hash::FxHashMap::default(),
        }
    }

    #[test]
    fn inline_order_should_take_linear_steps() {
        assert_near_linear_at(256, |n| {
            let callees: Vec<Vec<usize>> = (0..n)
                .map(|f| if f + 1 < n { vec![f + 1] } else { vec![] })
                .collect();
            let mir = synthetic_inline_program(&callees);
            INLINE_ORDER_STEPS.set(0);
            let order = inline_order(&mir);
            assert_eq!(order.len(), n);
            INLINE_ORDER_STEPS.get()
        });
        assert_near_linear_at(256, |n| {
            let callees: Vec<Vec<usize>> = (0..n)
                .map(|f| {
                    let next = (f / 2 + 1) * 2;
                    if next + 1 < n {
                        vec![next, next + 1]
                    } else if next < n {
                        vec![next]
                    } else {
                        vec![]
                    }
                })
                .collect();
            let mir = synthetic_inline_program(&callees);
            INLINE_ORDER_STEPS.set(0);
            let order = inline_order(&mir);
            assert_eq!(order.len(), n);
            INLINE_ORDER_STEPS.get()
        });
    }
}
