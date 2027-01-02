# Colorless structured concurrency and task panic unwinding

Status: proposed, 2026-12-30; amended 2026-12-31. Builds on
[ADR 0005](0005-reference-counting.md),
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0010](0010-tasks-share-no-objects.md),
[ADR 0025](0025-mir-holds-every-count.md),
[ADR 0027](0027-what-sisu-is-for.md),
[ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md), and
[ADR 0040](0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md).
It also builds on
[ADR 0043](0043-mut-parameters-copy-in-and-out.md),
[ADR 0046](0046-structs-replace-classes.md),
[ADR 0047](0047-deep-show-and-equality-grow-the-stack.md),
[ADR 0051](0051-a-failure-is-written-t-or-e.md),
[ADR 0057](0057-move-only-structs.md),
[ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md),
[ADR 0061](0061-closures-capture-by-copy.md), and
[ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md).

[ADR 0010](0010-tasks-share-no-objects.md) sets Sisu's memory isolation rule:
tasks share no mutable heap objects, and counts stay non-atomic.
Horizon 2 services need a full concurrency model on top of that rule.
They need structured task lifetimes, deadlock-resistant channels, high-scale
I/O, and task-isolated panic unwinding that runs `drop` blocks.

## Decision

1. **One colorless concurrency model across every scale.**
   Sisu has no `async` or `await` keywords and no function coloring.
   Normal functions run inside tasks, call blocking I/O and channel methods,
   and compose without split sync and async libraries.
   Runtime scaling changes from 1:1 OS threads to M:N stackful tasks without
   changing user syntax.

2. **Compile-time scoped tasks without lifetimes.**
   `Scope` is a `NoCopy` runtime handle passed as a plain parameter to
   `fn scope<R: NoCopy>(body: (Scope) -> R) -> R`.
   Under [ADR 0057](0057-move-only-structs.md) and
   [ADR 0061](0061-closures-capture-by-copy.md), a plain `NoCopy` parameter
   cannot move (`E0185`), return, store, or capture (`MoveOnlyNeedsCopy`).
   That proves at compile time that `Scope` never escapes its call, with no
   borrow checker or lifetimes.
   When `R` is a result `T | E` and `body` returns `Err`, `scope` cancels its
   remaining siblings automatically.
   This removes the need for a separate `try_scope` function (decided
   2026-12-31).
   `scope` and `scope_with` are compiler-known runtime intrinsics, justified
   under [ADR 0041](0041-special-cases-are-attributes-not-compiler-name-lists.md)
   because `mono` emits the `Err`-cancelling exit path when concrete `R` is
   `Result`.
   Checking concrete `R` in `mono` keeps
   [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md)
   intact and also cancels when `scope` runs inside a generic wrapper.
   `scope_with` moves an outer `NoCopy` value (such as a `TcpListener`) into
   the scope body and follows the same `Err`-cancellation and exit rules.
   Every task spawned inside a scope finishes before that scope returns.
   Finished tasks are reaped continuously so long-lived server scopes keep
   bounded memory.
   Scope exit, cancellation, and panic precedence follow these rules:
   - Normal return from `scope` waits for all remaining child tasks.
   - `s.cancel()` signals cooperative cancellation to every child task in `s`.
   - Cooperative cancellation unwinds a task at its next blocking wait (I/O,
     channel, `select`, `join`, timer) or Stage 2 preemption poll.
     Unwinding runs the task's `drop` blocks.
     Cancellation stays pending and does not unwind during a `drop` block,
     while a `mut` slot is empty, or inside a C callback.
     It takes effect at the next wait or poll after leaving that region.
     Blocking waits inside `drop` run normally up to their own deadline.
     When a cancelled task enters or waits on a `scope`, that scope cancels
     its children.
     In Stage 1, a CPU loop with no blocking waits observes cancellation only
     if it polls `is_cancelled()`.
   - `Task<T: NoCopy>: NoCopy` has a consuming `join(move self) -> T | Panic`.
     Consuming `self` makes double-join a compile error (`E0184`) and lets
     `join` return a move-only `T`.
     `Panic` (`Panic: Error`) distinguishes cancellation from a crash.
   - Dropping an unjoined `Task<T>` early detaches the handle without
     cancelling the task; the scope still waits for it.
   - A panic in a task whose `Task<T>` handle is still live only records the
     failure on that handle.
     Remaining siblings and the scope body cancel in four cases: a panicked
     handle drops unjoined, a detached task panics, a `T | E` scope body
     returns `Err`, or the scope body panics.
     A panic in an `isolated: true` task is never one of those four cases.
     Spawning into a cancelled scope returns an immediately cancelled task
     without starting new work.
     The scope waits for all siblings to unwind.
   - After all children finish, scope exit resolves in strict order:
     1. If a child's panic cancelled the scope body, that child panic wins and
        propagates regardless of what the body does after cancellation.
     2. A panic in the scope body wins and propagates.
        A body unwinding from cancellation is not a body panic.
        With no child panic, parent-task cancellation continues in the parent
        task.
     3. When `scope` returns `T | E`, an `Err` return from the body wins and
        returns that failure.
     4. Otherwise, the first panic from a task not joined before scope exit
        propagates as a panic.
     A scope never re-panics for a task that ended from cancellation.
     Returning an unjoined `Task<T>` from `scope` does not suppress rule 4;
     join inside the scope to receive `T | Panic` as a value.
   - For long-running servers where one failing request must not fail the
     accept loop, `s.spawn` and `s.spawn_with` both take
     `isolated: bool = false` and optional `on_panic`.
     This isolates per-task panics and reaps finished tasks without separate
     `spawn_isolated` functions (decided 2026-12-31).

3. **Explicit `NoCopy` transfer into tasks via `spawn_with` (under review before Stage 1).**
   `s.spawn` takes a copyable closure `() -> R`.
   Closures forbid `NoCopy` captures
   ([ADR 0061](0061-closures-capture-by-copy.md)).
   So `s.spawn_with` moves a `NoCopy` value directly into the new task:
   `spawn_with<A: NoCopy, R: NoCopy>(self, move arg: A, f: (move A) -> R, isolated: bool = false, ...)`.
   Named handlers pass directly (for example `s.spawn_with(move conn, handle)`),
   preserving Sisu's single function type with no `FnOnce` split.
   Before locking in `*_with` twins (`scope_with`, `spawn_with`,
   `blocking_with`), the Stage 1 spec will test whether a narrow one-shot
   move-closure parameter removes them cleanly (decided 2026-12-31).

4. **Split `NoCopy` channels with auto-close and bounded capacity.**
   `channel<T: NoCopy>(capacity: n)` returns a pair
   `(Sender<T>, Receiver<T>)` of `NoCopy` handles backed by synchronized
   runtime state ([ADR 0046](0046-structs-replace-classes.md)).
   - `tx.send(move value)` (omitting `move` for copyable values) blocks when
     full and returns `unit | ChannelClosed` when no receiver remains
     ([ADR 0040](0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md)).
     A failed `send` drops the unsent value at once.
     A cancelled `send` releases or skips any reserved ring slot so receivers
     never stall.
   - `rx.recv()` returns `T?`, yielding queued messages in send order and
     `None` once closed and drained.
   - Explicit `tx.clone()` and `rx.clone()` opt into multiple producers or
     consumers.
   - Dropping the last `Sender<T>` closes the channel automatically, even
     during panic unwinding.
     Dropping the last `Receiver<T>` wakes blocked senders with
     `ChannelClosed` and drops queued undelivered messages in FIFO order.
   - Moving a single `Sender<T>` into a producer leaves no forgotten copy in
     the parent scope.
     When a caller uses `tx.clone()` for multiple producers, it must drop the
     original `tx` so the channel closes when workers finish.
   - `select` waits across channel operations, task joins, cancellation, and
     deadlines.
     It chooses ready arms round-robin from after its last choice so one hot
     channel cannot starve other arms.
   - Values crossing a task boundary obey
     [ADR 0010](0010-tasks-share-no-objects.md) and these rules:
     - Copyable heap graphs deep-copy once per crossing using a visited map so
       shared blocks keep their DAG shape.
     - Slices ([ADR 0042](0042-a-slice-shares-its-block.md)) copy only their
       visible element range, not their full backing block.
     - Closures deep-copy their captured environment recursively through a
       generated helper and copy their code pointer; captureless function
       pointers copy in O(1).
     - `any` tables (`codegen/any.rs`) add a `DEEP_COPY` slot taking the
       crossing's visited map.
     - Every type holding a move-only part (structs, enums, arrays, optionals,
       results, and iterators) crosses by move: move-only parts move and
       copyable counted parts deep-copy
       ([ADR 0046](0046-structs-replace-classes.md)).
     - Deep copy uses an explicit work list or `sisu_stack_grow` so deep
       chains never overflow the stack
       ([ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md),
       [ADR 0047](0047-deep-show-and-equality-grow-the-stack.md)).
     - Read-only string literal globals with sentinel count
       `STATIC_STRING_COUNT` (`i64::MIN.cast_unsigned()`) share in O(1) without
       copying.
       Top-level `const` values fold to literals in `check/constant.rs`, so
       string constants share through those same literal globals.
     - Zero-copy read-only sharing (`Shared<T>`) is deferred to its own Stage 2
       ADR (decision 7).

```sisu
fn produce(move tx: Sender<string>) {
    for line in read_lines("big.txt") {
        let Ok(_) = tx.send(line) else { return }
    }
}

fn count_words(move rx: Receiver<string>) -> i64 {
    let mut words = 0
    while let line = rx.recv() {
        words += word_count(line)
    }
    words
}

fn main() -> unit | Panic {
    let total = scope(s => {
        let (tx, rx) = channel<string>(capacity: 100)
        let producer = s.spawn_with(move tx, produce)
        let mut workers: [Task<i64>] = []
        for _ in 0..4 {
            workers.push(s.spawn_with(rx.clone(), count_words))
        }
        drop(move rx)
        let mut sum = 0
        while let w = workers.pop() {
            sum += w.join()?
        }
        producer.join()?
        sum
    })?
    print("words: {total}")
}
```

5. **Task-isolated panic unwinding with LLVM DWARF tables.**
   When a task panics, it unwinds its frames, releases live counted values,
   and runs `NoCopy` `drop` blocks in reverse order
   ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
   It then delivers a `Panic` value to `join()` or its enclosing `scope`.
   An uncaught panic in `main` unwinds `main`'s frames, writes the panic line
   to stderr, and exits with code 101
   ([ADR 0040](0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md)).
   A `main() -> unit | Panic` returning `Err(Panic)` prints the error and
   exits with code 1 ([ADR 0051](0051-a-failure-is-written-t-or-e.md)).
   A first panic raised inside a `drop` block starts normal unwinding and
   still drops remaining fields, array elements, and enclosing locals.
   Assignment evaluates the right side first.
   It then moves the old value out, stores the new value, and drops the old
   value (amending [ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
   This avoids double drops on a first panic inside `drop`.
   A second panic inside `drop` while already unwinding prints the first panic
   message and an abort notice to stderr.
   The process then aborts at once with a non-zero exit.
   Compiler and runtime unwinding follow these rules:
   - **No Sisu panic ever unwinds across a Rust frame.**
     `crates/runtime` keeps Rust `panic = "abort"` so Rust runtime bugs never
     unwind across the C ABI.
     Runtime panic and panicking I/O helpers (`sisu_panic*`, `sisu_print_*`,
     `sisu_show_stdout`, `sisu_read_line` in `codegen/abi.rs`) never unwind.
     They release any held lock (such as `STDIN`), record the formatted panic
     payload, and return status to generated code.
     Generated LLVM IR then calls `_Unwind_RaiseException` with a Sisu
     personality function.
   - The deferred-drop drain loop ([ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md))
     runs in generated LLVM IR using non-unwinding runtime push/pop helpers.
     Counting drop landing pads restore the drop depth on unwind.
     If a queued `drop` panics, the drain loop's landing pad finishes draining
     the queue, clears `DEFERRED`'s draining flag, and resumes unwinding.
   - `sisu_stack_grow` ([ADR 0047](0047-deep-show-and-equality-grow-the-stack.md))
     runs a generated catch thunk on the new stack segment.
     That thunk returns any caught Sisu panic across `psm`, and generated
     code re-raises it on the caller's segment.
   - A panic reaching a synchronous C callback boundary
     ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)) prints
     its message to stderr and aborts the process without unwinding C frames.
   - `mir` decides unwinding points through one exhaustive `can_panic` match
     over statements, rvalues, and terminators (arithmetic, shifts, `Check`,
     `MakeUnique`, `ArrayFill`, `Push`, `Release`, and calls).
     Unwind edges sit explicitly in the CFG so `liveness`, `OwnedWalk`,
     `BorrowWalk`, and `certify` see every unwind path.
     Codegen lowers those edges to LLVM `invoke` and `landingpad`.
     Codegen-only helpers that call user code (`drop`, `show`, `==`) emit
     their own landing pads.
   - `mir/drops.rs` restricts `abort_skips` to true process-abort paths
     (double panic and out-of-memory).
     Each scope emits one shared cleanup chain that landing pads enter at
     their newest live local.
     Each entry for a local that can die before a later panic point tests a
     drop flag or null slot.
     Last-use moves and early releases clear that state, costing one store per
     such local on the normal path.
     This keeps cleanup IR linear instead of growing the per-local liveness
     debt row in `docs/register.md` to quadratic size.

6. **Uniform in-place `*mut T` pointer ABI for `mut` parameters.**
   This resolves the open unwinding hazard in
   [ADR 0046](0046-structs-replace-classes.md) and
   [ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md) and amends
   [ADR 0043](0043-mut-parameters-copy-in-and-out.md).
   Every `mut` parameter uses one uniform `*mut T` pointer ABI across direct
   calls, `DynCall`, `CallValue`, and `mir/adapt.rs` thunks.
   `Out`, `SetOut`, `last_outs`, and `OutArgs::Forward` retire.
   - **Direct places (taken):** After `MakeUnique` and sibling overlap checks
     pass, struct fields and array elements (counted, uncounted, or `NoCopy`)
     pass their in-place address as `*mut T`.
     This removes uncounted-sibling demotion in `mut_take_flags`.
     Boxed optional fields (`F?`) unbox into a local slot and write back on
     both normal return and unwind.
     For `DynCall`, `any` table entries make the box unique and pass a pointer
     to its payload.
     Disjoint `mut` pointers carry `noalias` once overlap checks and
     [ADR 0029](0029-parameters-are-borrowed-unless-consumed.md) plain-argument
     retains prove no alias exists.
   - **Copy-in places (non-taken):** Move-only (`NoCopy`) `mut` arguments
     never use the copy-in path, even with over six `mut` arguments on one
     root.
     Copy-in applies only to copyable values: map entries, user `Indexable`
     places, dynamic-index overlap fallback, `--no-take`, and over six
     copyable `mut` arguments on one root.
     The caller copies into a caller-frame alloca, passes its `*mut T`, stores
     it back on normal return, and drops the temporary on unwind.
   - **Never empty without explicit `move`:** No pass (`mir/ownership.rs` or
     `mir/drops.rs`) moves out of or releases a copyable `mut` parameter
     before the statement that stores its new value.
     `mir/certify.rs` enforces this invariant, so only an explicit user `move`
     empties a `mut` slot.
     As a trade-off, `cells = grow(cells, n)` retains `cells` across `grow`
     (triggering copy-on-write if `grow` mutates its copy).
     Callers wanting in-place updates pass `grow(mut cells, n)` per
     [ADR 0043](0043-mut-parameters-copy-in-and-out.md).
   - **Empty `mut` slot on unwind:** A callee can empty a `mut` parameter or a
     `drop`-less composite field path with an explicit `move`, whether
     copyable or `NoCopy`.
     If a panic occurs before restoring that slot, a tracked per-slot empty
     flag stays set.
     The unwind pad detects any empty flag, prints the first panic message and
     abort notice to stderr, and aborts the process.
     Callers avoid this window with `exchange(mut x, move next)`.
   - **Observability on unwind:** This amends
     [ADR 0043](0043-mut-parameters-copy-in-and-out.md): on normal return,
     in-place and copy-in stay indistinguishable.
     On panic unwind, direct places keep writes made before the panic while
     copy-in places keep their pre-call value.
     `--no-take` differential tests verify non-panicking paths.

7. **Two-stage runtime evolution: Stage 1 reactor to Stage 2 M:N scheduler.**
   - **Stage 1 (1:1 OS threads + non-blocking I/O reactor).**
     Each task runs on a Rust `std::thread`, while sockets, pipes, and timers
     wait on `epoll`, `kqueue`, or `io_uring`.
     Blocking waits check cancellation tokens and deadlines from the start.
     Stage 1 makes all shared runtime and generated state thread-safe before
     spawning OS threads: `LIVE` (`crates/runtime/src/lib.rs`), `STDIN`
     (`crates/runtime/src/stdin.rs`, returning an owned copy under lock),
     `DEFERRED` (`crates/runtime/src/deferred.rs`),
     `STACK_LIMIT` (`crates/runtime/src/stack.rs`),
     `@sisu_rc.depth` and `@sisu_rc.deferred` (`crates/sisuc/src/codegen/deep.rs`),
     and the [ADR 0051](0051-a-failure-is-written-t-or-e.md) error return trace.
   - **Stage 2 (M:N work-stealing stackful scheduler + `Shared<T>`).**
     The runtime multiplexes many stackful tasks over OS worker threads under
     the same user API.
     - Each task stack starts with a root DWARF CFI catch frame so `libunwind`
       unwinds only that task's stack and stops before the OS worker frame.
     - Pooled fixed-size task stacks disable transparent huge pages on Linux
       (`MADV_NOHUGEPAGE`) and reclaim pages on pool return (`MADV_DONTNEED`).
       Codegen emits LLVM stack probes above guard pages and switches hardware
       shadow stacks when enabled.
       Each parked stackful task still touches at least one 4 KiB page, trading
       higher idle memory for colorless stacks.
     - Per-worker ready queues avoid LIFO push-to-front starvation.
       Stage 2 also supports a single-thread seeded scheduler mode for Horizon
       3 `sisu verify` determinism
       ([ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md)).
     - Per-thread state (`DEFERRED`, `@sisu_rc.depth`,
       `@sisu_rc.deferred`, and error return trace) moves to per-task context
       before task migration is enabled.
     - `sisu_stack_grow` runs either on the OS worker stack or against
       per-task stack bounds rather than `psm`'s cached OS thread limit.
     - Compiler-inserted preemption polls at loop back-edges and function
       entries prevent tight CPU loops from starving sibling tasks or ignoring
       cancellation.
     - Calling an `extern fn` ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md))
       from a Stage 2 task switches onto the OS worker thread's full stack and
       marks the worker in-C.
       A runtime monitor detaches any worker blocked in C past a short
       threshold and wakes a replacement worker.
       A task inside a synchronous C callback stays pinned to its OS worker
       until C returns.
     - `blocking` and `blocking_with(move arg, f)` offload long CPU or
       blocking work to a dedicated OS thread pool explicitly.
     - Zero-copy read-only sharing (`Shared<T>`) is deferred to its own
       Stage 2 ADR.
       That ADR must guarantee that no non-atomic retain, release, or
       copy-on-write check touches a shared block.
       This holds inside `read`, any closure, and every callee.

8. **Compile-time data-race freedom and loud deadlock detection.**
   Value isolation ([ADR 0010](0010-tasks-share-no-objects.md)) and
   single-owner `NoCopy` moves prevent data races in safe Sisu at compile
   time.
   Safe Sisu has no `Mutex<T>` or shared mutable cells, eliminating
   lock-ordering deadlocks.
   Structured `scope` and single-owner moved channels prevent orphaned waits
   and single-producer forgotten-close deadlocks structurally.
   Because general channel deadlock freedom is undecidable, Stage 2 adds a
   global deadlock check.
   The check fires when every live task waits on channels, `join`, or `scope`
   with no pending I/O, timer, or C call.
   After two consecutive quiescent ticks with no progress, it aborts loudly
   with a report.

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  `Scope: NoCopy` prevents escaped scopes statically without a borrow checker.
  Split `NoCopy` channels auto-close on normal exit and panic unwind.
  Uniform `*mut T` keeps `drop` invariants intact during panics.
  One failing request does not stop a server, except in the abort cases of
  decisions 5 and 6 (or OOM and stack overflow).
- **Simplicity.**
  One colorless model works across CLI tools, scripts, and high-scale services
  without `async`/`await` coloring, `FnOnce` splits, or dual `mut` ABIs.
- **Performance.**
  DWARF unwinding keeps the non-panicking hot path branch-free.
  Stage 2 M:N scheduling scales concurrent connections while keeping ordinary
  reference counts non-atomic.

## Prior art

- **Erlang / Elixir processes and supervisors.**
  Isolated heaps with message copying prevent data races and let one failing
  task crash without corrupting sibling state.
  Sisu keeps isolated values and adds typed channels, structured scopes, and
  native `drop` unwinding.
- **Go goroutines, channels, and `g0`/`entersyscall`.**
  Go proves colorless M:N stackful concurrency with automatic OS-stack
  switching and worker handoff on C calls, plus global deadlock detection.
  Sisu removes Go's shared mutable data races and replaces manual `close()`
  with split `NoCopy` auto-closing handles.
- **Rust `std::thread::scope`, `mpsc`/`crossbeam`, and `take_mut`.**
  Rust splits `Sender`/`Receiver` for auto-close on drop, uses LLVM DWARF
  unwinding with double-panic abort, and aborts if a panic leaves a
  taken-out mutable borrow empty.
  Sisu gets non-escaping `Scope` from `NoCopy` plain parameters instead of
  lifetimes.
- **Swift `TaskGroup` and Kotlin `coroutineScope`.**
  Structured scopes cancel siblings on failure and wait for every child before
  returning.
- **Vx (`vx-lang/Vx`) stackful tasks and formal progress model.**
  Vx demonstrates pooled fixed stacks with `MADV_NOHUGEPAGE`, page
  reclamation, and stack probes.
  It also demonstrates round-robin `select`, cancelled-send slot skips,
  shielded `drop` cancellation, C-callback pinning, and two-tick deadlock
  checking.
  Sisu pairs these runtime lessons with `epoll`/`kqueue`/`io_uring` (instead
  of `poll()`) and native panic unwinding.

## Considered options

- **`async`/`await` colored coroutines (Rust, Swift, Python).**
  Rejected by [ADR 0027](0027-what-sisu-is-for.md).
  Coloring duplicates standard library APIs and leaks execution strategy into
  every caller signature.
- **One-shot `move` closures or special `spawn` blocks.**
  Open until the Stage 1 spec (decision 3).
  They split the uniform closure model of
  [ADR 0061](0061-closures-capture-by-copy.md) and add a second closure kind.
  `spawn_with` keeps one function type and makes cross-task moves visible.
- **Single copyable `Channel<T>` with manual `close()` (Go).**
  Rejected.
  Forgetting `close()`, panicking in a producer, or keeping a parent handle
  copy alive deadlocks consumers silently.
- **Keeping `Statement::Take` + `Out` ABI and aborting on unwind for `drop` structs.**
  Rejected.
  Any panic inside `f(mut conn.buf)` on a struct with a `drop` block would
  abort the entire server process.
- **Hidden unwind-flag return ABI instead of LLVM DWARF unwinding.**
  Rejected.
  Checking a hidden unwind flag after every panicking call adds branch and
  code-size overhead to every program, including single-threaded tools.
- **Shared-flag branch on every RC header in this ADR.**
  Deferred.
  Testing every array and box count for a shared bit adds a branch to
  single-threaded programs without measured need.
  `Shared<T>` gets its own Stage 2 ADR once benchmarks can weigh header marks
  against isolated read regions.
- **Direct `extern fn` execution on Stage 2 task stacks without OS-stack switch.**
  Rejected.
  C libraries such as SQLite and OpenSSL assume large OS stacks and can
  silently overflow a compact task stack or starve M:N workers.

## Consequences

- [ADR 0010](0010-tasks-share-no-objects.md) stays the memory-isolation record.
  When accepted, this ADR updates `site/src/decisions.html` for ADR 0010 and
  retires its outdated notes on panics and file handles.
- When built, this ADR amends [ADR 0043](0043-mut-parameters-copy-in-and-out.md)
  to a uniform `*mut T` ABI and amends
  [ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md) on assignment
  drop order.
  It also resolves the unwinding prerequisites in
  [ADR 0046](0046-structs-replace-classes.md) and
  [ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md).
- Unwinding requires exhaustive `can_panic` MIR unwind edges, shared per-scope
  cleanup chains (preserving the `docs/register.md` per-local liveness debt
  row), and LLVM `invoke`/`landingpad`.
  Generated-IR raising and draining ensure no Sisu panic crosses a Rust frame.
- Stage 1 makes `LIVE`, `STDIN`, `DEFERRED`, `STACK_LIMIT`, `@sisu_rc.depth`,
  `@sisu_rc.deferred`, and error return traces thread-safe; Stage 2 moves
  per-thread runtime state to per-task context.
- Horizon 2 concurrency implementation splits into two specs with Gherkin
  acceptance scenarios and `GLOSSARY.md` updates (`Panic`, `Scope`, `Task`,
  `Channel`, `ChannelClosed`).
  Stage 1 covers unwinding, uniform `*mut T` ABI, reactor, `scope`, split
  channels, `select`, and timeouts.
  Stage 2 covers M:N scheduling, preemption polls, C FFI stack trampoline, and
  global deadlock detection; `Shared<T>` gets its own Stage 2 ADR.
- Exact module path (`std.task` or `std.sync`), `select` syntax, `Panic`
  fields, `spawn(isolated: ...)` signatures, and the `*_with` versus
  one-shot closure choice wait for the Stage 1 spec.

## Reconsider when

- Passing multiple `NoCopy` handles through `spawn_with` or `scope_with`
  causes enough tuple-packing friction in real servers to justify a one-shot
  move closure (aligned with [ADR 0061](0061-closures-capture-by-copy.md)).
- Wrapping thread-affine C libraries via
  [ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md) needs a
  compile-time non-transferable marker (such as `NoSend`) to stop thread-bound
  C handles from crossing tasks.
- A target platform lacks reliable DWARF unwinding across custom M:N stacks
  and needs an alternative unwind path.
