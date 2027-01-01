# What Sisu is for

Status: accepted, 2026-12-29 (proposed 2026-10-19; amended 2026-12-27,
2026-12-29, 2026-12-31). "What Sisu is for" was accepted first, and "Capability horizons"
is accepted as of 2026-12-29. The 2026-12-27 amendment widens Sisu's target
domains to general-purpose native software above the operating system kernel.
The 2026-12-29 amendment replaces the proposed lean 1.0 gate with four
capability horizons. Sisu builds full systems, verification, metaprogramming,
and self-hosting capabilities before any stability freeze.

## What Sisu is for

**Who.** Curious developers and hobbyists, and possibly later teams that build
real products with it.

**What programs.** General-purpose native software above the operating system
kernel, built as a fast, small, reliable binary. Sisu fits these domains in
three tiers:

- **Natural fit:** command-line tools, scripts, compilers, linters, terminal
  interfaces, proxies, and services with isolated connections.
- **Fits with a specific design:** single-owner or sharded storage engines,
  data pipelines, simple games, WASI modules, and 64-bit embedded Linux
  programs. These use flat arrays with ids and keep few counted values in
  hot loops. WASI modules also need 32-bit target work.
- **Unproven (possible, no design yet):** desktop and mobile GUIs, browser
  front ends, large game engines, and parallel numerical compute. These need
  foreign-thread callback rules or browser bindings.

Value semantics moves costs instead of removing them. Programs with large
shared mutable state, or that run inside a host framework, fit Sisu less
well. They arrange data in flat arrays with ids, copy across tasks, and watch
for hidden copies on writes ([ADR 0046](0046-structs-replace-classes.md)).

Sisu grows through four capability horizons instead of rushing a lean 1.0
release. Real proof programs test the language before Sisu freezes stability.

**Why Sisu.** Native code that reads like Python, strict enough that
agent-written code is safe to accept, and fast and easy to verify. Agents now
write much of the code, so the slow step is no longer writing it but checking
it.

What Sisu checks today:

- Before the program runs, the checker rejects programs it can prove wrong. It
  reports independent errors together where it can recover, without a cascade
  of follow-on errors, each with a stable code, a JSON form and fixes where it
  can (ADR 0013).
- While it runs, integer overflow, division by zero and an index outside an
  array stop the program and name the line (ADR 0003, roadmap "What panics").
  A conversion that can fail returns an optional the program must handle
  (ADR 0018), and there is no null.

What it cannot check: `f64` follows IEEE 754, so an overflow gives infinity
and an invalid operation gives NaN without stopping (ADR 0017). No checker
can tell whether a program does what its author meant, and a weak test passes
a wrong algorithm. Sisu's checks give evidence that code is right, not proof,
so "safe to accept" means the evidence is cheap to get and hard to fake.

**How far.** From a learning project to a mature, self-hosted native language.
Until Horizon 4 begins, any change may break a program that compiled before
it. Stability promises start only after Horizons 1 to 3 prove the language.

## Capability horizons

Sisu organizes all planned work into four capability horizons. The
[Roadmap](../roadmap.md#capability-horizons) holds the full feature lists and
milestone order.

- **Horizon 1: Core language and correctness.** Finishes closures, iterators,
  `is`, `let`-chains, `.Variant`, `for a in mut xs`, `sisu fix`, `sisu guide`,
  `T | E`, `?`, implicit `drop` on `NoCopy`, tuples, newtypes, and core
  language completeness. It also lands incremental-ready modules, `--emit api`,
  and core data primitives (`string` methods, `Map`, `Set`, `Deque`, `Heap`,
  `Bytes`).
- **Horizon 2: Systems and application bring-up.** Adds `Arena<T>`,
  `FixedArray<T, N>`, `Simd<T, N>`, and the OS and app `std` battery (`io`,
  `fs`, `process`, `env`, `signal`, injectable `time` and `rand`, `net`,
  `json`). It also adds colorless high-scale I/O, C FFI
  ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)),
  `sisu.toml` packages with capability guards, core DX tools, and
  `selfhost/parser.sisu`. HTTP, TLS, SQLite, regex, and GUI stay outside `std`.
- **Horizon 3: Verification, metaprogramming, and self-hosting.** Adds
  advanced `sisu verify` gates (determinism, `@property`, `@fuzz`, `--mutate`,
  `where` invariants, offline Z3 verifier, and `--report-*`).
  It also adds `const fn` on a MIR interpreter, static compile-time reflection,
  `--lib` exports, `wasm32-wasip1`, Windows, and full self-hosted `sisuc`.
- **Horizon 4: Stability and maturity.** Freezes a formal specification (100%
  [ADR 0050](0050-reference-rules-have-ids-that-tests-name.md) rule IDs plus a
  grammar page), a stability and editions policy, and stable release promotion.

### Horizon 2 bring-up proof programs

Three concrete programs prove Horizon 2 works in real tools and services:

1. **A file-processing tool:** reads a directory of text files, aggregates
   them, and prints a report. A missing or unreadable file reports its path
   and exits non-zero, not with a panic.
2. **A script that drives other programs:** started with `sisu run`, it spawns
   subprocesses, parses output, and checks exit status.
3. **A small service:** a TCP service behind a proxy that handles concurrent
   connections, survives per-task panics, and stops cleanly on signal.

### Non-goals

These hold across every horizon:

- **Threads that share mutable heap objects.** Tasks share no objects; only
  channel and task handles are shared (ADR 0010, proposed). Databases whose
  threads share one mutable buffer pool are out of scope; a sharded engine is
  the alternative.
- **Freestanding targets.** Bare-metal kernels, OS drivers, bootloaders and
  `no_std` targets are out of scope. They require fallible domain-specific
  allocators, raw memory control and no hidden allocations or panics.
- **Borrow-checker lifetimes and allocator parameters on core types.** Core
  types (`[T]`, `string`, `struct`, `enum`) take no lifetime parameters
  ([ADR 0005](0005-reference-counting.md),
  [ADR 0046](0046-structs-replace-classes.md)). By decision of this ADR, they
  also take no allocator parameters; each program chooses one global
  allocator at link time ([ADR 0031](0031-compiled-programs-allocate-with-mimalloc.md)).
  Keeping this boundary preserves verifiability and simplicity
  ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).
- **`async`/`await` function coloring and `defer`.** Concurrency uses one
  colorless task model, and cleanup uses implicit `drop` on `NoCopy` structs.
- **Python compatibility.** Sisu borrows Python's look, not its dynamic
  typing, its semantics or its libraries.
- **Zero-cost abstractions.** Sisu pays for reference counting and run-time
  checks to stay correct (ADR 0003, ADR 0005), and optimizations remove only
  what they can prove unnecessary (ADR 0006).

## Still to decide

- **Budgets.** Start time, binary size, and peak memory gates for the Horizon 2
  bring-up proof programs.
- **The stability promise (Horizon 4).** What keeps compiling across releases,
  how features deprecate, and whether Sisu uses editions.
- **Text width and graphemes.** A format width counts code points today, and
  `chars()` splits grapheme clusters (ADR 0014). Decide whether `std` needs
  display width or grapheme segmentation before Horizon 4.
- **Dependency capability granularity.** Start with `import unsafe` permissions
  in `sisu.toml`, and decide whether OS modules (`net`, `fs`, `process`) join
  the same permission list.
- **Exact task unwinding mechanics.** How stackful M:N tasks unwind frames to
  run `NoCopy` `drop` blocks cleanly when a task panics.

## Considered options

- **No stated domain:** every gap in the roadmap is equally urgent, so work
  cannot be ordered. This was the state before this ADR.
- **A lean 1.0 gate before systems, verification, reflection, and self-hosting:**
  rejected on 2026-12-29. Freezing compatibility early risks locking in designs
  before high-scale I/O, `Arena`, `const fn`, static reflection, and
  self-hosting stress-test the language.
- **Bare-metal kernels and OS drivers, competing with C, Rust and Zig:**
  rejected. These need fallible per-container allocators, raw memory control,
  and zero hidden panics, breaking ADR 0006.
- **Scripts only, run by an interpreter:** rejected. It gives up the small
  native binary that Sisu's target domains want.

## Consequences

- [docs/roadmap.md](../roadmap.md) organizes all future work into Horizons 1
  to 4 and drops the premature 1.0 framing.
- Every feature proposal states what it does for checking: compile error, loud
  run-time failure, or silent.
- Systems performance comes from flat arrays, `Arena<T>`, `FixedArray<T, N>`,
  `Simd<T, N>`, and LLVM without adding lifetimes or allocator parameters to
  core types.
- `sisu doc` and `///` prose doc generation stay out of the roadmap;
  compiler-generated `--emit api` provides an always-accurate interface view.

## Reconsider when

- A real workload in a target domain proves that link-time `--allocator`,
  `Arena<T>`, `FixedArray<T, N>`, and `Simd<T, N>` cannot meet its memory or
  latency budget.
- Demand for an isolated freestanding subset (without heap allocation or
  reference counting) justifies maintaining a second language profile.
