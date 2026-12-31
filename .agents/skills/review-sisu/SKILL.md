---
name: review-sisu
description: Use in the Sisu repo when a spec, an implementation plan or a code diff, such as a task's diff or a branch's whole diff before a pull request, needs a review from another model, or when the user asks for a cross-model, Sol or final review.
---

# Review Sisu work

Another model reviews one target against Sisu's criteria. You, the caller,
write its brief from [brief.md](brief.md), launch it, rule on each finding,
fix the findings you accept, and report to the user. The reviewer only
reads.

## Target

The caller names one target. Infer its kind; ask when it is unclear.

| Kind | Given as | The reviewer also reads |
| --- | --- | --- |
| spec | the path of a design document | nothing more |
| plan | the path of an implementation plan, a document of numbered tasks | the spec it implements, which the plan names |
| diff | a range `<base>..<head>` or a branch, against `origin/main` by default | the spec and plan, when the caller names them |

For the final diff of a branch, also follow [final-diff.md](final-diff.md).

## Steps

### 1. Set up

1. The repository root is `git rev-parse --show-toplevel` in the checkout that holds the target, which may be a worktree.
2. `mktemp -d "<scratch>/sisu-review-<name>-XXXX"` makes the run directory, `RUN`. `<scratch>` is the session's scratchpad directory. When the harness gives none, it is `${TMPDIR:-/tmp}`. For an `agy` review, always use `${TMPDIR:-/tmp}`, outside `~/.gemini/antigravity-cli/brain/<id>/`, so an outside `agy` reviewer can write `RUN/<stem>.md`. `$TMPDIR` changes with the sandbox mode. So a sandboxed reviewer cannot write in a directory that an unsandboxed call made under `/tmp`. Then `mkdir RUN/opus-scratch RUN/outside-scratch` makes the reviewers' scratch directories, and `mkdir RUN/probes` makes the directory that keeps the probe programs of every round. `<name>` says what is under review, such as `m8p5-task3` or `attributes-final`. Prompts and reports stay there, outside the repository. Shell variables do not survive between tool calls, so write `RUN` as a literal path.
3. Delete the build directories that have not changed for a day, because a run that never reaches section 6 (Report) keeps its builds: `find <scratch>/sisu-review-*/ -mindepth 1 -maxdepth 1 -type d ! -name probes -mtime +0 -exec rm -rf {} +`.
4. Run `git fetch origin` before every review: the brief and its script come from `origin/main`, so a branch that started before a change to the criteria gets the current ones.
5. For the final diff of a branch, do the steps of [final-diff.md](final-diff.md) (Before the launch).

### 2. Write the brief

Write the Focus to `RUN/focus.md`: what the caller knows that the target
does not say, such as a task's done condition, a risk, a question to
answer, or earlier rulings. List the deferred findings and open issues
that the target touches, so that no reviewer reports them again. Do not
summarize the target; the reviewer reads it.

Before round 1 on a steering or skill diff, search `AGENTS.md`, `CODING_STANDARDS.md`, and `.agents/skills/`. Check every changed rule subject, status keyword (`BLOCKED`, `DONE_WITH_CONCERNS`), and build-tier constant. List every reconciled rule in the commit message or pull request body (`CODING_STANDARDS.md`, Reviewing). Repeat that list in `RUN/focus.md` when helpful.

Then let `review_round.py` do the fixed steps, for every kind. `<skill base>` is the directory of this file. Run it with the sandbox off, because it runs `git fetch`. Write `RUN` and each file path as an absolute path. Write `<target>` just after `RUN`:

```
python3 <skill base>/scripts/review_round.py prepare <repository root> RUN <target> --kind <spec|plan|diff> --doc <spec or plan>
```

It takes `build_sisu.sh`, `diff_brief.py` and `CODING_STANDARDS.md` from `origin/main` into `RUN`. It builds `sisu` into `RUN/bin` for a diff (`BOTH`, `HEAD`, or `NONE`): both ends for compiler, build, or `docs/diagnostics/` changes, head for other docs, site, or `.sisu`, and none otherwise. `build_sisu.sh` reuses a per-clone cache under `<main checkout>/.scratch/review-build-cache` (`SISU_BUILD_CACHE` overrides it; `none` disables it) and copies binaries into `RUN/bin`. It writes `RUN/brief.md` with `RUN/focus.md`, and records the checkout in `RUN/tree-1.txt`. Run it just before the launch. For optional flags (`--doc`, `--pr-body`, `--mutation-log`, `--coverage`, `--memory-safety-log`) and `docs/register.md` guards, see [edge-cases.md](edge-cases.md) (Brief flags and guards).

### 3. Launch the reviewers

For task diffs, run `review-sisu` only on high-risk tasks or 2-to-3-task checkpoints. High-risk tasks touch checker inference or moves, `mir`, drop or RC logic, codegen, ABI, runtime, or shared invariants. Skip task review on low-risk tasks such as mechanical refactors, CLI or build plumbing, docs, or small isolated edits. Also skip task review on the last or sole task of a branch; the final review checks that diff.

Each review has a primary seat. Round 1 can also have an outside seat.

| Review | Primary seat | Outside seat |
| --- | --- | --- |
| spec or plan | `opus-high` | round 1, when chosen |
| the diff of one task or checkpoint | `opus-medium` | none (round 1 outside seat only when the user asks) |
| the final diff of a branch or a milestone | `opus-high` | round 1, when chosen |
| the final diff in the light flow of `solve-issues` | `opus-medium` | none |

The primary seat reviews every round. In a later round it reviews alone, and
it also checks the fixes for the outside seat's findings.

The outside seat is a model that is not the caller's: Sol, Fable 5.2, or
another model the user names. Its model and its CLI change with the user's
token limits, so this skill fixes no model or CLI. Take the model and the CLI from the
first of these that gives them:

1. what the user said for this review;
2. the reviewers row of the plan's `## Execution` section;
3. the user's answer: ask before the launch.

A source can name a model but no CLI, or a CLI that
[launchers.md](launchers.md) does not list. Then ask the user for the CLI and its command.

Ask the user for the effort of the outside seat every time, unless the user
named it for this review. "None" is a correct answer: then the primary seat
reviews alone.

Launch the seats together. Each launcher must let its reviewer read `RUN`
and the skill paths in the brief.

- **Primary seat:** follow `Primary seat` in [launchers.md](launchers.md) for the active harness (`Agent` + `save-report` in Claude Code; `invoke_subagent` + direct `RUN/<stem>.md` in `agy`).
- **Outside seat:** the command for its CLI in [launchers.md](launchers.md). Its report stem is the model's short name, such as `sol` or `fable`. When it fails, hits a usage limit or leaves no report, show the user the error it prints and ask how to go on. Do not put another model in its place without asking.
- **Spec-axis seat (optional):** for a spec-backed feature diff or final branch diff, you may launch one fresh read-only seat with `--axis spec`. It checks spec fidelity, ADR and register alignment, and scope creep under `## Spec and design`. Keep single-pass review for small task diffs and `solve-issues` light flow.

After the last reviewer ends and you saved each report, run `python3 <skill base>/scripts/review_round.py verify <repository root> RUN --round <round> --report <stem>`,
with one `--report` for each reviewer, such as `--report sol --report opus`. With `--round`, give the plain stem, such as `opus`, not `opus-2`: the script adds the round. Run it before a fix commit.
It fails when a report is missing or has no `Model:` first line, or when the checkout differs from the record of `prepare`. A
missing report means that the reviewer failed or that you did not save its reply. Check that the `Model:` line names the model you launched. A difference
means that a reviewer wrote in the repository, so the round is a failed run: show the user the difference and
ask how to go on. An outside seat's launch or the agy primary seat can write in the repository, except the outside agy launch ([launchers.md](launchers.md)), so `verify` is the guard. It does not see a
write to an ignored file. When only HEAD moved, `verify`
names the new commits and still fails, because a reviewer can commit too. When you made each of
those commits, the round is good.

### 4. Rule on each finding

A report without a `Verdict:` line, or one that says it could not read
the brief, is a failed run, not a review: tell the user and ask how to go
on.

Give every finding one ruling, and write each ruling as one line of
`RUN/rulings-<round>.md`:
`<stem> <n>: Accept | Reject | Defer to <where>: <reason>`, where `<stem>` is
the report's stem, such as `opus`, or its file stem, such as `opus-2`. The
ruling is one word before the colon; put a note in the reason. When two
reviewers report one defect, give both lines the same ruling and name the other line. Then run `python3 <skill base>/scripts/review_round.py rulings RUN --round <round> --report <stem>`,
with the same `--report` options as `verify`. It fails on a finding that has
no ruling, and its counts go into the report to the user.

- **Accept:** you will fix it.
- **Reject:** with a reason that cites the target, the code, or `CODING_STANDARDS.md`.
- **Defer:** with where it goes: a later task, a roadmap entry, or a GitHub issue per `docs/agents/issue-tracker.md`.

For `Other nits:` promotion, `RUN/retro.md` lines, diagnostic nits, and dead-code deletion proof (rule 6), see [edge-cases.md](edge-cases.md) (Ruling special cases).

Rules for ruling:

1. Check a finding before you rule. Run its repro or read the source it cites. When the claim does not hold, reject it and say what you saw. Save each repro program you run as `RUN/probes/<round>/<reviewer>-<n>.sisu`.
   A fix that a reviewer suggests, or that you write yourself, is a claim too. Check its text, such as the wording of a comment, against the code before it goes into a brief or a commit.
2. Severity follows "Reviewing" in `CODING_STANDARDS.md`. Fix a blocking finding, or defer it with the user's agreement, except after the fix round of a diff (step 5). In round 1, defer style, comment, and polish nits by default. Accept a round-1 nit only when it kills a contract-changing surviving mutant, deletes or simplifies code, or closes a clear test or safety gap. In later rounds, accept only a nit that names a contract-changing surviving mutant and the test that kills it (`solve-issues`, Scope).
3. A ruling must not break a rule in `CODING_STANDARDS.md`.
4. When two reviewers disagree, rule on the evidence and record the disagreement.
5. Ask the user instead of ruling when a fix changes spec intent, syntax, a diagnostic code, a public interface, or scope. Also ask before you reject a blocking finding; give the evidence when it misstates scope or its fix breaks ADR 0006 simplicity or duplicates an invariant.
6. A ruling that deletes code as dead needs a named rule and a test; see [edge-cases.md](edge-cases.md) (Ruling special cases).

### 5. Fix and review again

Fix the accepted findings in the target. Fix the class, not only the repro. For each soundness or crash finding, list the neighbouring cases: the same rule in each position the language allows it. Add a new entry to `crates/sisuc/tests/form_matrix.txt` only for a genuinely new AST or type form, not for diagnostic-only edge shapes (ADR 0054). After a change to the front end or the form matrix files (`docs/development.md`, Build and test), run `make form-matrix`. Try each case, and fix the cause so that all of them are right. Write the brief for a fix round from [fix-brief.md](fix-brief.md). A `solve-issues` batch starts from [fix-brief.md](fix-brief.md) and adds the batch rules in `solve-issues/brief.md` ("Fix round"). It asks for that list and its results. It also asks for the command and the output behind each claim about `sisu`. The executor writes each probe program to `RUN/probes/<round>/`.
The executor compares the probes of every round with `python3 scripts/diag_diff.py --apply BASE_SISU HEAD_SISU RUN/probes`, where `BASE_SISU` is the build before the round (`--codes` when rewording many diagnostics on purpose). It checks for crashes, accept/reject regressions, and Tier 1 defects (ADR 0054). A panic in codegen or at run time needs a `sisu run` of the probe. A fix to code keeps `make test` passing. A fix that changes behavior adds its tests in a commit before the fix, red at the round base. A change whose tests are in `scripts/test_*.py` has no separate test commit, because the `python-tests` pre-commit hook rejects a red test.

A fix round of a final diff re-runs mutation testing only when it adds a new algorithm ([final-diff.md](final-diff.md), A new algorithm in a fix round).

For a spec, a plan, or a final branch diff, review again when you fixed a blocking finding. Markdown-only diffs that touch no rule or test-read doc are exempt ([edge-cases.md](edge-cases.md)). For a task or checkpoint diff, skip round 2 by default after fixing accepted findings. Prove new tests red before green, and pass `make test` (plus `make form-matrix` after front-end changes). Run round 2 on a task or checkpoint only when round 1 found a soundness, crash, memory-safety, or design-rewrite defect that later tasks depend on. When you review again, write `RUN/focus-<round>.md` with the fixes and what you probed. Before you launch a later review round, re-trace each changed rule against the target's examples and adjacent clauses. Confirm that no prior-round rule was dropped. Run `review_round.py prepare` with the round's target (for a diff, the fix range) and `--round <round>`. Send `RUN/brief-<round>.md` to the primary seat; its report goes to `RUN/<stem>-<round>.md`.

For fix-round limits, handling blocking findings still open after the last round, and the `opus-high` redo procedure, see [edge-cases.md](edge-cases.md) (Re-review exceptions and fix-round limits).

### 6. Report

Tell the user:

1. which reviewers ran, with model, CLI and effort, and the `RUN` path;
2. the counts of `rulings`, then one line per finding: its title, its severity, your ruling, and the reason;
3. the fixes you made, and where each deferred finding went;
4. the questions that wait for the user.

After the last round, keep the record of the review in the main checkout,
so that a later review of this skill can measure it. The main checkout is the
directory above `git rev-parse --path-format=absolute --git-common-dir`.
`.scratch/` is git-ignored.

```
mkdir -p <main checkout>/.scratch/reviews/<RUN name> && cp RUN/*.md <main checkout>/.scratch/reviews/<RUN name>/ && cp -r RUN/probes <main checkout>/.scratch/reviews/<RUN name>/
```

Measure the kept runs with `python3 <skill base>/scripts/review_round.py stats <main checkout>/.scratch/reviews/*`.
It counts the rounds of each run, and the rulings by round and severity.
It also counts the rulings of each reviewer, the origin of each later
blocking finding, and the classes of `retro.md`.

- A pull request that changes this skill, its brief or a seat gives the output in its body, so that the next change can compare.
- After the final review of a branch, run the `kaizen` skill.

Then delete everything in `RUN` except the briefs, the reports and `probes`:
`find RUN -mindepth 1 -maxdepth 1 -type d ! -name probes -exec rm -rf {} +`.
Reviewers build there, about 7 GB a build, and nothing else removes it.
