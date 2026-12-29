# Executor brief

Copy this file to `.scratch/<batch>/<group>-task-<N>-brief.md`. Fill every
`<slot>`. Keep each section, even when it is short. Write
`<ledger folder>` as an absolute path: `<repo>/.scratch/<batch>`.

```markdown
# Group <group>, task <N>: <what the task fixes> (<#issues>)

You are the executor. The controller found the root causes; this brief states them. Implement exactly this, with tests. Do not widen or shrink the approved scope. When the code shows that the brief is wrong, stop and report BLOCKED with the evidence. After 3 consecutive failed attempts on the same test or probe, stop and report DONE_WITH_CONCERNS. Include the exact error and failed attempts.

Worktree: `<absolute worktree path>` (branch `<branch>`). Task base: `<BASE>`. Base sisu: `<path of the task base sisu>`. Never `cd` at the top level. Use absolute paths or `(cd DIR && cmd)`.

Read first: `AGENTS.md` and `CODING_STANDARDS.md` (Writing, Code, Tests, Diagnostics, Performance). Load `rust-best-practices` only when `CODING_STANDARDS.md` (Reviewing) requires it. Write all prose in ASD-STE100 Simplified Technical English. Test names: `<subject>_should_<result>`. Probe candidate Sisu snippets inline with `sisu check -e '<code>'` or `sisu run -e '<code>'` before editing Rust tests. Use `check/infer.rs::nominal` when matching nominal types, and never spend existing `TypeKind` wildcard budget in new type classifiers.

## <#issues>: <shared invariant or issue title>

Repro: <Sisu program, command, actual output for each issue>.

Cause: <broken invariant, owner module, and every sibling function, file and line at the base>.

Fix: <what to change, where the single rule lives, and any `docs/register.md` row to update or remove>.

Guard: <the shared helper, stricter Rust type, exhaustive `match`, `debug_assert!`, `form_matrix.txt` entry, scaling shape, or generator rule>.

Cost: <each walk the fix adds, its worst input, and the step counter that guards it>. The counter ticks in the one accessor that reads the data, so a scan anywhere ticks. Never tick a counter inside a function that the fix rewrites. Without a shared accessor, add one that the old scan and the fix both call, and tick there. The counter test's proof is an un-ticked mutation (`CODING_STANDARDS.md`, Tests): put back the old scan, add no tick, and show that the test fails. A fix that adds or changes a walk names a counter test for each shape of `SHAPES` (`scripts/scaling.py`) that reaches it. Use shapes such as "else-if chain with a result type" or "alias chain". A deferred queue or wakeup worklist states its progress-charging bound against unready rescans and `m` waiters by `n` dependencies fan-out. Follow `CODING_STANDARDS.md` (Performance; Tests) for distinct-key index caps, fast-path accessor reads, and boundary-ratio or `n x n` scaling.

Diagnostic text: <the message, label, secondary labels and help; each fix with its message, edit, and safe or unsafe; as the controller wrote them for a probe with user names>.

Neighbours: <the table of neighbouring cases and sibling sites, with today's output and the wanted output; use descriptive names, not row IDs such as N1 or U1>. For join or `Wrap` changes, probe reversed member orders, non-default numeric literals (`u8`, `f64`), and closed-form sibling conversions. For join or `unit` changes, also probe `loop { break if ... }` (direct, `Member`, and bare-break). For `check/generic.rs` or `check/join.rs` changes, also probe four cases. (a) Probe an open owner or `mut` parameter bound during `join_order`. (b) Probe a rigid caller `Param`/`T.Item`. (c) Probe `one_part` with split and open local (`a = []`). (d) Probe concrete versus open `Assoc` siblings in nested joins. For checker changes that scan or defer join members, probe side-effecting `if` conditions. Also probe join members with an unrelated ambiguous interface in scope. For join or operator changes, probe `i64?`, `string?`, and `i64??` guides on `+`, `-`, unary `-`, `??`, and generic wrappers. When classifying waiting or settling join members, probe 3-branch `if ... else if ... else` ending in the concrete branch. Also probe multi-parameter generics and diverging or compound open-neutral siblings (`panic`, `todo`, `loop {}`, `open_none()`, `[None]`).

<Repeat this section for each distinct root cause of the task.>

## Tests

<The test list. One row for each case of the "Neighbours" tables, in both orders and at each depth, with its wanted output, and the fixture or unit test that holds it. One unit test that pins each cause. The docs to update. A fuzz input that panicked is a row of `front_end_should_pass_on_an_input_it_failed_on`, not a new test (`docs/development.md`, Fuzz the front end). Before you write or change a rule in `docs/reference/` or `docs/diagnostics/`, probe every covered form and member (`CODING_STANDARDS.md`, Reviewing).>

The wanted outputs come from this list. Do not change one to fit the code. Keep failing rows and must-pass rows in separate tables or loops so the red-at-base check stays clear; each must-pass row keeps its `, unchanged` label. Use descriptive names for test rows and fixture functions, never brief table IDs such as N1 or U1. A task that changes only docs or the text of a diagnostic has no test commit: its fixture diff is the test. When a test in a behaviour task wants new diagnostic text, a bless at the base writes the old text, and the fixture is green. So bless, then edit each wanted line of the `.err` and the `.json` by hand, and check that the fixture fails at the base on those lines only. The test commit of a performance fix can add the `cfg(test)` counter and its ticks. Do not add Cartesian `T`/`T?` wrapper copies once peeling covers direct bindings and one wrapper. Grep the target test file before you add an unchanged control row.

Unit tests assert diagnostic codes, spans and fix edits, never wording (`test-wording` hook). Pin exact wording in `.err` and `.json` fixtures. Keep each rule in its own test function or table (`CODING_STANDARDS.md`, Tests). For range or pair formatting fixes (`lo..hi`, `min/max`, `first/last`), test stripping or normalization on both ends.

## Your job

1. Write the tests of the "Tests" list first. Run only these tests at the task base (`cargo nextest run -E 'test(<name>)'`; for a `memory::` test, add `--profile memory`, see `docs/development.md`, Build and test). List each test that is red, and why. Write the tests as their own commit (step 4 says how). Its title starts with "Add failing tests", and its body gives the red list. `make test` fails at this commit. Put unit tests that call a new helper or changed Rust signature into the fix commit instead. That keeps the test commit buildable at the base. For each test placed in the fix commit, revert the guarded branch or call locally, confirm the test fails for the stated cause, restore the code, and record that red proof in your report. A task whose tests are in `scripts/test_*.py` has no separate test commit, because the `python-tests` pre-commit hook rejects a red test. Its tests go into the fix commit, and that message gives the red list. A task with no test commit ("Tests" above) skips this step.
2. Implement the stated fixes and guards at the cause, with no unasked extras. Keep every stated structural guard even when the red tests already pass without it. Update `docs/register.md` when the brief pays a debt row or changes a tracked field count. When the fix does not make a test green, that is a finding: report it. Do not change the test or its wanted output. Check every complexity bound in comments on changed code against each uncounted branch. Run the failing size of every numeric limit or failure mode in those comments. Before you save the patch, check your new tests and helpers. Assert SSA data flow in IR tests, not opcodes alone (`CODING_STANDARDS.md`, Tests). Use bounded inputs and assert inner values in end-to-end fixtures when IR tests guard complexity. Verify new ownership or deferred-argument `tests/run` fixtures with `--emit mir`, `Table::hold`, or Valgrind allocations so the tested path runs. Avoid building unused LLVM types in size-only helpers.
3. Run `(cd <worktree> && nice -n 19 make test)`. It must pass. Clippy and fmt must be clean. After a change to the front end or the form matrix files (`docs/development.md`, Build and test), also run `(cd <worktree> && nice -n 19 make form-matrix)`: `make test` leaves it out.
4. Write the fix as a commit, after the test commit when there is one. Before you save the patch of commit 1, run `(cd <worktree> && make lint)`. Re-read each changed test name, table name, and doc comment against its new assertions. When you replace a boolean flag with an AST classifier, enumerate every `ast::ExprKind` variant. Your sandbox cannot write the git index, so the controller commits. For commit `<n>`, write the message in STE to `<ledger folder>/<group>-task-<N>-commit-<n>.txt`. Add no `Claude-Session` or session-URL line. When the changes of the commit are complete, save the patch since `HEAD`, new files included:

   ```
   python3 .agents/skills/solve-issues/scripts/ledger.py save-patch <worktree> <ledger folder>/<group>-task-<N>-commit-<n>.patch
   ```

   Each patch holds the changes of the earlier commits too, so a test and its fix can be in one file. Leave all the changes in the worktree.
5. Run no `make coverage` and no `make mutation-test`. The controller runs `make coverage` at checkpoints or before the final review.
6. Stop every background job you started. Then report once:
   - the status: DONE, DONE_WITH_CONCERNS or BLOCKED;
   - each commit: its message file and its patch;
   - each test: red at the base, green at the head;
   - the neighbour outputs before and after;
   - anything you could not do.

Do not push, do not open a pull request, do not merge.
```

## Fix round

Start from [the review fix-round template](../review-sisu/fix-brief.md), whose shared rules (`Test first`, `Neighbours`, `Docs text`, `Report, do not add`, `scripts/diag_diff.py`) apply. Add only the batch-specific slots and rules below:

1. The group, the task, its round base, and a pointer to the task brief. Its job rules (steps 1–6, including patch saving and no `make coverage`) apply.
2. Each accepted finding's severity and `Tests` list (cover each changed branch with unit tests so fewer mutants survive).
3. Add a test only when a surviving mutant changes output, acceptance, or complexity class (`CODING_STANDARDS.md`, Tests). Otherwise note it in one line (equivalent, redundant code, or extra linear work).
4. When a fix round weakens fix-table assertions, re-run every non-control row at `<BASE>` and confirm each fails.
