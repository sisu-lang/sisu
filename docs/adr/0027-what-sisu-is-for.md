# What Sisu is for

Status: proposed, 2026-10-19; amended 2026-12-27, 2026-12-29. This ADR has two
parts, accepted separately. "What Sisu is for" records the owner's answers and
is accepted on its own. The 2026-12-27 amendment widens Sisu's long-term target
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
release. Real proof programs test each horizon before Sisu freezes stability.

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

Sisu organizes its roadmap into four horizons ([Roadmap](../roadmap.md)). Each
horizon ends with concrete proof programs and verification gates.

### Horizon 1: Core language and correctness

Finishes everyday language syntax, error handling, resource cleanup, modules,
and core data primitives:

- **Sequence:** closures and iterators (M9), `T | E` and `?` (M12), implicit
  `drop` blocks on `NoCopy` structs, named arguments/tuples/newtypes (M10),
  and incremental-ready modules with `pub` (M11).
- **Completeness:** `where` associated-type constraints, default interface
  methods, raw/multiline strings, byte literals, checked/saturating integer
  operations, and endian byte conversions.
- **Core primitives:** everyday `string` methods (`split`, `trim`, `find`,
  `replace`, `starts_with`, `ends_with`, `from_utf8`), `Map`, `Set`, `Deque`,
  `Heap`, sorting, and `Bytes`/`ByteBuf`.

### Horizon 2: Systems and application bring-up

Makes Sisu practical for real CLI tools, scripts, proxies, services, and
low-level data tools. Three bring-up proof programs validate it:

1. **A file-processing tool:** reads a directory of text files, aggregates
   them, and prints a report. A missing or unreadable file reports its path
   and exits non-zero, not with a panic.
2. **A script that drives other programs:** started with `sisu run`, it spawns
   subprocesses, parses output, and checks exit status.
3. **A small service:** a TCP service behind a proxy that handles concurrent
   connections, survives per-task panics, and stops cleanly on signal.

Horizon 2 adds:

- **Systems data and performance:** `Arena<T>`, `FixedArray<T, N>`, and
  portable `Simd<T, N>` vectors lowered to LLVM vector IR.
- **Standard library battery:** `io` (`Reader`/`Writer`), `fs`/`path`,
  `process`, `env`, `signal`, injectable `time`, injectable `rand` (PRNG and
  OS CSPRNG), `net` (TCP/UDP/Unix), and `json`. HTTP, TLS, SQLite, regex,
  and GUI stay outside `std` as packages.
- **Colorless high-scale I/O:** structured tasks (`scope`, `spawn`, `Channel`,
  `select`, cancellation, timeouts, and task-isolated panic recovery with `drop`
  unwinding). The runtime starts on 1:1 threads plus a non-blocking reactor,
  then scales to an M:N work-stealing stackful scheduler with `Shared<T>`.
- **C FFI ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)):**
  module-level `import unsafe`, per-call `unsafe`, `CPtr<T>`, `extern struct`,
  and standalone `sisu-bindgen`.
- **Packages:** `sisu.toml` with path and Git dependencies, minimal version
  selection, `sisu.lock`, workspaces, `---` script frontmatter,
  `@non_exhaustive`, and dependency capability (`import unsafe`) permissions.
- **Tooling and targets:** `sisu fmt`, `sisu fix`, `sisu lsp`, incremental
  builds, DWARF debug info, panic stack traces, and stack-overflow reporting.
  Horizon 2 also adds a Tree-sitter grammar, `sisu bench`, static musl Linux,
  `--target` cross-compilation, and `selfhost/parser.sisu`.

### Horizon 3: Verification, metaprogramming, and self-hosting

Builds Sisu's standout verification tooling, compile-time power, extra
targets, and full self-hosting before any stability freeze:

- **Advanced `sisu verify` gates:** determinism (`--repeat`, `--seed`),
  `@property` with shrinking, `@fuzz`, and user-code mutation testing
  (`--mutate`). It also adds struct `where` invariants, an optional offline Z3
  verifier (`requires`/`ensures`, `@checkfree`/`@noalloc` over
  `--emit mir-json`), `--report-*` checks, and `--emit api`.
- **Compile-time evaluation and reflection:** explicit `const fn` on a
  deterministic MIR interpreter, plus static compile-time reflection
  (`fields_of`, `variants_of`, respecting `pub` with zero runtime metadata).
- **Targets and embedding:** `--lib` static/shared library builds with C ABI
  exports, `wasm32-wasip1` (including a browser playground), and Windows.
- **Self-hosting:** full `sisuc` compiler written in Sisu, targeting LLVM
  through Horizon 2's C FFI.

### Horizon 4: Stability and maturity

Freezes the language only after Horizons 1 to 3 prove it on real software and
self-hosting:

- A formal language specification built from `docs/reference/` with 100%
  [ADR 0050](0050-reference-rules-have-ids-that-tests-name.md) rule IDs and a
  complete grammar page.
- A stability, deprecation, and editions policy.
- Stable release promotion (`releases/latest/` switches from nightly builds to
  stable releases).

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
