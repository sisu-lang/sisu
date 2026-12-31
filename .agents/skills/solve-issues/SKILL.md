---
name: solve-issues
description: Use in the Sisu repo when the user asks to tackle, fix or batch open GitHub issues of sisu-lang/sisu, or to resume such a batch from its ledger in .scratch/.
---

# Solve Sisu issues

You are the controller. You choose the issues, group them, find each root
cause, and write the briefs. Executors write the code. Reviewers read it.
You rule on their findings. Two planned stops wait for the user, and
`review-sisu` adds its own stops.

## Roles

| Role | Who | Does |
| --- | --- | --- |
| Controller | you | picks, groups, finds root causes, writes briefs, rules on findings, keeps the ledger |
| Executor | `sonnet-high` (`Agent` in Claude Code, `invoke_subagent` `self` in `agy`, or `agy -p --model <id>`) | implements one task brief or fix-round brief; never does root-cause work |
| Task review | `opus-medium` on high-risk intermediate tasks or checkpoints (no outside seat unless the user asks) | through `review-sisu`; skip low-risk tasks and the last or sole task |
| Final review | `opus-high`, and the outside seat in the first round | through `review-sisu`, on the whole branch |

These are the reviewers of the full flow. `review-sisu` (step 3) says how
to choose the outside seat. When this table and the table in
`review-sisu` (step 3) differ, `review-sisu` wins. The light flow
(step 2.3) replaces both tables for its group. For launching a non-inherited
`agy` model as executor, see [edge-cases.md](edge-cases.md) (Executor on another agy model).

## Scope

Before Stop 2, design each fix for the root cause, its sibling sites, and a guard against the bug class.
After Stop 2, keep only the approved scope and each regression that the batch's own change adds, in any function.
Drop every other review finding outside that scope.
Keep four exceptions: wrong output, a crash, an accepted invalid program, or a false error on a valid program.
Also keep a finding, even a nit, that names
a surviving mutant changing output, acceptance, or complexity class, with the test
that kills it. Put that test into the next fix round. The test itself needs no
re-check and no new mutation test.
Ask the user at a stop before you file a new issue or pull in an open one.
A final review has one round, and one re-check for each blocking finding; no
third round. A task or checkpoint review runs one round by default. Re-check
it only when round 1 found a soundness, crash, memory-safety, or design-rewrite
defect that later tasks depend on. When a blocking finding is still open after
its re-check, ask the user to defer it or to fix it. These rules replace the
fix-round rules of `review-sisu`.

## The ledger

The batch runs for hours, and the context gets compacted. Keep its state in `.scratch/<batch>/progress.md` ([ledger.md](ledger.md) gives the form). Put the briefs, the logs and the root-cause notes in the same folder. Update the ledger after each event: a stop answered, a dispatch, a report, a ruling, a commit. Add an event or an "After the merge" line with `python3 .agents/skills/solve-issues/scripts/ledger.py <progress.md> event|after-merge "<text>"` (or put the subcommand first). Set a group's State cell with `ledger.py <progress.md> group <group> "<state>"`. When the user asks you to resume, read the ledger first. Go on from its last event.

## Steps

### 1. Pick the issues

1. Run `git fetch origin`, and reserve a new batch folder atomically with `python3 .agents/skills/solve-issues/scripts/ledger.py init .scratch issues-<date>`. It creates a unique folder and prints its `progress.md` path. Fill in the `origin/main` SHA and the build path from step 1.2. Do all root-cause work on `origin/main`.
2. Build `sisu` at `origin/main` once for the batch:
   `git -C <repo> show origin/main:.agents/skills/review-sisu/scripts/build_sisu.sh | bash -s -- <repo> ${TMPDIR:-/tmp}/sisu-issues-<batch> origin/main`.
   Use the `sisu` path that it prints. It exports the commit. Do not use `git worktree add` for this build: it leaves an entry in `.git` that a sandbox cannot prune.
3. List the open issues (`gh api 'repos/sisu-lang/sisu/issues?state=open&per_page=100' --paginate`, sandbox off) and skip each item with `pull_request`. When the user names the issues, run step 1.5 on them and keep the open list to spot shared causes.
4. When the user names no issues, take the open list and filter it with step 1.5.
5. Leave out each issue that a branch or a pull request fixes, and each issue on hold. Look in these places:
   - the branches: `git branch -a`;
   - the open pull requests: `gh api 'repos/sisu-lang/sisu/pulls?state=open'`;
   - the ledgers in `.scratch/`;
   - the comments on the issue, the memory, and what the user said.
6. Run the repro of each bug report on `origin/main`. Close it without a question only in the two cases in [language-decisions.md](language-decisions.md).
7. Each other issue that disagrees with documented behaviour needs a language decision ([language-decisions.md](language-decisions.md)).
8. Locate the pass or helper of each live bug (`codegraph_explore` or `rg`), without neighbour probes yet.

### 2. Group them

1. Put issues in one group when their fixes share a root cause, helper, or invariant, or touch the same functions. One group is one branch and one pull request. List any other open issue that shares that seam as a pull-in candidate for Stop 1.
2. Order the groups. Two groups that change the same code run one after the other. A group that changes code an open branch changes waits for that branch to merge.
3. For each group, propose a review flow, with the reason:
   - **Full:** the roles above, and one pass-1 mutation test on risk-selected files alongside the final review (step 7.5). A fix round re-runs it only when it adds a new algorithm (`review-sisu`, `final-diff.md`).
   - **Light:** `opus-medium` for high-risk intermediate tasks or checkpoints (when any) and for the final review. `make test` and final `make coverage` only; no mutation test.
4. For each language decision, write the options and their costs as [language-decisions.md](language-decisions.md) says.

**Stop 1.** Show these in the reply text, in one message:

- the groups, their order, and the review flow of each group;
- each pull-in candidate from the open list;
- the issues left out, and the issues closed;
- each language decision, with its risk and a short Sisu example.

Then ask with `AskUserQuestion`. One call takes at most four questions. Ask
one question that approves the table or asks for changes. For the full flow, ask
one question that chooses the outside seat and its effort for the final reviews of the batch
(`review-sisu`, step 3). Ask one question
for each language decision. With more than three decisions, use more than
one call. Write the answers in the ledger.

After a language decision at Stop 1, act on the user's choice per [language-decisions.md](language-decisions.md) (After Stop 1).

### 3. Find the root causes

Take the next group in the order. Do one group at a time. Run
`git fetch origin` first. When `origin/main` moved since the build, build it
again (step 1.2) and write the new path in the ledger. For each issue of the
group:

1. Reproduce it with the `origin/main` build.
2. Find the broken invariant in the code: the owner module, the function, the line, and why it fails.
3. Grep every sibling site across the compiler that states or calls the same rule, not only one function. Probe sibling sites for soundness and crashes. Run `sisu run` on valid control snippets during root-cause probing before you put them in a brief. Add a new entry to `crates/sisuc/tests/form_matrix.txt` only for a genuinely new AST or type form, not for diagnostic-only edge shapes (ADR 0054). Keep the probes in the ledger folder.
4. Step back before you choose the fix:
   - Read `docs/register.md`. Never fight an unbuilt ruling or rewrite code owned by a scheduled milestone; ask at Stop 2 instead.
   - Check whether an unowned `Debt` row (`No plan owns it yet`) or another open issue shares this cause. Check each candidate open issue against step 1.5 first.
   - Choose a structural guard that stops the bug class. Good guards are one owner helper, a stricter type, an exhaustive `match`, a `debug_assert!`, or a `form_matrix.txt` form. Performance and feature fixes also use a step counter, a scaling shape, or a generator rule.
5. A bug from probing or the open list with the same cause can join the group at Stop 2. Keep a bug with a different cause out of the group. Ask at Stop 2 whether to file an issue for it (`docs/agents/issue-tracker.md`). Before you exclude a sibling panic, check whether fixing an earlier crash exposes it on the primary repro.
6. Rank designs by ADR 0006: correctness, verifiability, simplicity, performance. Good ambition deletes duplicated rules and gives one invariant one owner. Bad ambition adds uncalled layers, flags, or cleanups in unrelated code: drop it.
7. Keep one pull request reviewable, and within the 300-mutant cap when practical. A structural fix can need an ADR, span passes, or outgrow one pull request. Then give three choices at Stop 2: hold for a spec, split a prep pull request first, or land a sound narrow fix and record the debt. For a subtle one-PR structural fix, run or offer a `review-sisu` spec review on `<group>-rootcause.md` before step 4. Format `<group>-rootcause.md` per `CODING_STANDARDS.md` (Specs and plans; Tests) before a spec review. Include `assert_near_linear_at` or `assert_near_linear_for_at` scaling for a new walk. Include a 64 KiB stack test for recursion and a `tests/run` fixture for exit-0 paths.
8. Check each claim that will go into a brief:
   - **Diagnostic text.** Write the full output for a probe with user names: a type parameter `U`, a class `Node`. The text names only what the user wrote. A diagnostic has a message, a label, secondary labels, a help and fixes. It has no note. For each fix, write its message, its edit, and safe or unsafe. Apply each fix by hand. The result must pass `sisu check`.
   - **Cost.** Each new walk is linear in the program (`CODING_STANDARDS.md`, Performance). State its worst input. Name the step counter that guards it. Check scaling on nesting depth, DAG type sharing, and collection width for both closed and open inputs. Each new `Type` walk uses `ensure_stack`, an exhaustive `TypeKind` match (`CODING_STANDARDS.md`, Code), and DAG memoization or a proof of `O(1)` depth; a type-flag short-circuit is an extra, not a replacement. Write explicit wanted outputs in `Neighbours` for each probe shape. Test multi-root shared-DAG scaling (`n` roots wrapping one shared `n`-node DAG) for valid and failing inputs. Test depth-bounded shared memos at `LIMIT` and `LIMIT + 1` in ascending and descending declaration orders. When a loop over place steps or projections changes `mir/lower.rs`, check `PATH_COPIES` linearity and use `copy_place` instead of `place.clone()`. For such loops in `mir/lower.rs` or `codegen/`, test `sisu verify` or ASan scaling on deep chains (`d = 64..240`).
   - **Names.** Each function, file and line in the brief exists at `origin/main`.
   - **Readers.** When a fix changes what a field or helper stores or returns, grep every reader. Add each reader's probe to the brief's `Neighbours` table with today's output and the wanted output. When a fix lets an open `TypeKind` form survive checking, grep every unifier, lookup pass, and deferred pass. Route them through one owner helper.
   - **Inference.** For `infer` changes, check interleaved local and non-local flushes and existing helpers (`for_each_open_child`) before Stop 2.
   - **Register.** Update `docs/register.md` in the fix commit when the fix pays a debt row or changes a tracked field count (`crates/architecture/tests/architecture.rs`).
9. Prepare both the local fix and the structural fix for Stop 2 when real cost or risk trade-offs exist. State the sibling sites, open issues, and `docs/register.md` rows that the structural fix closes. Also state its size and risk. Recommend the structural fix when it stays simple and reviewable in one pull request. Post `## Options` on GitHub only for an open language or public design choice, never for a broken plaster fix.

**Stop 2.** Write the plain-English comprehension guide (`docs/agents/issue-comprehension-guide.md`) before Stop 2. Show, for each issue or shared cause: the broken invariant, the sibling sites, the guard, and the cost. Also show any pull-in, any `docs/register.md` change, and the options when real trade-offs exist. When Stop 2 widens a `light` group across files, switch it to `full` and choose the outside seat. Ask with `AskUserQuestion`, as at Stop 1.

### 4. Write the briefs

1. Put the issues whose fixes touch the same code into one task.
2. Order the tasks so that each one builds on the last.
3. Write one brief for each task from [brief.md](brief.md). Fill every slot.
4. For a high-risk or multi-issue compiler task that changes behaviour, review its test list before you hand the brief to an executor. Skip this review on low-risk tasks, small single-issue fixes, and fix rounds whose new tests already have verified base and head repro output. Launch one `opus-medium` with the brief and a build of the task's base (`build_sisu.sh`, step 1.2). The base is `origin/main` for the first task, and the head of the task before it for a later task. So review a later task's list after the task before it ends. It exports the base into its own scratch directory with `git archive`, and builds the fix there as the brief states it. A shared export can hold the edits of an earlier reviewer. It runs the existing tests of each module that the fix changes. It reports each existing test that goes red, with its cause. It probes the cases, and reports each neighbouring case that the list misses and each wrong wanted output. For a Sisu compiler task, each recommended missing case gives a runnable snippet with its base output and wanted output. The reviewer runs that snippet on both the base build and the scratch build to verify both outputs. It also checks that table tests use a row-naming helper (such as `diagnostic_row`, `codes_row`, `clean_row`, or `fix_rows` in `check/tests/mod.rs`). It checks that baseline-passing rows stay in a separate single-rule table with `, unchanged` labels (`brief.md`). It checks that scaling tests state sizing margins (`CODING_STANDARDS.md`, Tests). Its final reply is its report, because an `opus-medium` cannot write a file. In Claude Code, save the reply with `python3 .agents/skills/review-sisu/scripts/review_round.py save-report --agent <agent ID> --out <ledger folder>/<group>-task-<N>-tests-review.md`. In `agy`, let the subagent write that path directly (`review-sisu/launchers.md`, Primary seat). Rule on each finding, as `review-sisu` does, and correct the list. When a large fix round needs a test-list review, run the same check with the round's head build. Save its report to `<group>-<round>-tests-review.md`, such as `G10-final-fix1-tests-review.md`.

### 5. Set up the group

Do this once for each group. On resume, use the worktree in the ledger.

1. Run, in the repository root: `git worktree add --no-track -b fix/<batch>-<group> .claude/worktrees/<batch>-<group> origin/main`.
2. Run `codegraph init -y` in the new worktree.
3. Link the LLVM: `ln -s <repo>/.llvm .claude/worktrees/<batch>-<group>/.llvm`.
4. Run `cargo fetch --locked` in the new worktree, with the sandbox off.

### 6. Run each task

1. Run `git fetch origin`. When `git merge-base --is-ancestor origin/main HEAD` fails in the worktree, merge `origin/main` and run `make test`.
2. Set `<BASE>` to the worktree's `HEAD` now. Write it in the brief and in the ledger.
3. Launch the executor with `run_in_background`.
4. Read its report, and act on its status:
   - **DONE:** commit the work (below), then go to step 6.5.
   - **BLOCKED:** the stated cause is wrong. Do step 3 again for that issue, then Stop 2 again.
   - **DONE_WITH_CONCERNS:** check each concern. When the executor stopped on a failing test or probe, diagnose it and resume or dispatch again; otherwise commit the work.

   Before you commit, stop each executor background job and run `ledger.py apply-patches` as the user's git identity; see [edge-cases.md](edge-cases.md) (Committing executor patches; Script tests).
5. Run `review-sisu` on `<BASE>..HEAD` only for high-risk intermediate tasks or 2-to-3-task checkpoints (`review-sisu`, step 3). For a checkpoint, set `<BASE>` to the first task's base in the checkpoint. Skip task review on low-risk tasks and on the last or sole task of a group; the final review checks that diff. Skip `make coverage` on individual tasks; run it at a multi-task checkpoint if wanted, and always before the final review in step 7.4. State the Stop 2 scope ruling, covered sibling sites, and paid or deferred `docs/register.md` rows in `RUN/focus.md`.
6. When a task or checkpoint review accepts findings, write the fix-round brief from [brief.md](brief.md) ("Fix round"). Give it to a `sonnet-high` executor. After committing, run `make test` (and `make form-matrix` after front-end changes). Skip task re-review unless round 1 found a soundness, crash, memory-safety, or design-rewrite defect that later tasks depend on (`Scope`).

### 7. Finish the group

1. Bring the group up to date before its checks, so that the fuzz run, the final review and the mutation test measure what will merge. Run `git fetch origin`. When `git merge-base --is-ancestor origin/main HEAD` fails in the worktree, merge `origin/main` and resolve each conflict against the group's code. Then run `make test`. A fixture from `main` can embed a doc that the group changed: bless it again, and check that only its embedded text changes.
2. Run the `update-docs` skill.
3. Write the pull request body without a title line. Use the Sisu template in [edge-cases.md](edge-cases.md) (Pull request body checks). Add one `Closes #<N>` line for each issue, including any open issue pulled in at Stop 1 or Stop 2. Save it to `<ledger folder>/<group>-pr-body.md`. The squash merge makes the title and body the commit on `main`. Check the body with `python3 scripts/text_limits.py --pr-body <file>`.
4. Run the pre-review checks (`make fuzz`, `make form-matrix`, and `make fuzz-gaps`) per [final-diff.md](../review-sisu/final-diff.md) (Before the launch). After `make fuzz-gaps`, run `(cd <worktree> && nice -n 19 make coverage BASE=origin/main > <ledger folder>/<group>-final-coverage.txt 2>&1)` on the clean `HEAD`. Have the executor test any gap, or justify each `path:line` in `RUN/focus.md`. Delete any redundant check or unreachable branch first (`CODING_STANDARDS.md`, Code). Keep `review-sisu/edge-cases.md` rule 6 for existing or behavior-bearing code. Wait for `make fuzz`, `make form-matrix`, and `make coverage` to end before starting any mutation test.
5. Run `review-sisu` on the whole branch with the final reviewers of the group's flow, setting `--coverage` and `--pr-body`. State the Stop 2 scope ruling, covered sibling sites, and paid or deferred `docs/register.md` rows in `RUN/focus.md`. Put the proposed pull request title in `RUN/focus.md`. Ask the reviewers to check that title and the `--pr-body` file against `CODING_STANDARDS.md` (Writing). On the full flow, launch the pass-1 mutation test in the background alongside the round-1 review seats: `(cd <worktree> && make mutation-test LOG=<ledger folder>/<group>-mutation.log ARGS="--file <a> ...")`. Choose risk-selected files (~100 mutants or fewer) per [edge-cases.md](edge-cases.md) (Mutation triage). Add `--pass2` or a quoted filtered run (`ARGS="--file <a> -- -E 'test(<name>)'"`) only for `mir/` and `codegen/`. Do not block round 1 waiting for it. Wait for the mutation run to exit before the fix round changes the worktree, and before step 7.6. Fold contract-changing survivors into round 1's fix round (`CODING_STANDARDS.md`, Tests), and pass `--mutation-log` to round 2 when there is one. When round 1 accepts no finding, put contract-changing survivors in a fix round of their own. Record a one-line outcome tally in the ledger (`mutants: <gaps> gaps, <redundant> redundant, <equiv> equiv, <bugs> bugs`). An executor never runs a mutation test. Correct the body after each fix round. After each fix round of the final review, run `make coverage BASE=<round base> > <ledger folder>/<group>-final-fix<round>-coverage.txt 2>&1` on the clean `HEAD`. Handle any uncovered lines as in step 7.4, and pass the file with `--coverage`.
6. Run the `kaizen` skill (`.agents/skills/kaizen/SKILL.md`). Create its file with `python3 .agents/skills/kaizen/scripts/kaizen_store.py create <batch>-<group>`, and write the answers in it. Keep the proposals for the user; push the branch next unless a pick targets this branch.
7. Push, open the pull request, and wait. Never merge until the user says so. Then record after-merge items and clean up per [shipping.md](shipping.md).

## Common mistakes

| Mistake | Instead |
| --- | --- |
| The root-cause work runs on an old checkout | `git fetch origin`; build `origin/main` with `build_sisu.sh` |
| A scratch build in a worktree, then `git worktree prune` | Export the commit (`build_sisu.sh`); never prune other worktrees |
| A diagnostic text in a brief names the prelude's `T` | Write the output for a probe with the user's names first |
| A brief adds a walk with no cost bound | State the walk's worst input and its guard before Stop 2 |
| A question to the user between the stops, about a fixed issue | Close a fixed issue with its evidence; ask at the stops and where `review-sisu` says |
| A feature request is closed because the reference documents today's behaviour | Give its options at Stop 1 |
| The executor finds the cause | The brief states the cause; the executor only implements |
| The batch state is only in the conversation | Write it in the ledger after each event |
| A fix patches one call site while sibling sites copy the broken rule | Put the rule in one owner helper and cover all sites, or get Stop 2 approval to defer |
| A fix fights an unbuilt `docs/register.md` ruling or rewrites milestone-owned code | Check `docs/register.md` in step 3; ask at Stop 2 |
| A spec-sized redesign is forced into one issue pull request | Give the three escalation choices at Stop 2: hold for a spec, split a prep PR, or narrow + record debt |
| `RUN/focus.md` omits Stop 2's scope or `docs/register.md` ruling | State approved sibling scope and paid or deferred debt rows in `RUN/focus.md` |
