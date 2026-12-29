# Fix-round brief

Write each fix-round brief from this template. Step 5 of [SKILL.md](SKILL.md) gives the rules.
A `solve-issues` batch starts from this template and adds the batch rules in `solve-issues/brief.md` ("Fix round").
The brief is ready only when each item has its "Neighbours" table. A table with one row
fixes one shape, and the next round finds the others.

```markdown
# <What is under review>, fix round <N>

Base: <sha>. Review report: <RUN>/<stem>.md in round 1, <RUN>/<stem>-<round>.md later.
Rulings: <RUN>/rulings-<round>.md. Do only these items.

Failure class: <the class of the round's findings, such as an incomplete fix or a wrong ruling>.

Test first: the tests of each change in behaviour go in one commit titled "Add failing tests",
each red at the base. For a table-driven red test, verify that each new failure row fails on its
own at the base. Check that no trailing use settles the local on its own. Then the fix commits.
When a new test lives in the fix commit because it calls a new helper or changed signature, revert
the guarded branch or call locally, verify it fails for the stated cause, restore the code, and
report that proof. A test that kills a surviving mutant, or that holds
the rule of code a ruling kept, is green at the base: commit it on its own and say why.
A change whose tests are in `scripts/test_*.py` has no separate test commit, because the
`python-tests` pre-commit hook rejects a red test. Its tests go into the fix commit.

1. **<Title> (<stem> <n>).** Cause: <the function and line, and why it gives the wrong result>.
   Fix: <the change, in the shared code that each neighbour reaches>.
   Neighbours: for soundness and crash fixes, each row is one shape of the same rule in a
   position the language allows. Do not expand rare invalid diagnostic combinations (ADR 0054).
   For a finding in a script, a hook or a doc, each row is one input of the same rule, and the
   Probe column holds the command that shows the output.

   | Shape | Output at the base | Wanted output | Probe |
   | --- | --- | --- | --- |
   | <the finding's repro> | <...> | <...> | RUN/probes/<round>/<name>.sisu |
   | <each neighbour> | <...> | <...> | <...> |

   Docs text: when the fix gives a sentence for a doc, probe each covered form and member (`CODING_STANDARDS.md`, Reviewing). Put each example in the table with its probe. When a probe contradicts the sentence, change the sentence and report the row.

   Register and shortcuts: list any `docs/register.md` row or `shortcut:` comment that this fix touches, triggers, or resolves.

   Tests: <the fixture or the run case that holds each row, and the mutation each new test
   kills>. For each new loop or recursive walk over `Type`, `tir::Expr`, or tables, state its
   worst-case cost on N items and shared DAGs. Pin each non-trivial walk with a step counter. A fix that adds or changes a walk names a counter test for each shape of `SHAPES`
   (`scripts/scaling.py`) that reaches it. Use shapes such as "else-if chain with a result type"
   or "alias chain", not only n copies of one statement.
   Each new CLI flag or mode gets an observable negative-mode or revert-sensitive assertion, not only a happy-path run.
   Before you commit a coverage fix, grep the regenerated `coverage-<round>.txt` for each named `path:line` to confirm the gap is gone.

Report, do not add: when a check (a hook, a lint, a test table) seems to need a new exemption,
report the hit and the reason, and add nothing. The controller rules on it.

After the fix: `make test`, `prek run --all-files`, clippy clean. After a change to the front end or the form matrix files (`docs/development.md`, Build and test), also run
`make form-matrix`. Compare the probes with
`python3 scripts/diag_diff.py --apply BASE_SISU HEAD_SISU RUN/probes`. Report each crash,
newly accepted or rejected program, and `new broken fix` line with its reason.
No mutation test. Do not push, open a pull request or merge.
```
