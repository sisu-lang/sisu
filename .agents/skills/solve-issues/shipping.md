# Push, PR, merge, and cleanup

Read this when step 7.7 of [SKILL.md](SKILL.md) points here.

1. Push the branch yourself, with the sandbox off and no question to the user: `git -C <worktree> push https://github.com/sisu-lang/sisu.git HEAD:refs/heads/<branch>`. Push the fixes of a later round the same way. A branch that changes `.github/workflows/` is the exception: the `gh` token cannot push it over HTTPS, so ask the user to push it.
2. Run `python3 scripts/text_limits.py --whole <body file>`, because the body can change after the review. Create the pull request with `python3 scripts/open_pr.py --title '<title>' --body-file <body file>` in the worktree, with the sandbox off. Put the title in single quotes, because titles often hold backticks, and write an apostrophe as `'\''`. The script sends the body as JSON, so no shell reads it.
3. To wait for its reviews and checks, run `python3 scripts/watch_pr.py <N>` with the sandbox off and `run_in_background`. Run it again only while checks or a review are pending (stop after `checks passed ...; no review pending`).
4. Never merge on your own. When the user says to merge, run `python3 scripts/merge_pr.py <N>` in the main checkout, with the sandbox off and `run_in_background`. It waits for the checks, stops when one fails or the head does not contain `main`, and merges. Then it waits for each `Closes` issue to close, and removes the group's worktree and branch when they are clean and at the merged head. Write each line it prints in the ledger. When the user merged in the GitHub UI, run `python3 scripts/merge_pr.py --cleanup <N>` the same way.
5. Write the ledger's "After the merge" lines. Write one line with a runnable repro for each deferred finding. Do the same for each line of each `diagnostic-issues.md` in the group's review runs.
6. Go to step 3 of [SKILL.md](SKILL.md) for the next group that does not wait for a merge. When all groups wait, tell the user and stop.
7. When the batch ends, delete the batch build: `rm -rf ${TMPDIR:-/tmp}/sisu-issues-<batch>`.
