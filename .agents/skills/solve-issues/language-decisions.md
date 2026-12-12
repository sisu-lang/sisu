# Language decisions and closing issues

Read this when step 1 or step 2 of [SKILL.md](SKILL.md) points here.

## Closing without a question

Close an issue without a question in two cases only:

- It is fixed on `origin/main`. Close it with `state_reason` `completed`.
- The committed reference (`docs/reference/`) or an ADR states this exact behaviour, and the issue does not argue that the rule is wrong. Close it as intended (below).

Before you close, comment with the command and its output (`docs/agents/issue-tracker.md`). Write the command as `sisu run <file>.sisu`, and give the program text in the comment: issue text has no `/tmp` or `.scratch` paths. Write the close in the ledger.

To close an issue as intended, replace its triage label with `wontfix`. Keep its other labels: `PUT` replaces the whole list. Then close it with `not_planned`.

At Stop 1, recommend closing any `diagnostic` issue in the drop tier of `docs/adr/0054-diagnostics-focus-on-first-error-repair.md` as `wontfix`. Also recommend re-labeling any `diagnostic` issue that accepts invalid code or rejects valid code as `bug`.

## Language decisions

For each issue that disagrees with documented behaviour, write the options and their costs. Post them on the issue, as in step 3.9 of [SKILL.md](SKILL.md).

At Stop 1, list each decision with its risk and a short Sisu example, and ask one question per decision with `AskUserQuestion`.

## After Stop 1

- The user keeps today's rule: close the issue as intended now (above). When the reference does not state the rule yet, add the rule to the first task of the first group. Name the issue in that pull request body without `Closes`.
- The user changes the rule: the issue joins a group. The first task of that group records the decision in `docs/reference/` or in an ADR.
