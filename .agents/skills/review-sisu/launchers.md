# Launch reviewers

Step 3 of `SKILL.md` chooses the primary seat, and the outside seat's model, CLI
and effort. This file gives the launch steps for each harness and outside CLI.
Run each outside CLI through Bash with `run_in_background` and the sandbox off.
Each CLI needs the network and writes under its own home directory. The
completion notification ends the wait; do not poll. Write `RUN`, `<effort>` and
each path as a literal.

Each launch can write anywhere, so `verify` is the guard (step 3). The outside
agy launch (`## agy`) cannot write in the repository: its sandbox mounts the
repository read-only for terminal commands, and its `deny` rule refuses a
file-tool write. The agy primary seat inherits the writable workspace, so
`verify` guards it too.

## Primary seat

The primary seat's report stem is `opus` in Claude Code, and the active model's
short name (such as `neon`) in `agy`.

- **Claude Code:** call the `Agent` tool with the table's `subagent_type`, and pass
  no `model` or `effort`. Prompt: `Read RUN/brief.md and follow it. Your scratch
  directory is RUN/opus-scratch. Your final reply is the whole report.` Use
  `brief-<round>.md` in a later round. A read-only reviewer cannot write a file.
  Save its reply word for word with `python3 <skill base>/scripts/review_round.py
  save-report RUN opus --agent <agent ID> --round <round>`.
- **Antigravity CLI (`agy`):** call `invoke_subagent` with `TypeName: "self"`,
  `Model: "inherit"`, and `Workspace: "inherit"`. Prompt: `Read RUN/brief.md and
  follow it. Your scratch directory is RUN/opus-scratch. Do not edit or write any
  file in <repository root>. Start your report with Model: <model> on line 1. Write
  your report to RUN/<stem>.md; your final reply is that exact report. Use
  WaitMsBeforeAsync: 10000 and NotificationTimeoutSeconds: 120 for run_command
  calls that run cargo or nextest. End the turn to wait for wakeup instead of
  polling manage_task(status).` Use `brief-<round>.md` and
  `<stem>-<round>.md` in a later round. Stop background work with `manage_task`
  in place of `TaskStop`. If a subagent stays `idle` with no `RUN/<stem>.md`
  after a background task ends, read its transcript and task log. Then nudge it
  with `send_message` instead of starting a duplicate review.

## agy

For a model that agy (Antigravity CLI) serves, such as `gemini-4-neon-medium`.
The model name holds the effort, so the launch has no `--effort`. The
reviewer runs in agy's terminal sandbox, with `RUN` as its workspace. Put
`RUN` under `${TMPDIR:-/tmp}`, outside `~/.gemini/antigravity-cli/brain/<id>/`,
so another `agy` conversation can write `RUN/<stem>.md`.

`review_round.py prepare` writes `RUN/agy-settings.json` on every round. Each
`read_file` rule mounts its directory read-only, and `write_file(RUN)` makes
`RUN` writable. The generated file allows the main checkout (so worktree git works) and every
skill directory in the brief. It also allows every `sisu` build in `RUN/bin`,
the safe read commands (including `rtk` rewrites), and `mcp(GitHits/*)`. It denies writes to the main
checkout.

Launch it through `review_round.py run-agy`:

```
python3 <skill base>/scripts/review_round.py run-agy <repository root> RUN --model <model> --stem <stem> --round <round>
```

`run-agy` creates `RUN/outside-scratch`, sets `PAGER=cat`, and runs `agy -p` in
`RUN` with `--settings RUN/agy-settings.json --sandbox --model <model>`.
`agy -p` buffers stdout until exit, so the report stays empty while it runs.
`--log-file` (`RUN/<stem>-agy.log`, or `<stem>-<round>-agy.log` in a later
round) logs the conversation ID and live tool checks during the run. Check that
log or the latest transcript under `~/.gemini/antigravity-cli/brain/` before
you stop a quiet run. After `agy` exits, `run-agy` strips any status lines
before `Model:` and writes `RUN/<stem>.md` (`RUN/<stem>-<round>.md` in a later
round). When `agy` exits non-zero or leaves no `Model:` line, `run-agy` removes
any empty or partial report, prints `RUN/<stem>-cli.log` to stderr, and exits 1.

A rule matches the first words of a command, not a glob, so a rule for a
directory does not match a binary in it. An `mcp` rule names
`<server>/<tool>`, and `*` matches each tool. A command or a tool that no
rule allows ends the run at once, with exit status 0 and an empty
`RUN/<stem>.md`. Then `RUN/<stem>-cli.log` names the permission that the
tool needed. A pipe, a redirection or `$(...)` turns off the prefix match,
so the command fails in the same way. A `deny` rule gives the model an
error, and the run goes on.

The prompt tells the reviewer which commands to use in place of `grep`,
`find`, `tar`, `cargo` and `make`.

## kiro-cli

For a model that `kiro-cli` serves, such as `claude-opus-5.5`. Run it from
`RUN/outside-scratch` (or `RUN/opus-scratch`). Send stdout to a `.out` file so
a later round does not read it as a second Markdown report:

```
set -euo pipefail
cd RUN/outside-scratch && kiro-cli chat --no-interactive --trust-all-tools --model <model> --effort <effort> "Read RUN/brief.md and follow it. Your scratch directory is RUN/outside-scratch. Do not edit or write any file in <repository root>. Write your report to RUN/<stem>.md; your final reply is that report." < /dev/null > RUN/<stem>-cli.out 2> RUN/<stem>-cli.log
```

## copilot

For a model that copilot serves, such as `gpt-6.1-sol` or `gpt-6.3-astra`. Start the call with
`copilot`, because the permission rule matches that word:

```
copilot -p "Read RUN/brief.md and follow it. Your scratch directory is RUN/outside-scratch. Write your report to RUN/<stem>.md; your final reply is that report." --model <model> --reasoning-effort <effort> --allow-all -s -C RUN/outside-scratch --add-dir <repository root> --add-dir RUN
```

Add one more `--add-dir` for the directory of each skill in the brief.
`gpt-6.3-astra` works with `--model gpt-6.3-astra --reasoning-effort medium` even when `copilot help config` does not list it.

## codex

For a model that codex serves, such as `gpt-6.1-sol` or `gpt-6-astra`, when
`sol-review` is on `PATH`. The script runs `codex exec` in a new scratch
directory, and tells the reviewer not to edit the repository. It tries again
while the model is at capacity, and exits 1 when no report comes back:

```
CODEX_MODEL=<model> sol-review <effort> RUN/brief.md RUN/<stem>.md <repository root>
```

`codex` can also fail mid-run on a false-positive safety filter during
mutation or callgrind checks. When you replace a failed seat, delete any
empty `RUN/<stem>.md` so `review_round.py stats` ignores it.

## claude -p

For a Claude model that the Agent tool does not give, such as Fable 5.2: a
`fable-*` subagent runs Fable 5.1. Use it too when no Agent tool is available.
Run it from the repository root:

```
claude -p "Read RUN/brief.md and follow it. Your scratch directory is RUN/outside-scratch. Write your report to RUN/<stem>.md; your final reply is that report." --model <model ID, such as claude-fable-5-2> --effort <effort> --permission-mode dontAsk --allowedTools "Read Grep Glob Bash Edit(/RUN/**)" --add-dir RUN --add-dir <each skill directory in the brief> --no-session-persistence < /dev/null > RUN/<stem>-cli.log 2>&1
```

`Edit(/RUN/**)` starts with a second `/` before the absolute path of `RUN`,
for example `Edit(//tmp/x/run/**)`: a rule with one `/` is relative to the
project root. An `Edit` rule also lets the reviewer write a new file there;
`claude -p` warns that a `Write` rule matches no file check.

When no Agent tool is available, the same command runs an Opus or Sonnet seat
with `--model opus` or `--model sonnet`.
