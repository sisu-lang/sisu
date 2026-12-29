# Edge cases and reference

Read the matching section when a step in [SKILL.md](SKILL.md) points here.

## Brief flags and guards

- `<target>` is the path of a spec or a plan, or `<base>..<head>` for a diff. Write a branch as `origin/main..<branch>`. The brief writes a diff's range as full SHAs and copies a spec or a plan to `RUN/target-<round>.md`.
- Repeat `--doc` for each document the reviewer reads with the target; omit it when there is none.
- Pass a pull request body as `--pr-body`, not `--doc`. `prepare` checks each of its lines against the text limits, then gives it to the reviewer as a `--doc`. In a pull request body, cite `origin/main` without a commit SHA, or cite a branch commit, so merges keep it valid.
- `prepare` stops when a diff grows an `"in N [kind] fields"` count in `docs/register.md` and neither Focus nor the body names the row. Name the row and the reason, then run it again.
- Pass `--axis spec` to `prepare` to write a focused `RUN/spec-brief.md` for a second read-only spec-and-ADR seat. It skips building `sisu`.
- The brief lists each build in `RUN/bin`, removed test lines, changed or in-file `shortcut:` comments, added IR wildcard arms, and touched state structs. For dated specs and plans, it also lists ADRs added after that date.
- A compiled `selfhost/lexer.sisu` binary reads from standard input (`< <file>`), never a positional path argument.
- Pass the `LOG=` file of each finished `make mutation-test` run as `--mutation-log` (repeatable). Pass `make coverage BASE=<base> > RUN/coverage.txt` as `--coverage`. Omit each one that has not run yet or is running alongside round 1. `prepare` stops when a log measured uncommitted changes or a commit outside the range, or when coverage measured a commit other than the head. It also stops on unjustified uncovered changed regions or missed changed branches. A branch runs `make coverage` at checkpoints or before the final review. So individual task reviews omit both logs unless coverage ran for a checkpoint. When mutation testing runs alongside final round 1, fold contract-changing survivors into round 1's fix round. Pass `--mutation-log` to round 2 when there is one. A log from an earlier commit of the range is accepted, and the brief lists later commits.
- `MEMORY_PATHS` in `diff_brief.py` lists codegen, MIR, the runtimes, the memory harness, and the programs that the memory tests run. For a diff that changes them, run `make memory-safety > RUN/memory-safety.txt 2>&1` and pass `--memory-safety-log`. CI runs the memory tests only after merge. Without the log, Focus says they did not run. A log of an earlier commit of the range (or the base in a later round) is accepted, and Focus lists later commits. Any other log or uncommitted changes stop `prepare`.
- `prepare` drops a skill line it cannot find; tell the user in the report. In round 1, it keeps `rust-best-practices` only when `CODING_STANDARDS.md` (Reviewing) requires it. From round 2 on, it keeps it only when the fix range touches `unsafe`, `extern "C"`, or `crates/runtime/`.

## Ruling special cases

- **Other nits:** A nit listed under `Other nits:` needs no ruling. When one is blocking, rule on it as your own blocking finding and name it in the report. Give it the next number after the last numbered finding of its report, such as `sol 4`, for its ruling and `retro.md` line. `stats` counts it under severity `none`. A nit that names a contract-changing surviving mutant is never in `Other nits:`.
- **Retro log:** For each blocking finding you accept, add one line to `RUN/retro.md`: `<report> <n>: <class>: <the check that could have caught it before the review>`. `<report>` is the file stem, such as `sol` or `opus-2`. The class is `incomplete fix`, `missed neighbour`, `missing test`, `wrong text`, `regression`, `design`, or a short new class. The check is a hook, a test, a lint, a line of the brief, or `none`.
- **Diagnostic nits:** Reject and drop any diagnostic finding that falls in the drop tier of `CODING_STANDARDS.md` and `docs/adr/0054-diagnostics-focus-on-first-error-repair.md`. Never queue dropped nits for post-merge issues. A non-blocking diagnostic finding becomes a GitHub issue only when it meets the ADR 0054 filing bar and the user approves it.
- **Dead-code deletion (rule 6):** A ruling that deletes code as dead needs more than a surviving mutant, an unchanged probe, or a reviewer's claim. Those show only that no test holds the code. Name the language rule that the code implements. The next fix round adds a test for that rule and deletes the code only if the new test passes without it. Without a named rule, rule `Accept: add a test and keep the code`.

## Re-review exceptions and fix-round limits

Task and checkpoint diffs skip a second review by default after fixing accepted findings (`SKILL.md`, step 5). Re-review a task or checkpoint only when round 1 found a soundness, crash, memory-safety, or design-rewrite defect. Do this when later tasks depend on it. In any diff, a fix range that changes only Markdown files gets no second review. This Markdown exception does not apply to `CODING_STANDARDS.md`, `AGENTS.md`, `docs/register.md`, or a file under `docs/adr/`, `docs/reference/`, `docs/diagnostics/`, or `.agents/skills/`. Read an exempt fix diff yourself and name it in the report. A spec, a plan, or a non-exempt final branch diff always gets its second review after a blocking fix.

The number of fix rounds, and what happens to a blocking finding that stays open after the review of the last one:

| | Diff | Spec or plan |
| --- | --- | --- |
| Fix rounds | One. | At most two. |
| An open blocking finding | File it as a GitHub issue with its repro (`docs/agents/issue-tracker.md`), except a `diagnostic` finding: ask the user before you file one, and drop it if it misses ADR 0054. The exception is a crash, wrong behavior at run time, or an invalid program that `sisu` accepts or a valid one that it rejects: do the redo when it applies, or ask the user. | Ask the user about each one: a third round, or a deferral. Say whether the open findings have one cause in the approach. When they do, name the other approach. |
| An open blocking finding with a small fix: fewer than 10 lines and no change to `sisu` output, such as a pattern in a hook | Make the fix with no question and no reviewer. Read its diff yourself and run its tests. | No such fix. |
| Do the redo when | the fix round adds a finding of the exception class, or fails to fix one. | two fix rounds in a row each add a blocking regression. |
| Nits | Defer them. | Defer them. |

A redo stops the patching. Give it to a fresh `opus-high` executor. It first commits failing tests for each open finding and its neighbours, then fixes the code until they pass. The primary seat reviews the redo as one more round. When that review finds a blocking defect, or the failed rounds already ran on `opus-high`, ask the user.

In a `solve-issues` batch, the rules of `solve-issues` (Scope) replace these fix-round rules.
