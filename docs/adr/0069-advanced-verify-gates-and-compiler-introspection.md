# Advanced `sisu verify` gates and compiler introspection

Status: proposed, 2026-12-31; amended 2026-12-31. Amends
[ADR 0055](0055-attributes.md) (adds `@property` and `@fuzz`) and builds on
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0010](0010-tasks-share-no-objects.md),
[ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md),
[ADR 0021](0021-a-loop-makes-its-written-arrays-unique-before-it-starts.md),
[ADR 0025](0025-mir-holds-every-count.md),
[ADR 0030](0030-match-takes-its-scrutinee-apart.md), and
[ADR 0033](0033-every-language-feature-has-a-generator-rule.md).
Also builds on
[ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md),
[ADR 0042](0042-a-slice-shares-its-block.md),
[ADR 0043](0043-mut-parameters-copy-in-and-out.md),
[ADR 0045](0045-codegen-units-split-by-default.md),
[ADR 0057](0057-move-only-structs.md),
[ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md),
[ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md),
[ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md),
[ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md), and
[ADR 0068](0068-compile-time-evaluation-uses-const-and-mir.md).

[ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md)
established `sisu test`, the six `sisu verify` gates, the single-binary
child-process runner (`crates/sisuc/src/test_runner.rs`), and compiler-native
coverage (`@__sisu_cov`).
Horizon 3 extends that same single-binary harness with determinism checks,
property testing, coverage-guided fuzzing, and diff-scoped mutation testing.
It also adds static MIR performance reports and `--emit mir-json`; `--emit api`
moves earlier into Milestone 11 when modules arrive (amended 2026-12-31).
Core-language struct `where` invariants (`docs/register.md`) and function
contracts (`input {}`, `output {}`, `@checkfree`, `@noalloc`) stay in separate
Horizon 3 ADRs.

## Decision

1. **`determinism` gate (`--repeat`, `--seed`) joins `sisu verify`.**
   This implements the deferred `docs/register.md` ruling (2026-12-27) once
   Horizon 2 delivers injectable `time`, injectable `rand`, and
   [ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md)
   Stage 2's single-thread seeded task scheduler.
   - **Harness seeding (`crates/runtime/src/test_support.rs`).**
     `parse_c_argv` adds `--sisu-seed <u64>`.
     Both `sisu test` and `sisu verify` default `--seed` to `0` and always
     pass `--sisu-seed` to every child process.
     When set, the child test runtime seeds the default injectable `std.rand`
     PRNG and selects ADR 0063 Stage 2's single-thread seeded scheduler.
     It also sets the default injectable `std.time` virtual clock to a fixed
     deterministic epoch.
     That clock advances deterministically on explicit test-clock calls and
     seeded task sleeps or yields, avoiding hangs on deadline loops.
   - **Gate behavior in `sisu verify`.**
     `determinism` runs by default in `sisu verify` with `--repeat 2` and the
     active `--seed` (default `0`, printed in text and JSON output).
     `--repeat 1` disables the `determinism` gate and reports the relaxation
     loudly in text and JSON output, matching `--min-coverage` and `--no-asan`
     in [ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md).
     Dispatch order is fixed: repeat 1 runs in declaration order, repeat 2 runs
     in reverse order, and repeat 3 or higher uses a `--seed`-driven shuffle.
     When a non-skipped `@test`, `@property`, or `@fuzz` corpus replay passes
     (or matches its expected panic) in every repeat, all five fields must
     match across repeats.
     Those fields are status and exit code, panic message, `assert_count`,
     `@__sisu_cov`, and captured stdout and stderr bytes (up to
     `MAX_CAPTURE_BYTES`).
     For targets that fail, time out, or abort under ASan (whose stderr holds
     PIDs or lacks `SSRT`), `determinism` compares status only.
     Any mismatch fails `determinism` and prints the target name, seed, repeat
     index, and first differing field.

2. **`@property` uses a shrinkable `std.testing.Gen` choice stream.**
   - **Attribute and signature (`crates/sisuc/src/check/attribute.rs`).**
     Amending [ADR 0055](0055-attributes.md), `@property` marks a top-level
     function with no type parameters and one parameter `mut g: Gen`
     ([ADR 0043](0043-mut-parameters-copy-in-and-out.md)).
     Its return type is `unit` (or `unit | E` once Milestone 12 lands).
     `Gen` lives in `std.testing` to keep
     [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)'s
     prelude small.
     Optional labelled literal arguments are `cases: N` (positive integer,
     default `100`), `timeout: N` (whole-property and per-shrink-trial seconds),
     and `skip: "..."`.
     `@property` conflicts with `@test` and `@fuzz`.
     Calling a `@property` function directly is a compile error, and `main`
     cannot carry `@property`.
     Normal builds check and keep `@property` functions live before dropping
     them in `mono.rs` (matching `@test`).
     In `sisu verify`, `tests-present` accepts any `@test`, `@property`, or
     `@fuzz` function, and `no-skipped` rejects `skip:` on all three.
     Files with any of the three need no `main` in `check`, `test`, or
     `verify`.
     `@property` functions are excluded from required coverage points.
     The harness resets `ASSERT_COUNT` before each case so every passing case
     must execute at least one `assert` (`assertions` gate).
   - **Shrinkable choice stream (`std.testing.Gen`).**
     `Gen` is a `NoCopy` struct ([ADR 0057](0057-move-only-structs.md)) passed
     as `mut g: Gen` so callers cannot duplicate its stream state.
     Each draw records bounded choices into a shortlex-ordered choice buffer
     (the Hypothesis Conjecture model).
     Core methods cover `bool()`, `u8()`, `i64()`, `i64_in(lo..=hi)`, `f64()`,
     `char()`, `string()`, `bytes()`, `choice(n)`, `assume(cond: bool) -> bool`,
     and `Gen.from_bytes(data: [u8])`.
     `g.assume(cond)` sets a runtime discard flag in
     `crates/runtime/src/test_support.rs` (reset beside `ASSERT_COUNT` before
     each case or `@fuzz` input) when `cond` is `false` and returns `cond`.
     It uses no ADR 0063 DWARF unwinding (amended 2026-12-31).
     Authors write `if !g.assume(cond) { return }` in `unit` properties and
     `if !g.assume(cond) { return {} }` in `unit | E` properties.
     Both forms drop every local cleanly and keep `@property` portable to
     `wasm32-wasip1`.
     When a fixed stream (`--sisu-input-file`, `--replay`, `Gen.from_bytes`)
     runs out of bytes in `@property` or `@fuzz`, `Gen` sets that runtime
     discard flag.
     It then returns the smallest valid value for that draw.
     `SSRT` (`finish_report`) carries the runtime discard flag, so any return
     or panic after it is set counts as discarded instead of failed.
     Retry `r` of case `k` derives deterministically from `(seed, k, r)`,
     clears recorded choices for that case, and resets `ASSERT_COUNT`,
     retrying up to a fixed discard cap.
     Exceeding the cap fails the property so vacuous assumptions never pass.
     Choices from `--sisu-input-file`, `--replay`, or `Gen.from_bytes` are
     fixed and never retry; a discarded input ends the trial at once.
     A discarded shrink trial does not count as a failure, a discarded `@fuzz`
     input passes, and a discarded `--replay` reports that the input violates
     assumptions.
     In `@test` or `main`, `assume(false)` returns `false` and drawing past
     the end of `Gen.from_bytes` panics.
   - **Write-ahead execution, leak attribution, and parent-driven shrinking.**
     On the passing fast path, one isolated child runs all `cases` in-process
     from `--sisu-seed <u64>` and `--sisu-cases <N>` with no per-case process
     spawn.
     Case `k` (initial retry `r = 0`) derives deterministically from
     `(seed, k, 0)`.
     Before starting case `k`, the child flushes `k` to a pre-opened progress
     file (`--sisu-progress-file <path>`).
     It never encodes `k` in its exit code, avoiding collisions with `0`, `2`,
     `101`, `102`, and 8-bit wrap.
     After each case, the harness checks `LIVE` delta == `0` under
     `--rc-checks`.
     Under ASan, it checks leaks per case via recoverable LSan or isolated
     case re-runs after an exit-time LSan failure.
     When case `k` fails without a choice stream (panic, `Err`, timeout, RC
     fault, leak, or ASan abort), the parent reads `k` from the progress file.
     It then re-runs case `k` once in a fresh child that flushes each drawn
     choice before returning it to user code.
     If case `k` passes when re-run alone (such as a whole-property timeout),
     the parent skips shrinking.
     It reports the original failure, the count of finished cases, and the
     `--seed` command, with no `--replay` line.
     When case `k` reproduces, the parent `test_runner.rs` runs bounded
     shortlex shrinking (deleting chunks, zeroing, and halving choices up to a
     trial cap).
     Each shrink trial runs in a fresh isolated child via `--sisu-input-file
     <path>`.
     Failure output prints both `sisu test --seed <S> --filter <name> <file>`
     and `sisu test --replay <hex> --filter <name> <file>`.
     Printed `@property` and `@fuzz` repro commands also carry the build flags
     of the failing run (`--rc-checks`, `--sanitize address`, `--allocator`,
     `-O`).
     With `--replay`, `--filter` requires an exact match on one `@property`
     name (overriding substring matching; any other match is a usage error).

```sisu
import std.testing.Gen

@property(cases: 200)
fn range_length(mut g: Gen) {
    let lo = g.i64_in(-100..=100)
    let hi = g.i64_in(lo..=100)
    assert(clamp_range(lo, hi).len() == hi - lo + 1)
}
```

3. **`@fuzz` replays saved corpus regressions by default and fuzzes with
   `@__sisu_cov` on demand.**
   - **Attribute and signature (`crates/sisuc/src/check/attribute.rs`).**
     Amending [ADR 0055](0055-attributes.md), `@fuzz` marks a top-level
     function with no type parameters, one parameter `data: [u8]`, and return
     type `unit` (or `unit | E` once Milestone 12 lands).
     Structured fuzz targets wrap `data` with `Gen.from_bytes(data)`.
     Optional labelled literal arguments are `timeout: N` (per-input seconds,
     default `1`) and `skip: "..."`.
     `@fuzz` conflicts with `@test` and `@property`, cannot sit on `main`,
     cannot be called directly, stays live in `check` and `build`, and drops
     in `mono.rs`.
     `@fuzz` targets are excluded from required coverage points and exempt
     from `sisu verify`'s `assertions` gate because crash and memory safety
     need no dummy `assert(true)`.
   - **Corpus replay in `sisu test` and `sisu verify`.**
     Saved regression inputs live under `testdata/fuzz/<target>/` beside
     `sisu.toml` (or beside the source file for standalone files).
     `<target>` is `<module_path>.<fn_name>` in projects and
     `<file_stem>.<fn_name>` for standalone files, so two files in one folder
     never collide.
     Passing `--fuzz` with `-e` is a usage error.
     In default `sisu test` and `sisu verify`, each `@fuzz` target replays
     every file in its corpus directory in isolated child processes.
     When no directory exists, it replays one empty-slice `[]` smoke input,
     contributing to `@__sisu_cov`.
   - **Coverage-guided fuzzing (`--fuzz`) and worker loop contract.**
     `sisu test --fuzz` (using existing `--filter` or positional `FILTER` to
     select targets) and `sisu verify --fuzz` accept `--fuzz-time <SECS>`,
     `--fuzz-runs <N>`, and `--seed <u64>`.
     Each budget applies per target: with neither flag, `--fuzz-time` defaults
     to `30` seconds, and with both, the first limit reached stops the target.
     `--fuzz` is a boolean flag with no value so `sisu test --fuzz app.sisu`
     parses `app.sisu` as the file.
     Both commands enable `coverage::number_program` and `@__sisu_cov` with no
     `libFuzzer` or external C++ runtime.
     Worker children (`--sisu-fuzz-worker <id>`) exchange length-prefixed
     inputs and `@__sisu_cov` bitmaps over dedicated non-stdin pipe file
     descriptors (`--sisu-fuzz-in <fd>`, `--sisu-fuzz-out <fd>`), keeping
     `stdin` closed per `docs/reference/testing.md`.
     In worker mode, `c_test_main` loops per input: it reads one byte slice,
     zeros `@__sisu_cov` and `ASSERT_COUNT`, and invokes the target.
     It verifies per-input `LIVE` delta == `0` under `--rc-checks`, then
     writes the bitmap without calling `sisu_test_finish_report` or clearing
     `COV_PTR`.
     On a crash, panic, ASan abort, RC fault, leak, or timeout, the parent
     already holds the failing input bytes.
     When a worker exits with the runtime discard flag set, the parent skips
     the input and respawns the worker instead of saving a crash.
     For an exit-time LSan leak, the parent re-runs the worker's recent inputs
     in isolated children to find the leaking one.
     It shrinks the failing input over fresh isolated children, writes it to
     `testdata/fuzz/<target>/<sha256>`, and fails with a one-command repro.

```sisu
@fuzz
fn parse_packet_safe(data: [u8]) {
    let _ = parse_packet(data)
}
```

4. **Single-binary diff-scoped mutation testing (`sisu verify --mutate`).**
   - **Opt-in gate (`mutate`).**
     `sisu verify --mutate` adds the `mutate` gate after `coverage`, scoped to
     changed lines via `crates/sisuc/src/coverage.rs` (`ResolvedScope`,
     `--since <REV>`, or `--all-mutations` for the whole file).
     `ResolvedScope::overlaps` tests each mutant's own `span` (not an
     enclosing `body_span`) to avoid false hits on pure deletions.
     When the baseline `tests` gate fails, `mutate` is skipped rather than
     scoring mutants against a broken baseline.
     `--min-mutation-score <PCT>` defaults to `100.0` and reports relaxations
     loudly; `--max-mutants <N>` caps work on large diffs with a loud warning
     when truncated.
   - **Pre-`mono` numbering and `@__sisu_mutant_id` ABI seam.**
     When `--mutate` is active in `CompileMode::Verify`, the compiler numbers
     mutation sites `1..=M` on user TIR before `mono.rs`.
     Exclusions match [ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md):
     `@test`, `@property`, `@fuzz`, `fn main`, generated conformances, `const`
     contexts, `assert` expressions, and compiler-generated unchecked ops
     (`BinaryOp::AddUnchecked`, `ShlUnchecked`, `ShrUnchecked`,
     `ShrZeroUnchecked`).
     Numbering before `mono.rs` gives each generic source line one mutant ID
     across all instantiations.
     Codegen defines `@__sisu_mutant_id: i64` initialized to `0` using the
     exact linkage rule of `declare_cov_global` (`crates/sisuc/src/codegen/mod.rs`):
     `Linkage::Internal` when unsplit, and unit-0 `Linkage::External` plus
     `GlobalVisibility::Hidden` when split.
     `c_test_main` passes `mutant_id_ptr: *mut i64` into `sisu_test_init`
     (matching `cov_ptr`), which stores the value parsed from
     `--sisu-mutant-id <id>` in `crates/runtime/src/test_support.rs`.
     Running with `@__sisu_mutant_id == 0` executes original unmutated code
     for the baseline gates, so mutation testing compiles and links once.
   - **Linear-IR lowering in `mir::lower` and `NoCopy` balance.**
     Operator mutation switches lower inside `mir::lower` (never by lifting
     `NoCopy` operands into TIR move temporaries).
     Operands stay in the exact mode the unmutated operator uses (scalars by
     value; counted and `NoCopy` operands read in place).
     Lowering then branches on `@__sisu_mutant_id == k` around the single
     mutated operator.
     Short-circuit `&&` and `||` mutations evaluate the left operand once and
     branch on `lhs ^ (mutant_id == k)` into one shared right-operand block.
     That keeps IR strictly O(N) with no `2^d` duplication on nested
     expressions.
     `mir::certify` runs unconditionally on every `--mutate` build (including
     release `sisu` binaries) to verify RC and `NoCopy` drop balance on every
     mutant branch.
     Initial type-preserving operators cover arithmetic (`+` and `-`, `*` and
     `/`, `%` to `/`) and comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`).
     They also cover booleans (`&&` and `||`, `!x` to `x`, `true` and `false`)
     and skipping `Stmt::Expr` of type `unit` (excluding `never`, bindings,
     loops, and assignments).
     They also cover copyable constant returns matching the function's return
     type (`0`, `1`, signed `-1`, `true`, `false`, `""`, `None`, and `[]`).
   - **Coverage-guided filtering and catch rules.**
     Each mutant maps to its enclosing `CoveragePoint`.
     Using each target's baseline `@__sisu_cov` bitmap, `test_runner.rs` runs
     only targets that covered that point.
     Fast `@test` targets run before `@property` and `@fuzz` replay, with
     `@property` shrinking disabled.
     A mutant is **caught** on the first target that fails, panics, trips RC
     checks or ASan, or hits its per-mutant timeout.
     That timeout is `max(2s, 3 * baseline)` capped by `--timeout`, recorded
     with catch reason `"timeout"` in JSON.
     An uncovered mutant or one where every covering target still passes is
     **survived** and fails the `mutate` gate when below
     `--min-mutation-score`.

5. **Static MIR reports (`--report-*`), `--emit api`, and `--emit mir-json`.**
   - **Library-friendly checking for introspection commands.**
     `sisu check --report-*`, `sisu build --emit api`, and `sisu build --emit
     mir-json` all check in `CompileMode::Check`.
     `check_main` (`crates/sisuc/src/check/mod.rs`) extends `CompileMode::Check`
     so library entries (`pkg.sisu` or `[lib]`,
     [ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md)) need
     no `main`, matching files with `@test`, `@property`, or `@fuzz`.
   - **MIR spans and deduplicated performance reports (`--report-checks`,
     `--report-copies`, `--report-allocs`).**
     Available on `sisu build` and `sisu check`.
     `sisu check` builds MIR once the unbuilt `docs/register.md` ruling
     ("`sisu check` builds the mir") lands, and `--report-copies` fulfills its
     2026-10-26 deliverable.
     All three flags conflict with `--emit` stages that stop before `mir`
     (`tokens`, `ast`, `tir`, `api`).
     To report exact source locations, `mir::Statement` carries a source `Span`
     propagated by every MIR pass (`lower`, `ownership`, `hoist`, `drops`,
     `elaborate`, `pairs`).
     Reports deduplicate monomorphizations to one entry per user source site,
     with an instance count when above 1.
     Prelude helper sites are attributed to the user call site
     (`Rvalue::Call.span`).
     Each report walks finalized `mir::Program` in one linear O(N) pass using
     an exhaustive match over `Statement`, `Rvalue`, `Terminator`, and
     `Projection` (no `_ =>`, matching `Rvalue::may_call_written`).
     Reports write via `Reporter` on stderr as text lines, or JSON Lines
     (`"kind": "report_check"`, `"report_copy"`, `"report_alloc"`) under
     `--format json`:
     - **`--report-checks`:** every MIR operation that can panic at run time.
       That includes `Projection::Index` (reads), `Statement::Check(Place)`
       (writes), `Statement::MakeUnique` path bounds, `TestPresentChain`
       indexes, and `Statement::Push` size checks.
       It also includes `Rvalue::Slice` (`safe == false`), `Rvalue::ArrayFill`
       length checks, and checked integer `Rvalue::Binary` and `Unary`
       (including prelude signed `abs`).
     - **`--report-allocs`:** every MIR operation that can call the allocator.
       That includes `Rvalue::ArrayLit` (including `[]`, which allocates a
       24-byte header today), `Rvalue::ArrayFill`, conditional
       `Statement::Push`, `Rvalue::Concat`, and `Rvalue::Interpolate`.
       It also includes `Rvalue::Chars`, `Bytes`, `Words`, `FromChars`,
       `Rvalue::ToAny`, `Rvalue::ReadLine`, conditional `Rvalue::Trim`, and
       conditional `Statement::MakeUnique`.
       Boxed `Rvalue::Struct` and `Variant` fields with `reuse[i] == None` and
       boxed `Statement::Store` when `reuse` may be `null` are included too.
       Inline `FixedArray` values ([ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md))
       and `STATIC_COUNT` frozen globals ([ADR 0068](0068-compile-time-evaluation-uses-const-and-mir.md))
       are excluded.
     - **`--report-copies`:** every MIR operation that retains or copies a
       counted value.
       That includes `Rvalue::Copy`, `Statement::MakeUnique` (reporting
       innermost-loop hoisting and outer-loop membership), `Rvalue::Trim`
       ([ADR 0042](0042-a-slice-shares-its-block.md)), and task-crossing deep
       copies ([ADR 0010](0010-tasks-share-no-objects.md),
       [ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md)).
   - **`--emit api` (Milestone 11, extends `Stage` in `crates/sisuc/src/lib.rs`).**
     Moves into Milestone 11 (Horizon 1) so people and coding agents get
     compact typed module APIs as soon as multi-file programs land (amended
     2026-12-31).
     Runs through `check` only (no `mono`, `mir`, or LLVM) and writes a
     compact, deterministic summary of every `pub` item to stdout.
     It includes `pub` structs (with `pub` fields and `..` for private fields),
     `pub` enums (with `@non_exhaustive`), `pub` interfaces, and `pub` aliases.
     It also includes `pub const`, `pub` functions, `pub const fn`, and
     `pub import` re-exports
     ([ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md)).
     Private items and bodies are omitted.
     It writes Sisu-signature text by default and one JSON document under
     `--format json`, replacing prose doc generators (`docs/roadmap.md`).
   - **`--emit mir-json` (extends `Stage` in `crates/sisuc/src/lib.rs`).**
     Stops after `mir::build` (no LLVM) and writes a versioned
     (`"schema_version": 1`) JSON dump of finalized concrete `mir::Program` to
     stdout.
     Each dump includes functions, typed locals, basic blocks, statements,
     terminators, spans, and type definitions (fields, variants, and boxed
     flags, with no LLVM `TargetData` dependency).
     It provides the decoupled seam for an optional offline Z3 verifier;
     normal `sisu build`, `check`, `test`, and `verify` never link or run Z3.
     Once Horizon 3 function contracts land, it also carries each `input {}` and
     `output {}` condition as a separate named check.

6. **Struct `where` invariants and function contracts stay separate Horizon 3
   ADRs.**
   Struct `where` invariants (`docs/register.md`, amended 2026-12-31) add
   core-language grammar, explicit constant versus `.checked(...)` constructors,
   and full field-write restrictions, so they get their own ADR.
   Function contracts (`input {}`, `output {}`, `@checkfree`, `@noalloc`, and
   offline Z3 checks over `--emit mir-json`) get their own ADR.

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Determinism repeats catch hidden randomness, clock, and task-order leaks;
  `@property` and `@fuzz` test inputs humans miss; `--mutate` proves tests
  detect changed-line regressions rather than just executing lines.
  Static MIR reports and `--emit api` expose exact surviving checks, copies,
  allocations, and public signatures to both humans and coding agents.
- **Simplicity and one obvious way ([ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md)).**
  All four verification tools (`@test`, `@property`, `@fuzz`, `--mutate`)
  share one compiled test binary, one `test_runner.rs` harness, one
  `@__sisu_cov` bitmap, and one `SSRT` report format.
  A single `std.testing.Gen` type replaces per-type `Arbitrary` and `Shrink`
  interfaces.
- **Performance.**
  Single-binary mutant schemata eliminates `M` separate compiles and links,
  and coverage-guided test filtering skips unrelated tests.
  Passing `@property` batches run in one child process, and `--emit api` stops
  after `check`.
- **Cost to values above performance.**
  Default `--repeat 2` doubles `sisu verify` test execution time unless
  relaxed with `--repeat 1`.
  `--report-checks` reports MIR-level surviving checks rather than post-LLVM
  `-O2` codegen.
  That trades LLVM-elimination visibility for deterministic `-O0`/`-O2` output
  that works in `sisu check`.

## Prior art

Checked against primary sources via GitHits on 2026-12-31.

- **Hypothesis Conjecture shrinker (`github:hypothesisworks/hypothesis@d772a421`,
  `hypothesis/src/hypothesis/internal/conjecture/shrinker.py:300-310`).**
  Hypothesis shrinks an underlying shortlex-ordered choice sequence
  (`ConjectureData`) so arbitrary structured and constrained generators shrink
  automatically without per-type `Shrink` implementations.
  Sisu adopts this model via `std.testing.Gen`.
- **Go `testing.F` integrated fuzzing (`github:golang/go@7e6bb527`,
  `src/testing/fuzz.go:242-246, 449-458, 510-514`).**
  Go replays saved seed corpus files during normal test runs and runs
  coverage-guided fuzzing only when requested.
  It writes each failing input into a committed regression corpus file.
  Sisu follows the same split for `@fuzz` and `testdata/fuzz/<target>/`.
- **`cargo-mutants` (`github:sourcefrog/cargo-mutants@a7a93224`,
  `DESIGN.md:25-28`, `book/src/using-results.md:44-51`).**
  External source-level mutation testing rebuilds and tests each mutant
  separately.
  Because `sisu` owns TIR, MIR, and `@__sisu_cov`, Sisu compiles mutant
  switches into one binary (`@__sisu_mutant_id`) and runs only covering tests.

## Considered options

- **Typed `@property` parameters via compiler-generated `Arbitrary` and
  `Shrink` interfaces (QuickCheck model).**
  Rejected.
  Requires two new compiler-generated interfaces and struggles with
  constrained inputs (`lo <= hi`) without rejection sampling or wrapper types.
- **External `libFuzzer` integration for `@fuzz`.**
  Rejected.
  Depends on `compiler-rt` fuzz libraries that differ across platforms and
  duplicates Sisu's existing `@__sisu_cov` instrumentation.
- **Recompile once per mutant for `sisu verify --mutate`.**
  Rejected.
  `M` full compiles and links make diff-scoped mutation testing slow in inner
  developer and agent loops.
- **Report surviving checks after LLVM `-O2` instead of finalized MIR.**
  Rejected.
  Couples `--report-checks` to LLVM version quirks and breaks
  `sisu check --report-checks`, where LLVM does not run.
- **Include struct `where` invariants and function contracts in this ADR.**
  Rejected.
  Mixing core-language type rules and formal contract syntax into a tooling
  ADR blurs module boundaries and leaves neither design sharp.

## Consequences

- `crates/sisuc/src/check/attribute.rs` adds `@property` and `@fuzz` to
  `ATTRIBUTES`, amending [ADR 0055](0055-attributes.md) alongside
  [ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md).
- `crates/sisuc/src/check/mod.rs` (`check_main`) allows ADR 0064 library
  entries (`pkg.sisu` or `[lib]`) without `main` in `CompileMode::Check` for
  `--emit api`, `--emit mir-json`, and `sisu check --report-*`.
- `std.testing` adds the `NoCopy` struct `Gen` with choice-stream recording
  and `Gen.from_bytes`; `@property`'s `assume(false)` uses normal control flow
  with no DWARF unwinding dependency.
- `crates/runtime/src/test_support.rs` extends `parse_c_argv`, `sisu_test_init`
  (accepting `mutant_id_ptr`), and `SSRT` for `--sisu-seed`, `--sisu-cases`,
  `--sisu-progress-file`, `--sisu-input-file`, `--sisu-fuzz-worker`,
  `--sisu-fuzz-in`, `--sisu-fuzz-out`, and `--sisu-mutant-id`.
  It also adds per-case `ASSERT_COUNT`, `LIVE`, and runtime discard-flag
  tracking in `SSRT`.
- `crates/sisuc/src/test_runner.rs` adds determinism repeat checking,
  write-ahead parent-driven shrinking, non-stdin pipe `@fuzz` workers with
  `testdata/fuzz/<target>/` corpus management, and coverage-filtered mutant
  execution.
- `crates/sisuc/src/coverage.rs` excludes `@property` and `@fuzz` bodies from
  required coverage points and shares `ResolvedScope` with `--mutate`.
- `crates/sisuc/src/tir.rs`, `mir/lower.rs`, `mir/certify.rs`, and
  `codegen/mod.rs` add pre-`mono` mutation numbering, in-place linear O(N)
  mutant lowering, and unconditional `mir::certify` on `--mutate`.
  Codegen emits `@__sisu_mutant_id` with `Internal` linkage when unsplit, or
  unit-0 `External` and `Hidden` linkage when split.
- `crates/sisuc/src/mir/` adds source `Span` propagation to `mir::Statement`
  across every MIR pass so `--report-*` attributes exact source sites.
- `crates/sisuc/src/args.rs`, `lib.rs`, and `report.rs` assign new flags per
  command.
  `sisu test` gains `--seed`, `--replay`, `--fuzz`, `--fuzz-time`, and
  `--fuzz-runs`.
  `sisu verify` gains `--repeat`, `--seed`, `--fuzz`, `--fuzz-time`,
  `--fuzz-runs`, `--mutate`, `--all-mutations`, `--min-mutation-score`, and
  `--max-mutants`.
  `sisu build` and `sisu check` gain `--report-checks`, `--report-copies`, and
  `--report-allocs`, and `sisu build --emit` adds `Stage::Api` and
  `Stage::MirJson`.
- `sisu check --report-*` depends on the unbuilt `docs/register.md` ruling
  ("`sisu check` builds the mir"); `--report-copies` fulfills that ruling's
  Horizon 3 deliverable.
- `sisu verify`'s `determinism` gate fulfills `docs/register.md`'s 2026-12-27
  ruling once Horizon 2 injectable `time`, `rand`, and ADR 0063 Stage 2's
  seeded scheduler land.
- [ADR 0033](0033-every-language-feature-has-a-generator-rule.md) requires
  generator rules for `@property` and `@fuzz` attributes when built.
- Exact `Gen` method lists, shrink budgets, mutant operators, `mir-json`
  fields, JSON Line schemas, and diagnostic codes wait for the Horizon 3
  implementation specs.

## Reconsider when

- Programs need external fuzzers (`libFuzzer`, AFL++) or `lcov` export beyond
  Sisu's built-in `@__sisu_cov` harness.
- Large mutation suites need equivalent-mutant suppression annotations or
  user-defined mutation filters.
- Users need LLVM-level post-`-O2` bounds-check reports alongside MIR-level
  `--report-checks`.
