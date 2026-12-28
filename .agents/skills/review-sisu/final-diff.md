# The final diff of a branch

Do these steps of `SKILL.md` for the final diff of a branch, and only for it.

## Before the launch

Do these after step 1.4 of `SKILL.md`.

1. For the final diff of a branch, review what will merge. When `git merge-base --is-ancestor origin/main <head>` fails, `main` has moved: bring it in, run `make test` and `make site`, and review the range from `origin/main` to the new head. Rebase onto `origin/main` when the branch's commits replay cleanly. Merge `origin/main` instead when a rebase conflicts in commits that later fix rounds rewrote: run `git rebase --abort` first, then merge, because one merge resolves the conflict against the final code. A new check on `main`, such as a warning, can fail the branch's own tests with no conflict, so `make test` is part of the merge. `review_round.py prepare` stops before it builds when a diff starts on `main` and `origin/main` is not an ancestor of its head. Pass `--old-main` only for the diff of one task.
2. Run the fuzz target when the final diff of a branch changes one of these: `parser.rs`, `lexer/`, `check/`, `diagnostic/` or `front_end.rs` in `crates/sisuc/src/`. A checker fix can change a diagnostic at a caller that no test writes. Run `make fuzz SECS=900` (the `front_end` target) on the head, in the branch's worktree, with Bash `run_in_background`. Read its exit status and `fuzz/artifacts/summary.md`. When `make fuzz` succeeds but the summary warns of few new inputs or says that no job finished, run it again with twice the seconds. Each run writes the summary anew. Do not list `fuzz/artifacts/front_end/`: it keeps the inputs of earlier runs. When the summary lists a crash, a timeout or an out-of-memory input, put it in the first round. Give its input path and, for a crash, its replay at the end of `fuzz/artifacts/fuzz.log`. The script replays only the first three crashes: replay each other crash with `scripts/fuzz.sh --replay <path>` and give its output. The target needs cargo-fuzz (`make setup`). `docs/development.md` (Fuzz the front end) says how to replay an input. When the diff changes one of these files or the form matrix files, also run `make form-matrix` on the head. Run it with Bash `run_in_background`, and put each failure in the first round.
3. Run the generator gap check when the final diff of a branch changes `crates/sisuc/src`, `crates/sisuc/tests/run` or `crates/sisuc/tests/run-fail`. Run `make fuzz-gaps > RUN/fuzz-gaps.txt 2>&1` on the head, in the branch's worktree, with Bash `run_in_background`, after step 2. Run `make fuzz` and `make fuzz-gaps` independently, never joined with `&&`, so a known fuzz OOM does not skip `make fuzz-gaps`. Do not run `make mutation-test` concurrently with `make fuzz` or `make form-matrix`: CPU contention slows both runs and both share `sisu-mutants.lock`. You may launch `make mutation-test` alongside the round-1 LLM review seats after `make fuzz` and `make form-matrix` finish. `scripts/mutants.sh` selects `[profile.mutants]` in `.config/nextest.toml`, so review load does not trip the 1-2 s per-test timing guards. Name `RUN/fuzz-gaps.txt` in `RUN/focus.md`, so reviewers read that log instead of running `make fuzz-gaps` again. Read the section `## Generator gaps` in `RUN/fuzz-gaps.txt`. Its exit status tells only pass from fail, because `make` returns 2 for each failure. A section that says valid programs reach functions that no seed reaches names a new gap. Add its generator rule or its known key before you launch the reviewers (`docs/development.md`, Add a fixed form for a generator gap). A section that says the check did not finish, or no section, means that the measurement failed, so fix that first. A warning names a stale key, so remove the key from `fuzz/known_gaps.txt`. Run `make fuzz-gaps` before the final `make coverage`, so any `fuzz/known_gaps.txt` commit lands before coverage measures `HEAD`.
4. When the branch has a pull request body, pass its file as `--pr-body` in step 2 of `SKILL.md`. Write in the Focus that the reviewers check the title and the body against `CODING_STANDARDS.md` (Writing). Before `prepare` and after each fix wave, grep `--pr-body` for any symbol whose runtime claim changed in `docs/architecture.md`. Verify each `scripts/rc-calls.sh` claim directly on final `HEAD`.
5. When the branch implements a spec, a plan, or an ADR change, you may run a fresh `--axis spec` seat in round 1 (`edge-cases.md`). Keep its report separate from the soundness seats.

## A new algorithm in a fix round

Some flows run mutation tests. In the final review of such a flow, re-run mutation testing after a fix round only when the round adds a new algorithm. Do not re-run it merely because the round changed many lines. Run pass 1 on the algorithm's files with Bash `run_in_background`:

```
(cd <worktree> && make mutation-test BASE=<round base> LOG=RUN/mutation-<round>.log ARGS="--file <path>")
```

Add `--pass2` only for `mir/` and `codegen/`. Add a test only when a survivor changes output, acceptance, or complexity class (`CODING_STANDARDS.md`, Tests). Otherwise record a one-line note (equivalent, redundant code, or extra linear work) and move on. Pass the log as another `--mutation-log`.

## Milestone close

Diff reviews block regressions, not slow cross-PR creep. At the close of a milestone, run `audit-sisu` (`structure` and `compile-time`) to prune accumulated debt.
