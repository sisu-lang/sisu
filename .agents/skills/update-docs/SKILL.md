---
name: update-docs
description: Use in the Sisu repo before opening a pull request, or when one merged without a docs pass, if a change to sisu, the runtime, CLI flags, language features, the toolchain, the repository layout, or milestone status may have left the README, guides, architecture diagram, roadmap, glossary or ADRs stale.
---

# Update the docs after a change

The docs describe what `main` does. Before a pull request, bring them back
in line with its code. Change only what the diff made untrue or incomplete,
check every claim against the code or a real run, and report what you
changed and what you left alone.

Run this on the pull request's branch before you open it. Run it after a
merge only when the user asks, or when the pull request merged without it.

## 1. Find the change

Run plain git from the repository root, one command per call. Start with
`git fetch origin`, so `origin/main` is current.

Before a pull request, run `git merge-tree --write-tree --name-only origin/main HEAD`.
Exit status 1 means the branch conflicts with `main`, and the output names the
files. Bring `origin/main` in first, as `review-sisu` (`final-diff.md`, step 1) says: rebase
when the commits replay cleanly. When a rebase stops on a conflict, run
`git rebase --abort`, then merge. Then document the result: the docs describe
what merges.

- Before a pull request: `git diff --stat origin/main...HEAD`, then
  `git diff origin/main...HEAD -- <path>` for each file that matters.
- For a branch that is not checked out: the same, with `<branch>` for
  `HEAD`. `git show <branch>:<path>` reads a file as that branch has it.
- After a merge: find the merge commit with
  `gh api repos/sisu-lang/sisu/pulls/<number> --jq .merge_commit_sha`, with
  the sandbox off, then `git diff <merge-sha>^1 <merge-sha> -- <path>`.

If the pull request exists, read its body with
`gh api repos/sisu-lang/sisu/pulls/<number> --jq .body`. It names what is
out of scope and what does not work yet.

## 2. Map the change to the docs

Read each target below before you decide it needs no edit.

| The diff changes | Check and update |
| --- | --- |
| Flags or usage text in `crates/sisuc/src/main.rs` | The "Look inside the compiler" table in `docs/development.md`; the Driver card in `docs/architecture/sisu-pipeline.json` |
| A stage, or what passes between stages: the lexer, parser and AST (`lexer/`, `parser.rs`, `parser/`, `ast.rs`), the checker (`check/`) and `tir.rs`, codegen (`codegen/`, including symbol names and LLVM passes), linking (`link.rs`), diagnostics (`diagnostic/`, `report.rs`, `front_end.rs`); also which stage lowers which sugar | The stage paragraphs in `docs/architecture.md`; the diagram (step 4); the "Compiler" terms in `GLOSSARY.md` |
| Functions exported by `crates/runtime` | The Runtime paragraph in `docs/architecture.md`; the Runtime card in the diagram JSON |
| A language feature added, removed or renamed (a case in `crates/sisuc/tests/run` added or changed) | "What works today" in `docs/roadmap.md`; "A Quick Tour" in `README.md`, only if a headline feature is missing from its examples; `GLOSSARY.md` for the terms |
| A milestone starting or finishing | The milestone line in `README.md`; the milestone table in `docs/roadmap.md` |
| A choice the pull request body names as hard to reverse, with the alternatives it rejected | A new ADR in `docs/adr/`, numbered after the last one, following `docs/agents/domain.md`; "Decided in milestone N" in `docs/roadmap.md`. Any other choice gets no ADR. |
| A design decision made since the last merged pull request, whatever this one changes, that the code does not show yet | A row in "Rulings not built yet" in `docs/register.md`, or an edit to the committed doc it contradicts |
| Work that builds a ruling of `docs/register.md`, or that pays or changes a debt row | Delete the ruling's row once its text is in an ADR, the reference or `GLOSSARY.md`; delete a paid debt row; correct the count in a row that changed |
| Behavior that a "Decided in milestone N" bullet in `docs/roadmap.md` describes | Rewrite the bullet to the current fact and name the milestone that changed it, for example "desugared by the checker (moved from the parser in milestone 2)" |
| Diagnostic or panic text, or an exit code | The sample outputs and exit codes in `docs/development.md` |
| The toolchain or a prerequisite (`rust-toolchain.toml`, `scripts/`, `.cargo/`), a command, how tests run (`crates/sisuc/tests/*.rs`), CI (`.github/workflows/`, `prek.toml`), dependency policy (`deny.toml`) or lint policy (`[workspace.lints]` in `Cargo.toml`) | "Prerequisites" and "Build and test" in `docs/development.md`; "Commands" and "Code rules" in `AGENTS.md`; step 5 of `CONTRIBUTING.md` |
| A top-level directory or crate | "Repository layout" in `docs/development.md`; the crate list in `AGENTS.md` |
| What `sisu` prints, or the text of an explanation in `docs/diagnostics/` (each `.json` summary embeds it) | `make bless`, then read the diff under `site/programs/` |
| When a front-end or checker change alters when an existing diagnostic code fires | The explanation in `docs/diagnostics/<CODE>.md`. Run `make bless` if edited so embedded `.json` snapshots stay in sync. |
| Compiler stages | The stage list on Home (`site/src/index.html`) and "The pipeline" on Architecture (`site/src/architecture.html`) |
| `install.sh`, the supported systems, the `cc` requirement or the install lines | "Getting Started" in `README.md`, "Install and run" on Home (`site/src/index.html`), `live-check` in `.github/workflows/nightly-build.yml` |
| `docs/roadmap.md` | `site/data/status.toml` |
| A diagnostic code added or removed | `site/data/categories.toml` |
| An ADR added | A row on `site/src/decisions.html` |
| A stage, the runtime (`crates/runtime`) or `docs/architecture.md` | The Architecture page, `site/src/architecture.html`, and the page's hand-kept commit |
| A command, a prerequisite, CI (`.github/workflows/`), `CONTRIBUTING.md`, `AGENTS.md` or `CODING_STANDARDS.md` | The Contribute page, `site/src/contribute.html`, and the page's hand-kept commit |
| A language feature added or changed | The Tour's prose and its "What is not here yet" list in `site/src/tour.html`, and the page's hand-kept commit |
| A language feature added or changed | Its page in `docs/reference/`, in the same pull request |
| How `sisu` builds: its threads, its codegen units, or what one command runs | The Compile speed notes in `docs/benchmarks.md` and `site/src/benchmarks.html` |
| `scripts/scaling.py`: its shapes, its rule, or its `KNOWN` rows and their issues | "The scaling sweep" in `docs/benchmarks.md` |
| What codegen puts into one LLVM module | The codegen bullet of "Modules (milestone 11)" in `docs/roadmap.md` |
| The prose of `docs/benchmarks.md`, or `scripts/bench.sh` | The Benchmarks prose and `Run them yourself` CLI examples (`# default benchmarks`) in `site/src/benchmarks.html` against `docs/benchmarks.md` and `scripts/bench.sh`, and the page's hand-kept commit |
| An ADR's status changing, such as proposed to accepted, or a planned one built | Its row's note on `site/src/decisions.html` (the `<small>` or `soon` after its title) and its label in `site/data/status.toml`, such as "ADR 0012 (proposed)", and the page's hand-kept commit |
| You reviewed a hand-written page: Home's hand-written sections, Tour, Architecture, Decisions, Contribute, or Benchmarks prose | The commit written on it: "checked against the repository at commit" at the end of Home's "Built in the open" section and in the meta lines of Tour and Contribute; "Prose checked against the repository at commit" in the Benchmarks meta line; "at commit" in the meta lines of Architecture and Decisions. Generated pages and blocks show `{{commit}}` and need no update. |
| `crates/sisuc/tests/run/simplify.sisu`, `site/programs/diagnostics/invite.sisu` or `invite.err`, or the expected output of any README tour snippet | The examples in `README.md`, which must stay identical to them |

If no row matches, report "no doc changes needed" and why. Do not edit to
show activity.

Never write to `docs/superpowers/`. It holds internal specs and plans, is
gitignored, and the docs do not link to it.

## 3. Verify before you write

- Every command and output in the docs comes from a run of the commit you
  document. Before a pull request, that is the branch's checkout. After a
  merge, make a worktree with `git worktree add $TMPDIR/sisu-main <merge-sha>`
  and set `LLVM_SYS_231_PREFIX` to an existing `.llvm/23`, because a new
  worktree has none. Build with `cargo build --workspace` and run that
  checkout's `target/debug/sisu`; a binary from another checkout may come
  from another branch. Never write output from memory or from the diff.
- Write the executables you compile to `$TMPDIR`, not the repository root.
  Keep source paths as the docs show them, because panic messages quote them.
- Probe each example, edge clause, and rule sentence you add or edit in `docs/reference/` or `docs/diagnostics/` as `CODING_STANDARDS.md` (Reviewing) says. Scan the whole page for sibling forms, such as `[None; length]` beside `[]`.
- When a change alters CLI pre-checks or execution order, grep `docs/` and `site/src/` for that command (`sisu run`, `sisu build`). Check every section that describes its order.
- Confirm each path, flag and function name in the code. Use CodeGraph when
  `.codegraph/` exists, otherwise grep.
- When you grep `docs/`, pass `--glob '!docs/superpowers/**'` to skip gitignored specs and plans.
- Link to a file that exists on `main` or that this change adds. Write a path
  that only another unmerged branch has as code, not as a link.
- Use the terms in `GLOSSARY.md` as spelled there, for example `tir` and
  poisoned value.
- A change that contradicts an ADR gets a new ADR that supersedes it. Do not
  edit the old ADR's decision.

## 4. Write

- If the `clarity` skill is available, use it in rewrite mode on each
  paragraph you add or rewrite.
- If `~/.agents/skills/technical-writing/SKILL.md` exists, read it before you
  write. When it disagrees with Sisu's rules or surrounding style (such as
  spaces for indentation and `clarity`), Sisu's rules apply.
- Match the surrounding text: short sentences, present tense, the same line
  width.
- Describe what the code does now. Status words such as "in progress" or
  "planned" belong only in the README milestone line and the roadmap.
- Keep the README short. A new capability is one bullet, not a section.
- The diagram: edit `docs/architecture/sisu-pipeline.json`, then regenerate
  both SVGs as "Updating the diagram" in `docs/architecture.md` describes.
  The SVGs hold no `cards` text, so an edit to cards alone is done once the
  JSON is.
  The `archify` skill ships the command-line tool at
  `~/.agents/skills/archify/bin/archify.mjs`. Chrome comes from Playwright's
  cache: `ARCHIFY_CHROME=$(printf '%s\n' ~/.cache/ms-playwright/chromium-*/chrome-linux64/chrome | tail -1)`.
  Run `finalize` and `export-svgs.mjs` with the sandbox off, because the
  sandbox blocks Chrome's sockets. Never edit the SVGs by hand. If you cannot
  run archify, update the JSON and report that the SVGs are stale.

## 5. Check

```console
$ prek run doc-links --files README.md CONTRIBUTING.md AGENTS.md GLOSSARY.md CODING_STANDARDS.md docs/*.md docs/adr/*.md docs/agents/*.md
$ for case in 17:crates/sisuc/tests/run/simplify.sisu 23:site/programs/diagnostics/invite.sisu; do awk -v k="${case%%:*}" '/^```/{n++;next} n==k' README.md | diff - "${case#*:}"; done
$ awk '/^```/{n++;next} n==25' README.md | tail -n +2 | diff - site/programs/diagnostics/invite.err
$ make site
$ prek run --files <each changed file>
```

`prek run doc-links --files <path>` runs `.agents/skills/update-docs/scripts/check_links.py` on the given files.

The two `awk` lines print nothing when the README's fixture-backed examples
match their files. The number before each path is its code block's position:
block `k` is `n==2k-1`. Fix the numbers if a code block is added or moved. Run
each other tour example in `README.md` with `sisu` when you touch it.

- Run every new shell command example in `docs/reference/*.md` verbatim under `/bin/sh`.

## 6. Report and commit

Report, in this order:

1. Each file you changed, with one line on why.
2. How you verified each new claim: the command you ran, or the code you read.
3. Each row from step 2 you checked and left alone, with the reason.
4. Anything still stale, such as SVGs you could not regenerate.

Before a pull request, commit the doc changes on its branch. After a merge,
put them on a new `docs/<topic>` branch, open a pull request, and remove the
worktree. Never merge it; the user reviews and merges.
