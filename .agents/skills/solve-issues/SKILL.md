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
| Task review | `opus-medium` in every round, and the outside seat in the first round | through `review-sisu` |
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
a surviving mutant in the batch's changed code and gives the test that kills
it. Put that test into the next fix round, before the mutation test (step
7.2) when it has not run yet. The test itself needs no re-check and no new
mutation test.
Ask the user at a stop before you file a new issue or pull in an open one.
Each review has one round, and one re-check for each blocking finding; no
third round. When a blocking finding is still open after its re-check, ask
the user to defer it or to fix it. These rules replace the fix-round rules of `review-sisu`.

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
6. Run the repro of each bug report on `origin/main`. Close it without a question in two cases only:
   - It is fixed on `origin/main`. Close it with `state_reason` `completed`.
   - The committed reference (`docs/reference/`) or an ADR states this exact behaviour. The issue does not argue that the rule is wrong. Close it as intended (below).

   Before you close, comment with the command and its output (`docs/agents/issue-tracker.md`). Write the command as `sisu run <file>.sisu`, and give the program text in the comment: issue text has no `/tmp` or `.scratch` paths. Write the close in the ledger.

   To close an issue as intended, replace its triage label with `wontfix`. Keep its other labels: `PUT` replaces the whole list. Then close it with `not_planned`.
7. Each other issue that disagrees with documented behaviour needs a language decision (step 2.4).
8. Locate the pass or helper of each live bug (`codegraph_explore` or `rg`), without neighbour probes yet.

### 2. Group them

1. Put issues in one group when their fixes share a root cause, helper, or invariant, or touch the same functions. One group is one branch and one pull request. List any other open issue that shares that seam as a pull-in candidate for Stop 1.
2. Order the groups. Two groups that change the same code run one after the other. A group that changes code an open branch changes waits for that branch to merge.
3. For each group, propose a review flow, with the reason:
   - **Full:** the roles above, and one mutation test for the group, which you run after the last task review (step 7.2). Each large fix round of the final review runs one more (`review-sisu`, `final-diff.md`).
   - **Light:** `opus-medium` for each task and for the final review. `make test` and `make coverage` only; no mutation test.
4. For each language decision, write the options and their costs. Post them on the issue, as in step 3.9.

**Stop 1.** Show these in the reply text, in one message:

- the groups, their order, and the review flow of each group;
- each pull-in candidate from the open list;
- the issues left out, and the issues closed;
- each language decision, with its risk and a short Sisu example.

Then ask with `AskUserQuestion`. One call takes at most four questions. Ask
one question that approves the table or asks for changes. For the full flow, ask
one question that chooses the outside seat and its effort for all the reviews of the batch
(`review-sisu`, step 3). Ask one question
for each language decision. With more than three decisions, use more than
one call. Write the answers in the ledger.

After a language decision at Stop 1:

- The user keeps today's rule: close the issue as intended now (step 1.6). When the reference does not state the rule yet, add the rule to the first task of the first group. Name the issue in that pull request body without `Closes`.
- The user changes the rule: the issue joins a group. The first task of that group records the decision in `docs/reference/` or in an ADR.

### 3. Find the root causes

Take the next group in the order. Do one group at a time. Run
`git fetch origin` first. When `origin/main` moved since the build, build it
again (step 1.2) and write the new path in the ledger. For each issue of the
group:

1. Reproduce it with the `origin/main` build.
2. Find the broken invariant in the code: the owner module, the function, the line, and why it fails.
3. Grep every sibling site across the compiler that states or calls the same rule, not only one function. Probe each sibling site and each position in `crates/sisuc/tests/form_matrix.txt`. Add each new form or position to `form_matrix.txt`, and keep the probes in the ledger folder.
4. Step back before you choose the fix:
   - Read `docs/register.md`. Never fight an unbuilt ruling or rewrite code owned by a scheduled milestone; ask at Stop 2 instead.
   - Check whether an unowned `Debt` row (`No plan owns it yet`) or another open issue shares this cause. Check each candidate open issue against step 1.5 first.
   - Choose a structural guard that stops the bug class. Good guards are one owner helper, a stricter type, an exhaustive `match`, a `debug_assert!`, or a `form_matrix.txt` form. Performance and feature fixes also use a step counter, a scaling shape, or a generator rule.
5. A bug from probing or the open list with the same cause can join the group at Stop 2. Keep a bug with a different cause out of the group. Ask at Stop 2 whether to file an issue for it (`docs/agents/issue-tracker.md`).
6. Rank designs by ADR 0006: correctness, simplicity, readability, performance. Good ambition deletes duplicated rules and gives one invariant one owner. Bad ambition adds uncalled layers, flags, or cleanups in unrelated code: drop it.
7. Keep one pull request reviewable, and within the 300-mutant cap when practical. A structural fix can need an ADR, span passes, or outgrow one pull request. Then give three choices at Stop 2: hold for a spec, split a prep pull request first, or land a sound narrow fix and record the debt. For a subtle one-PR structural fix, run or offer a `review-sisu` spec review on `<group>-rootcause.md` before step 4.
8. Check each claim that will go into a brief:
   - **Diagnostic text.** Write the full output for a probe with user names: a type parameter `U`, a class `Node`. The text names only what the user wrote. A diagnostic has a message, a label, secondary labels, a help and fixes. It has no note. For each fix, write its message, its edit, and safe or unsafe. Apply each fix by hand. The result must pass `sisu check`.
   - **Cost.** Each new walk is linear in the program (`CODING_STANDARDS.md`, Performance). State its worst input. Name the step counter that guards it. Check scaling on nesting depth, DAG type sharing, and collection width for both closed and open inputs.
   - **Names.** Each function, file and line in the brief exists at `origin/main`.
   - **Readers.** When a fix changes what a field or helper stores or returns, grep every reader. Add each reader's probe to the brief's `Neighbours` table with today's output and the wanted output. When a fix lets an open `TypeKind` form survive checking, grep every unifier, lookup pass, and deferred pass. Route them through one owner helper.
   - **Register.** Update `docs/register.md` in the fix commit when the fix pays a debt row or changes a tracked field count (`crates/sisuc/tests/architecture.rs`).
9. Prepare both the local fix and the structural fix for Stop 2 when real cost or risk trade-offs exist. State the sibling sites, open issues, and `docs/register.md` rows that the structural fix closes. Also state its size and risk. Recommend the structural fix when it stays simple and reviewable in one pull request. Post `## Options` on GitHub only for an open language or public design choice, never for a broken plaster fix.

**Stop 2.** Write the plain-English comprehension guide (`docs/agents/issue-comprehension-guide.md`) before Stop 2. Show, for each issue or shared cause: the broken invariant, the sibling sites, the guard, and the cost. Also show any pull-in, any `docs/register.md` change, and the options when real trade-offs exist. When Stop 2 widens a `light` group across files, switch it to `full` and choose the outside seat. Ask with `AskUserQuestion`, as at Stop 1.

### 4. Write the briefs

1. Put the issues whose fixes touch the same code into one task.
2. Order the tasks so that each one builds on the last.
3. Write one brief for each task from [brief.md](brief.md). Fill every slot.
4. Before you give a brief that changes behaviour to an executor, have its test list reviewed. Launch one `opus-medium` with the brief and a build of the task's base (`build_sisu.sh`, step 1.2). The base is `origin/main` for the first task, and the head of the task before it for a later task. So review a later task's list after the task before it ends. It exports the base into its own scratch directory with `git archive`, and builds the fix there as the brief states it. A shared export can hold the edits of an earlier reviewer. It runs the existing tests of each module that the fix changes. It reports each existing test that goes red, with its cause. It probes the cases, and reports each neighbouring case that the list does not hold and each wanted output that is wrong. Its final reply is its report, because an `opus-medium` cannot write a file. In Claude Code, save the reply with `python3 .agents/skills/review-sisu/scripts/review_round.py save-report --agent <agent ID> --out <ledger folder>/<group>-task-<N>-tests-review.md`. In `agy`, let the subagent write that path directly (`review-sisu/launchers.md`, Primary seat). Rule on each finding, as `review-sisu` does, and correct the list. Do the same for each fix-round brief, with the round's head build. Save its report to `<group>-<round>-tests-review.md`, such as `G10-final-fix1-tests-review.md`, so that it keeps the report of each earlier round.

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
   - **DONE_WITH_CONCERNS:** check each concern, then commit the work.

   Before you commit, stop each executor background job, apply each saved patch in order as the user's git identity, and verify a clean `git status`. For patch-apply commands and `scripts/test_*.py` red-at-base checks, see [edge-cases.md](edge-cases.md) (Committing executor patches; Script tests).
5. Run `(cd <worktree> && nice -n 19 make coverage BASE=<BASE> > <ledger folder>/<group>-task-<N>-coverage.txt 2>&1)` on the clean `HEAD`. Read `Uncovered regions touching changed code` and `Missed branches on changed lines` (`CODING_STANDARDS.md`, Tests). Have the executor test each line (then commit and re-run coverage), or note why in `RUN/focus.md`. State the Stop 2 scope ruling, covered sibling sites, and paid or deferred `docs/register.md` rows in `RUN/focus.md`. Then run `review-sisu` on `<BASE>..HEAD` with `--coverage`. It writes the review brief, launches the reviewers, and says how to rule and when to ask the user.
6. Write each fix-round brief from the "Fix round" part of [brief.md](brief.md). Have its test list reviewed (step 4.4). Then give it to a `sonnet-high` executor. After committing, run `make coverage BASE=<round base> > <ledger folder>/<group>-task-<N>-fix<round>-coverage.txt 2>&1` on the clean `HEAD`. Handle any uncovered lines as in step 6.5, and pass the file to `review-sisu` with `--coverage`.

### 7. Finish the group

1. Bring the group up to date before its checks, so that the mutation test, the fuzz run and the final review measure what will merge. Run `git fetch origin`. When `git merge-base --is-ancestor origin/main HEAD` fails in the worktree, merge `origin/main` and resolve each conflict against the group's code. Then run `make test`. A fixture from `main` can embed a doc that the group changed: bless it again, and check that only its embedded text changes.
2. On the full flow, run one mutation test on the group's head with Bash `run_in_background: true`: `(cd <worktree> && make test && env CARGO_MUTANTS_JOBS=2 nice -n 19 make mutation-test LOG=<ledger folder>/<group>-mutation.log)`. Leave out `BASE` so it defaults to the merge-base with `origin/main`. Check that its last line names the head. When it stops with over 300 mutants or when pass 1 misses over 25, follow [edge-cases.md](edge-cases.md) (Mutation triage). Put each surviving mutant into one fix round, with a test that kills it or an equivalence proof. An executor never runs a mutation test.
3. Run the `update-docs` skill.
4. Write the pull request title and body with `mattpocock-skills:pr`. Add one `Closes #<N>` line for each issue, including any open issue pulled in at Stop 1 or Stop 2. Save them to `<ledger folder>/<group>-pr-body.md`. The squash merge makes them the commit on `main`. Check the body against [edge-cases.md](edge-cases.md) (Pull request body checks).
5. Run `review-sisu` on the whole branch with the final reviewers of the group's flow. Set `--mutation-log` to that log and `--pr-body` to the body file. State the Stop 2 scope ruling, covered sibling sites, and paid or deferred `docs/register.md` rows in `RUN/focus.md`. The Focus asks the reviewers to check the title and body against `CODING_STANDARDS.md` (Writing). Correct the body after each fix round. After each fix round of the final review, run `make coverage BASE=<round base> > <ledger folder>/<group>-final-fix<round>-coverage.txt 2>&1` on the clean `HEAD`. Handle any uncovered lines as in step 6.5, and pass the file with `--coverage`.
6. Run the `kaizen` skill (`.agents/skills/kaizen/SKILL.md`), and write its answers to `<ledger folder>/<group>-kaizen.md`. Keep the proposals for the user; push the branch next unless a pick targets this branch.
7. Push the branch yourself, with the sandbox off and no question to the user: `git -C <worktree> push https://github.com/sisu-lang/sisu.git HEAD:refs/heads/<branch>`. Push the fixes of a later round the same way. A branch that changes `.github/workflows/` is the exception: the `gh` token cannot push it over HTTPS, so ask the user to push it. Then run `python3 scripts/text_limits.py --whole <body file>`, because the body can change after the review. Create the pull request with `python3 scripts/open_pr.py --title '<title>' --body-file <body file>` in the worktree, with the sandbox off. Put the title in single quotes, because titles often hold backticks, and write an apostrophe as `'\''`. The script sends the body as JSON, so no shell reads it. To wait for its reviews and checks, run `python3 scripts/watch_pr.py <N>` with the sandbox off and `run_in_background`. Run it again only while checks or a review are pending (stop after `checks passed ...; no review pending`).
8. Never merge on your own. When the user says to merge, run `python3 scripts/merge_pr.py <N>` in the main checkout, with the sandbox off and `run_in_background`. It waits for the checks, stops when one fails or the head does not contain `main`, and merges. Then it waits for each `Closes` issue to close, and removes the group's worktree and branch when they are clean and at the merged head. Write each line it prints in the ledger. When the user merged in the GitHub UI, run `python3 scripts/merge_pr.py --cleanup <N>` the same way.
9. Write the ledger's "After the merge" lines. Write one line with a runnable repro for each deferred finding. Do the same for each line of each `diagnostic-issues.md` in the group's review runs.
10. Go to step 3 for the next group that does not wait for a merge. When all groups wait, tell the user and stop.
11. When the batch ends, delete the batch build: `rm -rf ${TMPDIR:-/tmp}/sisu-issues-<batch>`.

## Common mistakes

| Mistake | Instead |
| --- | --- |
| The root-cause work runs on an old checkout | `git fetch origin`; build `origin/main` with `build_sisu.sh` |
| A scratch build in a worktree, then `git worktree prune` | Export the commit (`build_sisu.sh`); never prune other worktrees |
| The mutation command starts with `CARGO_MUTANTS_JOBS=2 …` | Use the `env CARGO_MUTANTS_JOBS=2 …` form; a shell wrapper rewrites the bare form, and the log loses its last line |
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
