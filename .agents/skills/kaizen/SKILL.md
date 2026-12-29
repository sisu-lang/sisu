---
name: kaizen
description: Use in the Sisu repo after the final review of a branch, before the push, or when the user asks for a retro, to find what went wrong and propose how to work better tomorrow.
---

# Kaizen

Kaizen is a short look back at one branch, while its details are still in
context. It finds the lessons and proposes changes.

Run it once for each branch: after the final review, before the push. A
branch with no review runs it before the pull request. In a plan, run it
before you delete the plan workspace, because the ledger is there.

`<main checkout>` is the directory that `review-sisu` step 6 names.

## 1. Read the record

Take the facts from these sources, which hold more than the context after a compaction.

- The ledger: `<main checkout>/.scratch/<feature>/progress.md`, or the plan workspace's
  `progress.md`, when one exists.
- Each review run: the rulings, the fix briefs, the reports and `RUN/retro.md`.
  Kept runs are in `<main checkout>/.scratch/reviews/`.
- When the work has review runs: `python3 .agents/skills/review-sisu/scripts/review_round.py stats <runs>`, on the runs of this work only.
- `git log --oneline <base>..HEAD`, where `<base>` is `origin/main`, or the stage's base on a
  stacked branch.
- The session itself: each user correction, each rejected proposal, and each
  tool call that was blocked, failed or ran again.
- The session transcript or logs, when available: look for tool spills,
  truncated outputs, and repeated or blocked calls.

## 2. Answer five questions

Give each answer its evidence: a commit, a ruling, a report line or the
user's words.

1. **What went wrong?** One line for each fix round, each rejected proposal,
   each user correction, each repeated call and each `retro.md` line. Put
   the lines of one `retro.md` class together.
2. **What was difficult?** Where the time went, and why.
3. **How do we do better tomorrow?** For each lesson, take the first kind
   that can hold it:
   1. an automated check: a hook in `prek.toml`, a test or a script check;
   2. a rule in `CODING_STANDARDS.md`, for a judgement that no check can make;
   3. a step or a pointer in a skill, or a line in `AGENTS.md`;
   4. a memory of the agent, for how the agent works with this user;
   5. a GitHub issue, for a defect in `sisu` or in a script.

   Check these seven environment lenses for each lesson:
   - **Navigation:** missing pointers or hidden dependencies.
   - **Automated checks:** inspect existing hooks, scripts, and CI first for unwired or broken
     guardrails. Prefer deterministic checks over prose for mechanical rules.
   - **Coding standards:** separate mechanical rules from judgement calls. Keep
     `CODING_STANDARDS.md` for genuine judgement calls.
   - **`AGENTS.md` and context pressure:** implementation agents carry the highest context
     pressure. Keep `AGENTS.md` to short navigation pointers. Move detail to
     `CODING_STANDARDS.md`, docs, or sibling skill files (see `writing-for-agents`).
   - **Tool economy:** expensive, repeated, or truncated CLI, MCP, or search outputs.
   - **No-ops:** steering text or templates that did not change behavior, or irrelevant rules.
   - **Information access:** missing runtime, IR, log, or benchmark output that the agent needed.

   Do not propose rules, hooks, or GitHub issues for dropped diagnostic nits (`docs/adr/0054-diagnostics-focus-on-first-error-repair.md`).
4. **What can we leave in better shape?** Cleanups in the files that this
   work touched: a stale comment, a wrong docs line, dead code, a
   `shortcut:` comment that is now due.
5. **What can go?** Rules, steps and memories only grow when nothing
   removes them. Name each one that this work showed is not needed now:
   a rule or a step that a hook, a test or a script now enforces; a step
   that this work skipped with no harm; a rule that two files state; a
   memory that the repository now records. When this work ran
   `make mutation-test`, record its one-line tally (`mutants: <gaps> gaps, <redundant> redundant, <equiv> equiv, <bugs> bugs`) and do not count surviving mutants as compiler bugs unless they fixed one. After 10 tallies, review whether mutation testing should become on-request only. Propose to delete each unneeded rule, or write `nothing`.

Before you propose a change, search for a check, a rule, a memory or an
issue that already holds it. When one exists but did not catch the problem,
that is the lesson: say why.

The step is done when each line of question 1 names its lesson in
question 3, or says `no lesson`.

## 3. Write and propose

Create a new timestamped file in git-excluded `<main checkout>/.kaizen/`:

```bash
python3 .agents/skills/kaizen/scripts/kaizen_store.py create <slug> --branch <branch>
```

Write the answers under the headings of the file that the command prints.
Each run writes a new file with `status: not-done`. Never overwrite an earlier run.
Save each lesson of kind 4 as a memory, and name it to the user. An agent with no
memories proposes it as a line in `AGENTS.md`.

Rank each proposal of kinds 1, 2, 3, and 5, each cleanup, and each deletion as
`High`, `Medium`, or `Low`. Add its category tag (for example `Automated checks`,
`Tool economy`, or `Navigation`). For each one, give the change, the files and the
cost. The user picks which ones to make. A picked change goes on its own
branch and pull request, or into the current branch when the user says so.
A picked memory change needs no branch: make it in the memory directory.

List pending retros with `python3 .agents/skills/kaizen/scripts/kaizen_store.py list --status not-done`.
When a retro lands, mark it done with
`python3 .agents/skills/kaizen/scripts/kaizen_store.py mark-done <file> --pr '#<N>'`.

The step is done when each lesson of question 3 is a proposal or a memory.
