# Tests run in isolated processes with compiler coverage

Status: accepted, 2026-12-27. Amends [ADR 0055](0055-attributes.md).

Sisu targets human and agent teams that need fast edit feedback and strict proof
that code works ([ADR 0027](0027-what-sisu-is-for.md)). This record sets the
split between `sisu test` and `sisu verify`, the `@test` attribute rules, the
single-binary child-process runner, and compiler-native coverage.

## Decision

- **Two commands: `sisu test` and `sisu verify`.** `sisu test` is the fast inner
  loop. It allows warnings, `todo`, skipped tests, and name filters. `sisu
  verify` is the strict acceptance gate. It enforces zero warnings, zero `todo`,
  test presence, zero skipped tests, runtime assertions, RC checks, ASan on
  Linux, and diff-scoped coverage. Explicit relaxation flags (`--min-coverage`,
  `--no-asan`) stay loud in text and JSON output.
- **`@test` attribute and live code (amends ADR 0055).** A test function is a
  top-level function marked `@test` with no type or value parameters and a
  `unit` return type (`unit | E` once Milestone 12 lands). Modifiers are
  labelled literal arguments (`timeout:`, `panic:`, `skip:`). Normal builds
  check every `@test` function and drop it during monomorphization, so `@test`
  never changes what a built program computes. `@test` functions join live code
  roots in all modes, and calling a `@test` function directly is an error.
- **`assert` in the prelude.** `assert(cond)` and `assert(cond, message)` join
  the built-in prelude
  ([ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)).
  `message` evaluates only on failure. Two-operand comparisons (`==`, `!=`,
  `<`, `<=`, `>`, `>=`) evaluate each side once. On failure, they format both
  sides with `quoted = true`, with no `W0015` warning on optionals. Comparison
  chains and move-only comparisons use plain boolean assertion output.
- **One test binary, one child process per test.** `sisu test` and `sisu verify`
  compile one executable with a dispatch entry. Each test runs in its own child
  process in parallel with `stdin` closed. Panics, timeouts, RC checks, and ASan
  state never bleed between tests, and `@test(panic: ...)` needs no unwinding.
  `exit_with_panic` writes the panic message to the child's report file so
  expected-panic checks cannot be spoofed by `eprint`. On Linux, `sisu verify`
  replaces `ASAN_OPTIONS` and clears `LSAN_OPTIONS` on every child. It disables
  LeakSanitizer only on `@test(panic: ...)` children.
- **Compiler-native coverage in `sisu verify`.** Coverage points are tagged
  during checking on user `tir` nodes and numbered before monomorphization.
  They cover function and written method entries, `if` branches, `match` arms,
  guarded arm fallthrough, `loop_body`/`loop_exit`, `let ... else`, `&&`/`||`,
  `??`, `?.` reads and writes, and comparison chains. Each point writes a byte
  into a shared `[u8; K]` bitmap defined in codegen unit 0 with hidden external
  linkage. Uninstantiated generics stay uncovered, and monomorphizations share
  one slot. `@test`, `fn main`, compiler-generated conformances, and `assert`
  conditions and messages are excluded. User `panic(...)` arms stay required.
  Coverage scopes to `git diff` by default and checks the whole file when clean,
  untracked, or outside git.

## Considered options

- **One executable per `@test`:** rejected. N link steps make the inner loop
  slow.
- **LLVM `instrprof` and `llvm-cov`:** rejected. It needs external LLVM tools
  and `compiler-rt` on user machines, hits the macOS `compiler-rt` mismatch, and
  mixes RC and bounds checks into coverage.
- **In-process worker pool:** rejected. Global `LIVE` counts, buffered stdout,
  and ASan state bleed between tests, and expected-panic tests still need child
  processes.
- **`assert_eq` / `assert_ne` in the prelude:** rejected. Power-assert `assert`
  keeps the prelude small
  ([ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)).
- **Excluding direct `panic(...)` arms from coverage:** rejected. It lets
  validation guards ship without expected-panic tests.
- **Shuffled determinism repeats in V1:** deferred. The runtime has no clock,
  randomness, environment, or file I/O yet, so isolated processes cannot fail a
  determinism check reliably. It joins `sisu verify` once Milestone 12 adds a
  non-deterministic input ([docs/register.md](../register.md)).

## Consequences

- The compiler owns `tir`/`mir` coverage instrumentation and the single-binary
  dispatch harness. This leaves a clean seam for single-binary mutation testing,
  `@property`, `@fuzz`, and runtime contracts.
- `GLOSSARY.md` adds **Test function**, **Verification gate**, and **Coverage
  point**, and updates **Live code** and **Prelude**.
- Normal builds (`sisu build`, `sisu run`) contain zero test code, assertion
  counters, or coverage bitmaps.

## Reconsider when

- Programs need `lcov` or `profraw` export for external coverage tools.
- Task-isolated in-process panic recovery makes per-test process spawning a
  measured bottleneck on large test suites.
- `--sanitize address` works on macOS and removes the macOS ASan skip in
  `sisu verify`.
- Horizon 2 adds injectable `time` and `rand` and triggers the deferred
  `determinism` gate in Horizon 3.

Note (2026-12-29): the four-horizon roadmap ([ADR 0027](0027-what-sisu-is-for.md))
moves the `determinism` gate from milestone 12 to Horizon 3, after Horizon 2
adds injectable `time` and `rand`. File I/O alone does not trigger it.
