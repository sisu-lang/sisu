# Edge cases and reference

Read the matching section when a step in [SKILL.md](SKILL.md) points here.

## Executor on another agy model

In `agy`, `invoke_subagent` `self` inherits the controller's model. When the user names another `agy` model as executor (such as `gemini-4-hydrogen-high`), run it from the worktree. Keep the sandbox off and use `run_in_background`:

```
cd <worktree> && agy -p "<prompt>" --model <model> --dangerously-skip-permissions --log-file <ledger folder>/<group>-task-<N>-agy.log < /dev/null
```

Tell the executor to leave commits to the controller and write each commit message and patch as in [brief.md](brief.md).

## Committing executor patches

Before you commit, stop each background job of the executor. The task notification can say that it still has background work. Stop that work with `TaskStop` (or `manage_task` in `agy`, see `review-sisu/launchers.md`). Then check that no `cargo` process runs in the worktree. Run `for p in $(pgrep -x cargo); do readlink /proc/$p/cwd; done` with the sandbox off and confirm no path lies in it.

The executor's sandbox cannot write the git index, so the executor writes each commit as a message file and a patch (`brief.md`, step 4). Each patch holds all changes since the starting `HEAD`: `<BASE>`, or the round base in a fix round.

Run `ledger.py apply-patches` as the user's git identity with the sandbox off:

```
python3 .agents/skills/solve-issues/scripts/ledger.py apply-patches <worktree> <patch1> <message1> [<patch2> <message2> ...]
```

It checks that the last patch matches the worktree and resets to the starting `HEAD` before each patch. It then commits each pair in order, verifies a clean `git status`, and prints the new commits.

## Script tests (`scripts/test_*.py`)

A task whose tests are in `scripts/test_*.py` puts its tests in its fix commit (`brief.md`, step 1). Before the first commit, verify that each new test fails at that `HEAD` for the stated cause:

1. Extract the whole tree, because many script tests read files outside `scripts/`: `mkdir <dir> && git -C <worktree> archive <that HEAD> | tar -x -C <dir>`.
2. Copy each new or changed `scripts/test_*.py` from the worktree into `<dir>/scripts/`.
3. Run `(cd <dir>/scripts && python3 -m unittest <test module>)`.

A failure for a missing file or a missing git repository does not count.

## Mutation triage

When `make mutation-test` stops at once with more than 300 mutants:

- Choose the files that earn a run (`docs/development.md`, Build and test).
- Test them in one run, with one `--file` for each and the same `LOG=`. The log then holds the summary that step 7.5 passes to `review-sisu`.
- A diff that only moves code can have no file that earns a run. Record that in the ledger and omit `--mutation-log` in step 7.5.
- Use `MUTANTS_MAX=<n>` only when the user asks for all of them.

Start with `ARGS=--pass1-only` for a diff over about 100 mutants or many expected unit-test misses. Use `make mutation-test LOG=<log> ARGS=--pass1-only` or `--pass1-only` on `scripts/mutants.sh` to skip pass 2. When pass 1 misses 1 to 25 or times out, run `make mutation-test` without `--pass1-only`. When the log prints `mutation-test: pass 1 (unit tests) missed N` with `N > 25`:

1. Stop the run.
2. Read pass 1's misses from the `MISSED` lines above that line (`grep -a '^MISSED' <log>`).
3. Add unit tests for the real misses, commit them, and run `make mutation-test` without `--pass1-only`. That runs pass 2 before step 7.5. Or run `scripts/mutants.sh --log <same log> <base> --file <a> ... -- -E <filter>` once. The last line of the new run is the summary for step 7.5.

Before you commit a mutant-killing test, verify that it fails against its target mutant. Apply the mutant edit locally, run the targeted `cargo nextest` test, and restore the source byte for byte. `scripts/mutants.sh` refuses uncommitted `.rs` changes.

## Pull request body checks

`CODING_STANDARDS.md` (Writing) overrides the `pr` skill template:

- Write `Summary` in the present tense, put pre-fix symptoms in `Evidence`, and use plain headings such as `Impact`.
- Check each `Impact` claim of unchanged behavior against every changed pass.
- Check each commit hash and file count against `git log --stat origin/main..HEAD`. Keep per-commit counts separate from the branch total. Follow the `origin/main` citation rule in [edge-cases.md](../review-sisu/edge-cases.md) (Brief flags and guards).
- Use `GLOSSARY.md` spelling such as lower-case `tir` and `mir`.
- Check `--emit tir` diffs on existing fixtures when a pass unwraps a spill.
- Take each number in `Evidence` from a run on the final head, or name the commit of the run.
- Read the test count from `make test-health` or nextest's summary, not the JUnit root attribute (which counts setup scripts).
- Correct the body with the fuzz numbers after the fuzz run of `final-diff.md` (`review-sisu`, step 2).
- Probe every Sisu snippet in `Before`, `After`, and `Impact` against `origin/main` and `HEAD` before `review_round.py prepare`.
