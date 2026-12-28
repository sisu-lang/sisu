"""Do the fixed steps of one review round, so that a caller does not type them by hand.

prepare fetches origin, builds needed ends of a diff, writes the brief, writes
agy-settings.json and records the checkout. verify records the checkout again, compares the
records and checks that each report exists. A reviewer that wrote in the repository, or a report
that is not there, makes verify fail.
save-report copies the final reply of a subagent reviewer from its transcript to its report file,
word for word. rulings checks that each finding of each report has a ruling, and counts them.
record only records the checkout, for a review that has no target to prepare, such as a
cross-check. stats counts the rounds, the rulings and the retro classes of kept runs.

Run this file from any checkout. It runs origin/main's build_sisu.sh and diff_brief.py, so a
branch that started before a change to the criteria gets the current ones.

Prepare: python3 review_round.py prepare REPO RUN TARGET [--round N] [--old-main]
    [--axis all|spec] [--pr-body FILE] [OPTION]...

Verify: python3 review_round.py verify REPO RUN --report STEM [--report STEM]... [--round N]

Save a report: python3 review_round.py save-report RUN STEM --agent ID [--round N]
    or: python3 review_round.py save-report --agent ID --out FILE

Check the rulings: python3 review_round.py rulings RUN --report STEM [--report STEM]... [--round N]

Record only: python3 review_round.py record REPO RUN [--round N]

Launch an agy reviewer: python3 review_round.py run-agy REPO RUN --model MODEL --stem STEM
    [--round N]

Count kept runs: python3 review_round.py stats RUN...

REPO is the root of the checkout that holds the target. A worktree is fine.
RUN is the run directory.
TARGET is BASE..HEAD for a diff, or the path of a spec or a plan with --kind spec|plan.
STEM is the first part of the name of a report, such as sol or opus: the report of round 1 is
sol.md and the report of round 2 is sol-2.md. A finding of a report starts with "### <n>.", and
its ruling in rulings-<N>.md starts with "<STEM> <n>: <ruling>". The file stem of the report,
such as "sol-2 1:" in rulings-2.md, is the same finding. A report's path, such as RUN/sol-2.md, is
accepted in place of its STEM.

Each file name follows the round: round 1 writes brief.md and tree-1.txt, round 2 writes brief-2.md
and tree-2.txt. RUN/focus.md (focus-N.md in a later round) goes in when it exists. A later round
also takes rulings-<N-1>.md, which must exist, and each report in RUN: each Markdown file that is
not a brief, a focus, a rulings file, a copy of the target, retro.md or
the copy of CODING_STANDARDS.md.
Each other OPTION goes to diff_brief.py as it is, such as --doc, --mutation-log, --coverage and
--memory-safety-log.

prepare stops before it builds when a diff starts on main but origin/main is not an ancestor of
its head: main moved, so the diff is not what will merge. --old-main lets the diff of one task
through, such as task 1 of a branch, whose base is where the branch left main.

--pr-body FILE goes to diff_brief.py as one more --doc. prepare first checks each of its lines with
origin/main's scripts/text_limits.py, and stops when a line breaks a limit.

prepare also stops when a diff makes an "in N [kind] fields" count of docs/register.md larger.
The Focus or the pull request body must name the row, such as check::Body or generate::Gen. A
diff that grows a debt row names the row (docs/register.md, How to use it).

verify also fails on a report whose first line does not start with "Model:".

verify names the commits when HEAD is the only thing that changed. It still fails, because a
reviewer can commit too: go on only when you made each of those commits.

ID is the agent ID that the Agent tool returned. save-report finds agent-ID.jsonl under
~/.claude/projects, or under --transcripts DIR. It reads the last SubagentHandback message of the
agent, or else its last text. --out FILE writes the reply to FILE in place of RUN/<STEM>.md. Use it
for a reply that is not the report of a review round, such as a test-list review.

stats reads each RUN as a kept run of .scratch/reviews/. It counts the runs by their last brief,
the runs with no rulings file, and the rulings by round and severity. It also counts the rulings
of each reviewer, the Origin of each blocking finding after round 1, and the classes of retro.md.
A retro.md line is "<report> <n>: <class>: <the check that could have caught it>", where <report>
is the file stem of the report, such as sol or opus-2. A class counts without case.
"""

import argparse
import json
import os
import re
import subprocess
import sys
from collections import Counter, defaultdict
from enum import StrEnum
from pathlib import Path

SCRIPTS = ".agents/skills/review-sisu/scripts"
REGISTER = "docs/register.md"
# A debt row with a field count: its problem text, its count, then its Where cell.
FIELD_ROW = re.compile(
    r"^\|([^|]* in (\d+)(?:\s+`?\w+`?)? fields[^|]*)\|\s*([^|\n]+?)\s*\|", re.MULTILINE
)
# Backticked Rust module or type paths inside a register Where cell.
WHERE_PATH = re.compile(r"`([A-Za-z_]\w*(?:::[A-Za-z_]\w*)+)`")
# Struct names in a field-count row: prefer "in N [kind] fields of `Name`" over a leading name.
ROW_FIELDS_OF = re.compile(r"\bin\s+\d+(?:\s+`?\w+`?)?\s+fields\s+of\s+`([A-Z]\w*)`")
ROW_LEADING_STRUCT = re.compile(r"^\s*`([A-Z]\w*)`")
# The Markdown files of a run directory that are not reports, by the stem of their name.
NOT_REPORTS = {
    "brief",
    "spec-brief",
    "focus",
    "rulings",
    "target",
    "retro",
    "CODING_STANDARDS",
}
# A finding of a report: its number, then its text up to the next finding.
FINDING = re.compile(r"^### (\d+)\.(.*?)(?=^### |\Z)", re.MULTILINE | re.DOTALL)
# A full SHA-1 or SHA-256 commit directory name under RUN/bin/.
FULL_SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
# `origin/main` immediately paired with a commit SHA, excluding `..` / `...` ranges.
ORIGIN_MAIN_SHA = re.compile(
    r"\borigin/main`?(?:\s*(?:@\s*|\(\s*|`\s*|:\s*)|\s+)`?([0-9a-fA-F]{7,40})\b"
)
# `BASE=<sha>` in PR body prose or commands.
BASE_SHA = re.compile(r"\bBASE=([0-9a-fA-F]{7,40})\b")
# User skill roots that agy reviewers read when following AGENTS.md or system skill lists.
USER_SKILL_ROOTS = (
    ".agents/skills",
    ".claude/skills",
    ".gemini/config/skills",
    ".gemini/config/plugins",
)


class BuildTier(StrEnum):
    """Which ends of a diff `prepare` builds `sisu` for."""

    BOTH = "both"
    HEAD = "head"
    NONE = "none"


BOTH_FILES = ("Cargo.toml", "Cargo.lock", "build.rs", "rust-toolchain.toml")
BOTH_DIRS = ("crates/", ".cargo/", "docs/diagnostics/")
HEAD_DIRS = ("docs/", "site/")
BUILD_NOTES = {
    BuildTier.HEAD: "The compiler sources did not change, so use the head sisu as the base too.",
    BuildTier.NONE: (
        "Prepare built no sisu binary: the diff changes no compiler, Cargo, toolchain, doc, "
        "site, or .sisu file."
    ),
}


def git(repo: Path, *args: str) -> bytes:
    """Run git in REPO and return its output."""
    return subprocess.run(["git", "-C", repo, *args], check=True, capture_output=True).stdout


def script(repo: Path, name: str) -> bytes:
    """Return origin/main's copy of a script of this skill."""
    return git(repo, "show", f"origin/main:{SCRIPTS}/{name}")


def show(repo: Path, rev: str, path: str) -> str:
    """Return PATH at the commit REV, or an empty string when REV has no such file."""
    args = ["git", "-C", repo, "show", f"{rev}:{path}"]
    result = subprocess.run(args, check=False, capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else ""


def is_ancestor(repo: Path, a: str, b: str) -> bool:
    """Tell whether the commit A is an ancestor of the commit B. Stop when git cannot tell."""
    args = ["git", "-C", repo, "merge-base", "--is-ancestor", a, b]
    result = subprocess.run(args, check=False, capture_output=True, text=True)
    if result.returncode not in {0, 1}:
        raise SystemExit(f"review_round: {result.stderr.strip()}")
    return result.returncode == 0


def diff_ends(target: str) -> tuple[str, str] | None:
    """Return the base and the head of a diff TARGET, or None for the path of a spec or a plan."""
    if ".." in target and not Path(target).exists():
        base, head = target.split("..", 1)
        return base, head
    return None


def unnumbered(name: str) -> str:
    """Return a file stem without its round number: sol-2 gives sol."""
    return re.sub(r"-\d+$", "", name)


def stem_of(value: str, run: Path, round_number: int) -> str:
    """Return the STEM of `value`: a stem as it is, or the stem of a path such as RUN/sol.md.

    A path must name the report of RUN for this round, or the script stops. For a later round, a
    stem that ends in -<round> drops that suffix, matching read_rulings.
    """
    if not value.endswith(".md"):
        suffix = f"-{round_number}" if round_number > 1 else ""
        return value.removesuffix(suffix)
    path = Path(value)
    stem = unnumbered(path.stem)
    if path.name != numbered(stem, round_number) or (
        path.parent != Path() and path.parent.resolve() != run.resolve()
    ):
        raise SystemExit(
            f"review_round: {value} is not the report of round {round_number} in {run}"
        )
    return stem


def numbered(stem: str, round_number: int) -> str:
    """Return a Markdown file name: only a later round has a number in it."""
    return f"{stem}.md" if round_number == 1 else f"{stem}-{round_number}.md"


def record(repo: Path, path: Path) -> None:
    """Write the head, the status and the uncommitted diff of the checkout to PATH."""
    path.write_bytes(
        git(repo, "rev-parse", "HEAD")
        + git(repo, "status", "--porcelain", "--untracked-files=all")
        + git(repo, "diff", "HEAD")
    )


def round_options(run: Path, round_number: int) -> list[str]:
    """Return the options of diff_brief.py that the files in RUN decide."""
    options = ["--round", str(round_number)]
    focus = run / numbered("focus", round_number)
    if focus.exists():
        options += ["--focus", str(focus)]
    if round_number > 1:
        rulings = run / f"rulings-{round_number - 1}.md"
        if not rulings.exists():
            raise SystemExit(f"review_round: {rulings} does not exist")
        options += ["--rulings", str(rulings)]
        for report in sorted(run.glob("*.md")):
            if unnumbered(report.stem) not in NOT_REPORTS:
                options += ["--prior", str(report)]
    return options


def check_main(repo: Path, target: str) -> None:
    """Stop when a diff starts on main but origin/main is not an ancestor of its head."""
    ends = diff_ends(target)
    if ends is None:
        return
    base, head = ends
    main = "origin/main"
    if is_ancestor(repo, base, main) and not is_ancestor(repo, main, head):
        raise SystemExit(
            f"review_round: {main} is not an ancestor of {head}: main moved, so the diff is not"
            " what will merge. Bring main in first (final-diff.md, step 1), or pass --old-main"
            " for the diff of one task or a range that main has passed."
        )


def _row_label_and_names(problem: str, where: str) -> tuple[str, tuple[str, ...]]:
    """Return `(owner_path, accepted_names)` for a register field-count row."""
    paths = WHERE_PATH.findall(where)
    if paths:
        owner = paths[-1]
        match = ROW_FIELDS_OF.search(problem) or ROW_LEADING_STRUCT.search(problem)
        if match:
            struct_name = match.group(1)
            for path in paths:
                if path.rsplit("::", 1)[-1] == struct_name:
                    owner = path
                    break
        return owner, (owner, where)
    cleaned = where.strip("`").strip()
    return cleaned, (cleaned, where)


def _field_rows(register: str) -> dict[str, tuple[int, tuple[str, ...]]]:
    """Return `{owner_path: (count, accepted_names)}` for each field-count row."""
    rows: dict[str, tuple[int, tuple[str, ...]]] = {}
    for problem, count, where in FIELD_ROW.findall(register):
        label, names = _row_label_and_names(problem, where)
        rows[label] = (int(count), names)
    return rows


def field_counts(register: str) -> dict[str, int]:
    """Return the count of each "in N [kind] fields" row of the register, by its owner item."""
    return {place: count for place, (count, _) in _field_rows(register).items()}


def check_debt(repo: Path, run: Path, target: str, round_number: int, body: Path | None) -> None:
    """Stop when a diff grows a field count of the register, and no Focus or body names the row."""
    ends = diff_ends(target)
    if ends is None:
        return
    base, head = ends
    named = "".join(
        path.read_text(encoding="utf-8")
        for path in (run / numbered("focus", round_number), body)
        if path is not None and path.exists()
    )
    before = field_counts(show(repo, base, REGISTER))
    for place, (count, accepted) in _field_rows(show(repo, head, REGISTER)).items():
        old = before.get(place)
        if old is not None and count > old and not any(name in named for name in accepted):
            raise SystemExit(
                f"review_round: the diff grows the `{place}` row of {REGISTER} from {old} to"
                f" {count} fields. Name the row and the reason in the Focus or the pull request"
                f" body ({REGISTER}, How to use it)."
            )


def _is_commit(repo: Path, token: str) -> bool:
    """Tell whether TOKEN resolves to a commit in REPO."""
    return (
        subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "--verify", "--quiet", f"{token}^{{commit}}"],
            capture_output=True,
            check=False,
        ).returncode
        == 0
    )


def _check_body_refs(repo: Path, body: Path) -> None:
    """Stop when BODY pins `origin/main` or `BASE=` to an `origin/main` commit SHA."""
    edge_cases = ".agents/skills/review-sisu/edge-cases.md"
    for lineno, line in enumerate(body.read_text(encoding="utf-8").splitlines(), 1):
        for match in ORIGIN_MAIN_SHA.finditer(line):
            sha = match.group(1)
            if any(ch.isdigit() for ch in sha) or _is_commit(repo, sha):
                raise SystemExit(
                    f"review_round: {body}:{lineno}: do not pair origin/main with commit SHA "
                    f"{sha}; see {edge_cases}"
                )
        for match in BASE_SHA.finditer(line):
            sha = match.group(1)
            result = subprocess.run(
                ["git", "-C", str(repo), "merge-base", "--is-ancestor", sha, "origin/main"],
                capture_output=True,
                check=False,
            )
            if result.returncode == 0:
                raise SystemExit(
                    f"review_round: {body}:{lineno}: BASE={sha} is an ancestor of origin/main; "
                    f"use BASE=origin/main (see {edge_cases})"
                )


def check_body(repo: Path, body: Path | None) -> list[str]:
    """Stop when a line of the pull request body breaks a text limit or pins origin/main.

    Return the options that give the body to diff_brief.py.
    """
    if body is None:
        return []
    # text_limits.py reads prose by the file name, so another name would pass with no check.
    if body.suffix != ".md":
        raise SystemExit(f"review_round: {body}: the pull request body must be a .md file")
    result = subprocess.run(
        ["python3", "-", "--whole", str(body)],
        input=git(repo, "show", "origin/main:scripts/text_limits.py"),
        check=False,
        capture_output=True,
    )
    if result.returncode != 0:
        found = (result.stdout + result.stderr).decode()
        raise SystemExit(f"review_round: correct the pull request body:\n{found}")
    _check_body_refs(repo, body)
    return ["--doc", str(body)]


def write_agy_settings(repo: Path, run: Path) -> None:
    """Write RUN/agy-settings.json for sandboxed agy runs using the briefs and built binaries."""
    common = Path(
        git(repo, "rev-parse", "--path-format=absolute", "--git-common-dir").decode().strip()
    )
    main_checkout = common.parent.resolve()
    repo_abs = repo.resolve()
    extra_roots: list[Path] = [] if repo_abs.is_relative_to(main_checkout) else [repo_abs]
    run_abs = run.resolve()
    read_dirs: list[str] = [str(main_checkout), *(str(root) for root in extra_roots)]
    home = Path.home()
    for candidate in (run_abs, *(home / rel for rel in USER_SKILL_ROOTS)):
        if candidate != run_abs and not candidate.is_dir():
            continue
        directory = str(candidate.resolve())
        if directory not in read_dirs:
            read_dirs.append(directory)
    brief_paths = [
        *by_round(run_abs, "brief"),
        *by_round(run_abs, "spec-brief"),
    ]
    for path, _ in sorted(brief_paths, key=lambda item: (item[1], item[0].name)):
        for match in re.findall(r"`(/[^`\n]+/SKILL\.md)`", path.read_text(encoding="utf-8")):
            directory = str(Path(match).parent)
            if directory not in read_dirs:
                read_dirs.append(directory)
    bins = sorted(
        exe.resolve()
        for exe in (run_abs / "bin").glob("*/sisu")
        if FULL_SHA.fullmatch(exe.parent.name)
    )
    settings = {
        "agentMode": "",
        "toolPermission": "request-review",
        "permissions": {
            "allow": [
                *(f"read_file({directory})" for directory in read_dirs),
                f"write_file({run_abs})",
                "command(git -C)",
                "command(rg)",
                "command(ls)",
                "command(cat)",
                "command(head)",
                "command(sed -n)",
                "command(python3)",
                "command(rtk git -C)",
                "command(rtk rg)",
                "command(rtk ls)",
                "command(rtk read)",
                *(f"command({exe})" for exe in bins),
                "mcp(GitHits/*)",
            ],
            "deny": [
                f"write_file({main_checkout})",
                *(f"write_file({root})" for root in extra_roots),
            ],
        },
    }
    (run_abs / "agy-settings.json").write_text(
        json.dumps(settings, indent=2) + "\n", encoding="utf-8"
    )


def build_tier(repo: Path, base: str, head: str) -> BuildTier:
    """Return which ends of base..head need a `sisu` build: BOTH, HEAD, or NONE."""
    changed = (
        git(
            repo,
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-renames",
            "--name-only",
            base,
            head,
            "--",
        )
        .decode(errors="replace")
        .splitlines()
    )
    if any(
        path.startswith(BOTH_DIRS)
        or path in BOTH_FILES
        or path.endswith(tuple(f"/{name}" for name in BOTH_FILES))
        for path in changed
    ):
        return BuildTier.BOTH
    if any(path.startswith(HEAD_DIRS) or path.endswith(".sisu") for path in changed):
        return BuildTier.HEAD
    return BuildTier.NONE


def prepare(args: argparse.Namespace, extra: list[str]) -> None:
    """Build needed ends of a diff, write the brief and agy settings, and record the checkout."""
    repo, run, target, round_number, axis = (
        args.repo,
        args.run,
        args.target,
        args.round,
        args.axis,
    )
    build_args: list[str] = []
    if axis == "all" and (ends := diff_ends(target)):
        base, head = ends
        tier = build_tier(repo, base, head)
        if tier != BuildTier.NONE:
            commits = [base, head] if tier == BuildTier.BOTH else [head]
            subprocess.run(
                ["bash", "-s", "--", repo, run, *commits],
                input=script(repo, "build_sisu.sh"),
                check=True,
            )
        if tier == BuildTier.HEAD and round_number > 1:
            note = (
                "The compiler sources did not change in this round, so the head sisu matches this "
                "round's base."
            )
        else:
            note = BUILD_NOTES.get(tier)
        if note:
            build_args = ["--build-note", note]
    brief_stem = "spec-brief" if axis == "spec" else "brief"
    axis_args = ["--axis", axis] if axis != "all" else []
    brief = run / numbered(brief_stem, round_number)
    subprocess.run(
        [
            "python3",
            "-",
            repo,
            target,
            brief,
            *round_options(run, round_number),
            *axis_args,
            *build_args,
            *extra,
        ],
        input=script(repo, "diff_brief.py"),
        check=True,
    )
    write_agy_settings(repo, run)
    record(repo, run / f"tree-{round_number}.txt")
    print(brief)


def verify(repo: Path, run: Path, round_number: int, reports: list[str]) -> int:
    """Return 1 when the checkout differs from the record of prepare or a report is missing."""
    before = run / f"tree-{round_number}.txt"
    after = run / f"tree-{round_number}-after.txt"
    if not before.exists():
        raise SystemExit(f"review_round: {before} does not exist: run prepare first")
    record(repo, after)
    paths = [run / numbered(stem, round_number) for stem in reports]
    missing = [path for path in paths if not (path.is_file() and path.stat().st_size > 0)]
    for path in missing:
        print(f"review_round: no report: {path}")
    for path in paths:
        if path not in missing and not path.read_text(encoding="utf-8").startswith("Model:"):
            print(f"review_round: no Model line: {path}")
            missing.append(path)
    old_head, old_tree = before.read_bytes().split(b"\n", 1)
    new_head, new_tree = after.read_bytes().split(b"\n", 1)
    if old_tree != new_tree:
        print(f"review_round: a reviewer changed the checkout: compare {before} and {after}")
        return 1
    if old_head != new_head:
        commits = git(
            repo, "log", "--format=%h %an %s", f"{old_head.decode()}..{new_head.decode()}"
        )
        print(
            f"review_round: only HEAD moved after prepare; the work tree is the same. The new"
            f" commits:\n{commits.decode()}review_round: when you made each of them, no reviewer"
            " changed the checkout"
        )
        return 1
    print("review_round: the checkout did not change")
    return 1 if missing else 0


def read_rulings(path: Path, round_number: int) -> dict[str, str]:
    """Return the ruling of each finding in the rulings file PATH, such as {"sol 1": "Accept"}.

    A finding can name its report by the file stem of round ROUND_NUMBER, such as "sol-2 1" in
    round 2. It counts as the finding of its STEM, "sol 1".
    """
    lines = path.read_text(encoding="utf-8") if path.exists() else ""
    suffix = f"-{round_number}" if round_number > 1 else ""
    # The ruling ends at the next colon; "Defer to <where>" with a <where> counts as Defer.
    return {
        f"{stem.removesuffix(suffix)} {n}": (
            "Defer" if ruling.startswith("Defer to ") and ruling[9:].strip() else ruling
        )
        for stem, n, ruling in re.findall(r"^(\S+) (\d+): ([^:\n]+)", lines, flags=re.MULTILINE)
    }


def rulings(run: Path, round_number: int, reports: list[str]) -> int:
    """Return 1 when a finding of a report has no ruling. Print the rulings of each reviewer."""
    ruled = read_rulings(run / f"rulings-{round_number}.md", round_number)
    status = 0
    for stem in reports:
        report = (run / numbered(stem, round_number)).read_text(encoding="utf-8")
        found = re.findall(r"^### (\d+)\.", report, flags=re.MULTILINE)
        counts: dict[str, int] = {}
        for n in found:
            ruling = ruled.get(f"{stem} {n}")
            if ruling is None:
                print(f"review_round: no ruling: {stem} {n}")
                status = 1
            elif ruling not in ("Accept", "Reject", "Defer"):
                print(
                    f"review_round: not Accept, Reject or Defer: {stem} {n}: {ruling}; write"
                    f' "{stem} {n}: Accept: <reason>", "Reject: <reason>"'
                    ' or "Defer to <where>: <reason>"'
                )
                status = 1
            else:
                counts[ruling] = counts.get(ruling, 0) + 1
        summary = ", ".join(f"{count} {ruling}" for ruling, count in counts.items())
        print(f"{stem}: {len(found)} findings: {summary or 'none'}")
    return status


def field(block: str, name: str) -> str:
    """Return the first word of the line "<NAME>: <value>" of a finding in lower case, or "none"."""
    match = re.search(rf"^{name}: *[^\w\n]*(\w+)", block, flags=re.MULTILINE)
    return match.group(1).lower() if match else "none"


def tally(counts: Counter[str]) -> str:
    """Return COUNTS as "key: count" pairs, largest first, then by key."""
    pairs = sorted(counts.items(), key=lambda pair: (-pair[1], pair[0]))
    return ", ".join(f"{key}: {count}" for key, count in pairs) or "none"


def by_round(run: Path, name: str) -> list[tuple[Path, int]]:
    """Return each file NAME.md or NAME-<round>.md of RUN with its round. NAME.md is round 1."""
    found = [(p, re.fullmatch(rf"{name}(?:-(\d+))?", p.stem)) for p in run.glob(f"{name}*.md")]
    return [(path, int(m.group(1) or 1)) for path, m in found if m]


def retro_classes(run: Path) -> list[str]:
    """Return the class of each line of RUN/retro.md, in lower case."""
    retro = run / "retro.md"
    text = retro.read_text(encoding="utf-8") if retro.exists() else ""
    found = re.findall(r"^\S+ \d+: ([^:\n]+):", text, flags=re.MULTILINE)
    return [c.strip().lower() for c in found]


def briefed(runs: list[Path]) -> list[tuple[Path, int]]:
    """Return each run of RUNS that has a brief, with the round of its last brief.

    A directory without its own brief expands to its immediate briefed child directories. Stop on a
    RUN that is not a directory, and when no RUN has a brief.
    """
    found: list[tuple[Path, int]] = []
    for run in runs:
        if not run.is_dir():
            raise SystemExit(f"review_round: {run} is not a directory")
        briefs = by_round(run, "brief")
        if briefs:
            found.append((run, max(n for _, n in briefs)))
            continue
        for child in sorted(run.iterdir()):
            child_briefs = by_round(child, "brief")
            if child_briefs:
                found.append((child, max(n for _, n in child_briefs)))
    if not found:
        raise SystemExit("review_round: no RUN has a brief")
    return found


def stats(runs: list[Path]) -> int:
    """Print the rounds, the rulings and the retro classes of the kept runs RUNS."""
    rounds: Counter[int] = Counter()
    stages: defaultdict[str, Counter[str]] = defaultdict(Counter)
    seats: defaultdict[str, Counter[str]] = defaultdict(Counter)
    origins: Counter[str] = Counter()
    classes: Counter[str] = Counter()
    unruled = 0
    for run, last_round in briefed(runs):
        rounds[last_round] += 1
        ruled = by_round(run, "rulings")
        unruled += not ruled
        for path, round_number in ruled:
            findings: dict[str, dict[str, str]] = {}
            for finding, note in read_rulings(path, round_number).items():
                stem, number = finding.split(" ")
                # Older rulings carry a note after the word, such as "Accept (same as sol 2)".
                word = re.match(r"Accept|Reject|Defer|Ask", note)
                ruling = word.group() if word else "other"
                if stem not in findings:
                    report = run / numbered(stem, round_number)
                    text = report.read_text(encoding="utf-8") if report.exists() else ""
                    findings[stem] = dict(FINDING.findall(text))
                block = findings[stem].get(number, "")
                severity = field(block, "Severity")
                stage = "round 1" if round_number == 1 else "later rounds"
                stages[f"{stage}, {severity}"][ruling] += 1
                seats[stem][ruling] += 1
                if round_number > 1 and severity == "blocking":
                    origins[field(block, "Origin")] += 1
        classes.update(retro_classes(run))
    last = ", ".join(f"{n}: {rounds[n]}" for n in sorted(rounds))
    print(f"runs: {rounds.total()}; last brief: {last}")
    print(f"runs with no rulings file: {unruled}")
    for stage, counts in sorted(stages.items()):
        print(f"{stage}: {counts.total()}: {tally(counts)}")
    for stem, counts in sorted(seats.items()):
        print(f"reviewer {stem}: {counts.total()}: {tally(counts)}")
    print(f"origin of blocking findings after round 1: {tally(origins)}")
    print(f"retro classes: {tally(classes)}")
    return 0


def handback(transcript: Path) -> str:
    """Return the last SubagentHandback message of a subagent transcript.

    Without one, return the text of the last assistant entry when that entry ends with text: an
    agent that stopped during its work gives no reply. Each JSON line ends at a newline only,
    because a reply can hold U+2028 or U+0085 as they are.
    """
    message, last = "", None
    for line in transcript.read_text(encoding="utf-8").split("\n"):
        if not line.strip():
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError:
            raise SystemExit(f"review_round: {transcript} holds a line that is not JSON") from None
        content = entry.get("message", {}).get("content")
        if entry.get("type") != "assistant" or not isinstance(content, list) or not content:
            continue
        last = content[-1]
        for block in content:
            if block.get("type") == "tool_use" and block.get("name") == "SubagentHandback":
                message = block.get("input", {}).get("message", "")
    if message or last is None or last.get("type") != "text":
        return message
    return last.get("text", "")


def save_report(report: Path, agent: str, transcripts: Path) -> int:
    """Write the final reply of the agent AGENT to the file REPORT, word for word."""
    name = f"agent-{agent.removeprefix('agent-')}.jsonl"
    found = sorted(transcripts.glob(f"*/*/subagents/{name}"))
    if len(found) != 1:
        print(f"review_round: {len(found)} transcripts named {name} under {transcripts}")
        return 1
    reply = handback(found[0])
    if not reply.strip():
        print(f"review_round: {found[0]} holds no final reply")
        return 1
    report.write_text(reply if reply.endswith("\n") else reply + "\n", encoding="utf-8")
    print(report)
    return 0


def agy_prompt(repo: Path, brief: Path, scratch: Path, settings: Path) -> str:
    """Return the sandbox prompt for an outside agy reviewer."""
    return (
        f"Read {brief} and follow it. Your scratch directory is {scratch}. "
        f"Run only the commands that {settings} allows, each in its own call, "
        f"as git -C {repo} ... for git. Use no pipe, no redirection and no $(...). "
        "A command that the settings do not allow ends your run with no report. "
        "Name each check that you could not run under Unverified. "
        "Use rg and rg --files, not grep or find. "
        f"To export a commit, run git -C {repo} archive -o {scratch}/<sha>.tar <sha>, "
        f"then python3 -m tarfile -e {scratch}/<sha>.tar <dir>. "
        "Do not run cargo or make, also not through python3. "
        "Your final reply is the whole report."
    )


def run_agy(args: argparse.Namespace) -> int:
    """Launch an outside agy reviewer in its sandbox and write its stripped report."""
    repo_abs = args.repo.resolve()
    run_abs = args.run.resolve()
    brief_stem = "spec-brief" if args.axis == "spec" else "brief"
    brief = run_abs / numbered(brief_stem, args.round)
    settings = run_abs / "agy-settings.json"
    for required in (brief, settings):
        if not required.exists():
            raise SystemExit(f"review_round: {required} not found; run prepare first")
    clean_stem = stem_of(args.stem, run_abs, args.round)
    report = run_abs / numbered(clean_stem, args.round)
    log_stem = clean_stem if args.round == 1 else f"{clean_stem}-{args.round}"
    agy_log = run_abs / f"{log_stem}-agy.log"
    cli_log = run_abs / f"{log_stem}-cli.log"
    scratch = run_abs / "outside-scratch"
    scratch.mkdir(parents=True, exist_ok=True)
    command = [
        "agy",
        "-p",
        agy_prompt(repo_abs, brief, scratch, settings),
        "--settings",
        str(settings),
        "--sandbox",
        "--model",
        args.model,
        "--log-file",
        str(agy_log),
    ]
    env = {**os.environ, "PAGER": "cat"}
    try:
        with report.open("wb") as out_file, cli_log.open("wb") as err_file:
            result = subprocess.run(
                command,
                cwd=run_abs,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=out_file,
                stderr=err_file,
                check=False,
            )
    except FileNotFoundError:
        report.unlink(missing_ok=True)
        raise SystemExit("review_round: agy not found on PATH") from None
    lines = report.read_text(encoding="utf-8", errors="replace").splitlines(keepends=True)
    start = next((i for i, line in enumerate(lines) if line.startswith("Model:")), None)
    if result.returncode != 0 or start is None:
        report.unlink(missing_ok=True)
        detail = " with no report" if start is None else ""
        print(
            f"review_round: agy exited {result.returncode}{detail} (log: {cli_log})",
            file=sys.stderr,
        )
        log_text = cli_log.read_text(encoding="utf-8", errors="replace")
        if log_text:
            sys.stderr.write(log_text if log_text.endswith("\n") else log_text + "\n")
        return 1
    report.write_text("".join(lines[start:]), encoding="utf-8")
    print(report)
    return 0


def stems(args: argparse.Namespace) -> list[str]:
    """Return the STEM of each --report value of the command line."""
    return [stem_of(r, args.run, args.round) for r in args.report]


def save_path(parser: argparse.ArgumentParser, args: argparse.Namespace) -> Path:
    """Return the file that save-report writes: --out FILE, or the report of STEM in RUN."""
    if args.out is not None:
        if args.run is not None:
            parser.error("give RUN STEM or --out FILE, not both")
        return args.out
    if args.stem is None:
        parser.error("give RUN STEM or --out FILE")
    return args.run / numbered(stem_of(args.stem, args.run, args.round), args.round)


def build_parser() -> argparse.ArgumentParser:
    """Build the command-line parser for review_round subcommands."""
    parser = argparse.ArgumentParser(description="Do the fixed steps of one review round.")
    commands = parser.add_subparsers(dest="command", required=True)
    prepare_parser = commands.add_parser("prepare")
    verify_parser = commands.add_parser("verify")
    save_parser = commands.add_parser("save-report")
    rulings_parser = commands.add_parser("rulings")
    record_parser = commands.add_parser("record")
    run_agy_parser = commands.add_parser("run-agy")
    stats_parser = commands.add_parser("stats")
    stats_parser.add_argument("runs", type=Path, nargs="+", metavar="RUN")
    rulings_parser.add_argument("run", type=Path)
    rulings_parser.add_argument("--report", action="append", required=True, metavar="STEM")
    for command in (prepare_parser, verify_parser, record_parser, run_agy_parser):
        command.add_argument("repo", type=Path)
        command.add_argument("run", type=Path)
    prepare_parser.add_argument("target")
    prepare_parser.add_argument("--old-main", action="store_true")
    prepare_parser.add_argument("--axis", choices=("all", "spec"), default="all")
    prepare_parser.add_argument("--pr-body", type=Path, metavar="FILE")
    verify_parser.add_argument("--report", action="append", required=True, metavar="STEM")
    run_agy_parser.add_argument("--model", required=True)
    run_agy_parser.add_argument("--stem", required=True, metavar="STEM")
    run_agy_parser.add_argument("--axis", choices=("all", "spec"), default="all")
    save_parser.add_argument("run", type=Path, nargs="?")
    save_parser.add_argument("stem", nargs="?")
    save_parser.add_argument("--out", type=Path, metavar="FILE")
    save_parser.add_argument("--agent", required=True, metavar="ID")
    save_parser.add_argument(
        "--transcripts", type=Path, default=Path.home() / ".claude" / "projects"
    )
    for command in (
        prepare_parser,
        verify_parser,
        save_parser,
        rulings_parser,
        record_parser,
        run_agy_parser,
    ):
        command.add_argument("--round", type=int, default=1)
    return parser


def run_record(args: argparse.Namespace) -> int:
    """Record the checkout state for a round without preparing a brief."""
    record(args.repo, args.run / f"tree-{args.round}.txt")
    return 0


def main() -> int:
    """Run the action that the command line names."""
    parser = build_parser()
    args, extra = parser.parse_known_args()
    if args.command != "prepare" and extra:
        parser.error(f"unrecognized arguments: {' '.join(extra)}")
    if args.command == "prepare":
        # parse_known_args would take the value of an option before TARGET as the target.
        if args.target != sys.argv[4]:
            parser.error("write TARGET just after RUN, before each option")
        return run_prepare(args, extra)
    handlers = {
        "stats": lambda: stats(args.runs),
        "verify": lambda: verify(args.repo, args.run, args.round, stems(args)),
        "rulings": lambda: rulings(args.run, args.round, stems(args)),
        "record": lambda: run_record(args),
        "run-agy": lambda: run_agy(args),
        "save-report": lambda: save_report(save_path(parser, args), args.agent, args.transcripts),
    }
    return handlers[args.command]()


def run_prepare(args: argparse.Namespace, extra: list[str]) -> int:
    """Check main, the pull request body and the debt rows, then prepare the round."""
    git(args.repo, "fetch", "origin")
    if not args.old_main:
        check_main(args.repo, args.target)
    extra += check_body(args.repo, args.pr_body)
    check_debt(args.repo, args.run, args.target, args.round, args.pr_body)
    prepare(args, extra)
    return 0


if __name__ == "__main__":
    sys.exit(main())
