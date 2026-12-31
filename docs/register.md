# Architecture register

This file holds two kinds of facts that the docs do not show, or show only in
part:

- **Rulings not built yet.** A design decision that is made, but that the code
  and the docs do not show. Where a committed doc says the opposite, the
  ruling wins.
- **Debt.** A known structural problem, and the milestone that must fix it.

Rules do not go here. A rule lives in an ADR (`docs/adr/`), in
`CODING_STANDARDS.md` or in `docs/architecture.md`. Bugs do not go here: they
are GitHub issues.

## How to use it

- **Reviewers** read both tables. A diff that goes against a ruling, or that
  makes a debt row larger, is a finding. A diff that grows a debt row names
  the row.
- **A ruling** goes into this file in the next pull request after the
  decision, whatever that pull request changes. Its row goes away when the
  work that builds it merges, and the text moves into an ADR, the reference or
  the glossary.
- **A debt row** goes away when the milestone that pays it fixes it. A new row
  needs measured evidence: the Rust item or file, and a count where there is
  one.
- **The `structure` area of `audit-sisu`** counts each debt row again, and
  finds a row whose count grew.
- **A field count** in a row ("in N fields", with the struct path as the Where
  cell) is a test:
  `register_field_counts_should_match_their_structs` in
  `crates/architecture/tests/architecture.rs` fails when the struct has another
  number of fields.

## Rulings not built yet

| Ruling | Decided | Committed text that says otherwise | Built by |
| --- | --- | --- | --- |
| A leading-dot variant `.V` means `E.V` when the expected type is the enum `E`. It never collides with a local name. A line cannot start with `.V` after a statement, because ADR 0001 joins it to that statement; write `E.V` there. | 2026-12-31 (replaces 2026-10-31 bare `V`) | ADR 0019 (reserved `.Variant` form); `docs/roadmap.md` ("Names and namespaces") | Horizon 1 (after Milestone 9) |
| `sisu check` builds the mir. Copies show as the loop-copy warning by default. `--report-copies` lists them on request (Horizon 3). There is no run-time copy report. | 2026-10-26 | `docs/architecture.md` (check stops after the checker; the mir is built on the build path only); `GLOSSARY.md` (Front end); ADR 0023 and E0030 (a chain that mono stops passes `sisu check`) | The loop-copy warning; Horizon 3 (`--report-copies`) |
| When projects arrive, `sisu.toml` gets a setting for the codegen unit count, and a setting for LTO once LTO exists. No environment variable sets the count. | 2026-11-02 | none | The `sisu.toml` work |
| `--sanitize address` works on macOS through compiler-rt: `sisu` runs the pass and links `libclang_rt.asan` itself, and does not leave the link to `cc`. Today the flag is a usage error on macOS, because the link of Apple's `cc` stops at `Undefined symbols: ___asan_version_mismatch_check_v8`. | 2026-11-09 | none; `docs/development.md` says the flag works only on Linux, which stays true until this is built | A follow-up to `--sanitize address` |
| `T \| E` is `Result<T, E: Error>`; the parser keeps the chain, the checker rejects a second error type (ADR 0051). | 2026-11-14 | none | Milestone 12 stage 2 |
| `read_file` and `write_file` return results, while the standard streams still panic (ADR 0051, and the note in ADR 0009). | 2026-11-14 | none | Milestone 12 stage 4 |
| `sisu verify` adds a `determinism` gate (`--repeat`, `--seed`) once Horizon 2 adds injectable `time` and `rand` (ADR 0058). | 2026-12-27 | none | Horizon 3 (after injectable `time` and `rand`) |
| `Result.context` keeps one form taking `string` permanently, with no closure switch after Milestone 9 (ADR 0051). | 2026-12-31 (amends 2026-12-28) | none | Milestone 12 stage 5 |
| An in-place mutation loop is written `for a in mut accounts`. The loop locks `accounts` inside its body, and `for mut a in accounts` reports an error with a safe fix. | 2026-12-31 | ADR 0043 (`for mut row in grid` sketch) | Horizon 1 (after Milestone 9) |
| Label shorthand (`Token(kind:, line:)`) works in calls, constructors, and named variant patterns (`Rect(h:, w:)`). | 2026-12-31 | Milestone 10 spec non-goal | Milestone 10 |
| A newtype is a single-field struct, such as `struct UserId(i64)`. It supports opt-in forwarding for `Ord`, `Hash`, and fixed arithmetic operators. | 2026-12-28 | none | Milestone 10 |
| A struct can declare a `where` invariant. Its plain constructor checks constant arguments at compile time and returns `T`. A dynamic argument to `T(...)`, including a `const fn` parameter, is a compile error whose help names `T.checked(...)`. `T.checked(...)` checks dynamic inputs and returns `T?` or `T \| E`. No code gets unchecked write access to a field or part of one. Field assignment, `mut` arguments, `exchange`, mutating field methods, element writes, and `mut self` field writes are rejected. An `extern struct` cannot declare `where`, update syntax checks the invariant, and whole-value replacement stays legal. There is no SMT solver and no implicit subtyping. | 2026-12-28 (amended 2026-12-31) | none | Horizon 3 (after Milestone 12 and `const fn`) |
| Functions can declare pure, side-effect-free `input {}` preconditions and `output {}` postconditions (matching `const fn` purity). `input {}` rejects constant violations at compile time and always panics on dynamic programmer bugs (no build-mode toggle). `sisu test` and `sisu verify` run `output {}`, and the offline Z3 verifier checks both over `--emit mir-json`. Executables from `sisu build` omit `output {}`; because the condition has no side effects, omitting it removes only the check. | 2026-12-31 | ADR 0040 (needs an entry in "Where a panic stays" for explicit `input {}` programmer-bug panics; recoverable outside-data failures stay `T?` or `T \| E`) | Horizon 3 |
| `MustConsume` is a second built-in marker interface in `lang.sisu` for `drop` structs. It implies `NoCopy` on the struct declaration without inheriting from `NoCopy`. Like `NoCopy`, it is valid only on struct declarations and generic bounds. `<T: NoCopy>` rejects `MustConsume` types, while `<T: MustConsume>` accepts every type and requires consuming `T`. A struct or enum that holds a `MustConsume` value becomes `MustConsume` too. `Option`, `Result`, and `exchange` opt in, while arrays and channels reject it at first. Every implicit `drop` of a `MustConsume` value on a normal path is a compile error. This covers scope exit, `return`, `break`, `continue`, overwrite, `let _ =`, and unused temporaries. `?`, `fail`, and panic or cancellation unwinding still run `drop`. Inside a `move self` method, `discard self` ends `self` at that statement on every later path. It suppresses `Self`'s `drop` block and drops remaining fields; any `MustConsume` field must be consumed first. Standard library file and database APIs default to scoped closure helpers (`with_writer`, `transaction`) alongside raw `MustConsume` handles. | 2026-12-31 | ADR 0057 (decisions 1–2: "Every type meets `NoCopy`" and valid marker positions) and E0190; ADR 0062 (decisions 5–6 and deferred `discard self`; noted there) | After `drop` blocks and ADR 0063 Stage 1 unwinding (Horizon 2) |

## Debt

| Problem | Where | Pay before |
| --- | --- | --- |
| Codegen helpers apply the ADR 0029 calling convention a second time after the mir. `abi::{param_types, out_param_types, function_type, split, join, CallSig}` own how a value crosses a call. `entry_glue` still adapts ownership for `any` table entries. | `codegen::any::entry_glue` | Milestone 9 thunks |
| The walk over the parts that a helper visits is written twice. Mono checks the conformances that apply; `calls_written` takes a wider set on purpose. | `Mono::walk`; `conformance::calls_written` | After Milestone 9 |
| The lexer's layout tracker restates parser positions, and `selfhost/lexer.sisu` copies it. This includes the attribute `;` rules and statement-reset rule (ADR 0055). | `lexer` (`Statements`, `continues_params`, `check_line_start`); `selfhost/lexer.sisu` | After Milestone 9 |
| The checker ranks the arguments of a generic call from their syntax, a second copy of the type rules that the join holds. `Rank` and `Ranked` give each argument `Concrete`, `Literal` or `Waits`, and `rank_value` walks the argument to find it. Task A1 of body inference stage 2 found no fact that replaces the rank for the four readers, so each one stays. Three readers run before the check of the argument that they rank. Then the table holds no type of that argument. The first reader gives the order of the late arguments and the E0050 of a late method call at a bare parameter (`infer_call`, by `sibling_waits`). The second gives the expectation of a member (`takes_member`). The third gives the guide of a late call (`late_optional`). The fourth reader decides the E0050 of a failed call (`infer_call`, by `sibling_waits`). It runs after the checker checks the failed arguments, but their types do not replace the rank. A failed argument can have no type. An open inference variable in the type can come from a part that waits. With that type in place of the rank, `gq(mk(), pyb(true, nothing()))` gets an E0050 that the checker does not report today. A second check of an argument is not a fact. The kept work of the walk is in `SpanMemos.ranked`, `SpanMemos.ahead` and `SpanMemos.ahead_at`. `SpanMemos.int_literals` stays, as the walk and the operators read it. | `check::generic` (`Rank`, `Ranked`, `rank_value`, `sibling_waits`, `takes_member`, `late_optional`); `check::SpanMemos` (`ranked`, `ahead`, `ahead_at`, `int_literals`) | No plan owns it yet: Task A1 of body inference stage 2 found no fact, read before the check, that replaces a reader (user ruling 2026-11-22) |
| A value that a required type does not take through `conversion` is still converted or reported at sites that the join does not reach. `close` meets a value to its required type: through `conversion`, else by `any_conversion` or a report. `kind_rules` converts nothing: the `+=` rule and the optional-operand rule report the operand with its own type, so that the open variables of a join stay open (a `close` there binds them before the report, and a debug build stops with a promise of an error that no error keeps). `lift` has three sites outside `apply`: `compared` across both sides of concrete and open `==`, `infer_call`, and `late_argument`. `lift_block` and `any_block` convert the tail of a function body. `converts_to_any` has four readers: `compared` twice, `mut_args` and `generic` (the part of an argument). None of these sites has a join that settles its value. | `check::expr` (`close`, `lift`, `lift_block`); `check::operator` (`kind_rules`, `compared`); `check::any` (`any_block`, `converts_to_any`); `check::mut_args`; `check::generic` (`infer_call`, `late_argument`) | No plan owns it yet: B2 keeps a local open at these sites, but none of them is a join member |
| A function's identity is its display name (`"main"`). | `mir::params`, `mir` (`f.name == "main"`) | Milestone 11 or the C FFI |
| The checker's type walks, except `holds`, keep their seen sets for one field, scan or declaration only. `holds` keeps its cache for the whole check. For the other walks, `m` fields that each name one alias of `k` distinct types cost `m * k` steps. Take `k` aliases in a binary tree and `k` enums that each hold its root. They take 0.06 s at `k` = 1,000 and 1.0 s at `k` = 4,000 (`sisu check`, release build). One enum takes 6 ms at `k` = 4,000. Also, `Buildable` scans a nested field again for each level, so one field `And<E0, And<E1, .. End>>` of depth `n` costs `n * n` steps. The parser stops `n` at 256 (E0071), where one such field takes under 0.02 s. A field that cannot be built is scanned again for each key under it that is built later. Each scan reads the whole field, so one field with `t` distinct types costs `t * t` steps. The growth is the same on `main`, but here each scan also fills two hash tables, so a scan costs about twice as much. In a release build, `sisu check` takes 58 ms on `main` and 103 ms here for a balanced field with 1,024 leaves. For one field of 2,000 types, it takes 134 ms on `main` and 208 ms here (best of 3). | `check::Checker::holds_table`; `check::enums::Buildable` (`Walk`); `check::cycle::named`; `check::enums::TYPE_WALK_STEPS` | Milestone 11 |
| When the unused-result error lands, a statement of a type parameter that an instance fills with a result will get W0004, a warning, not that error. An example is `t.make()` of type `R`, with `R = i64 \| string`. The check runs at the definition (ADR 0023), where `R` is not a result. | `check::stmt` (the unused-result check) | Milestone 11 (`@must_use`), or a later spec that checks unused values per instance |
| The per-local liveness walk visits each block where a local is live. When `k` locals stay live across `k` panics or exhaustive matches, the sum of live blocks is `k * k`. At size 200, `mir::drops::place` runs 11.7M instructions on `live locals panics` (10.9M in `liveness::walk`). On `live locals matches`, it runs 38.0M (36.7M in `liveness::walk`). `BorrowWalk::compute` also runs one walk per child, so `k` open bindings across `k` guard branches cost `k * k` over open-borrow blocks. Skipping scope-dominated always-aborting subgraphs keeps `codegen`, `optimize`, and `object` linear (r3 at most 2.04). | `mir::liveness::walk`; `mir::drops::place`; `mir::drops::BorrowWalk::compute`; `mir::ownership::place` | Kept by user ruling (2026-12-28, Proposal A). Switch to bitset or sparse multi-local liveness when a real program hits this. |

Paths name Rust items in `crates/sisuc/src/`, not lines, so that a row stays
true when the file changes.
