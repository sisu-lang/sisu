"""Write a reviewer's brief from origin/main's brief.md.

The script fills every slot above "# Report", keeps the sections for the target's kind and drops
the others. It fails, writing nothing, when a slot above "# Report" is left unfilled, so a
template change cannot slip past it. A git command that fails stops the script with its error, so
a failure cannot read as an empty result.

Usage: python3 diff_brief.py REPO TARGET OUT [--kind spec|plan|diff] [--axis all|spec]
           [--doc PATH]... [--focus FILE] [--mutation-log LOG]... [--coverage FILE]
           [--build-note TEXT] [--round N --prior REPORT... --rulings FILE].
  REPO     the repository root that holds the target (a worktree is fine)
  TARGET   for a diff, BASE..HEAD, written into the brief as full SHAs so that a later commit or
           fetch cannot move it; for a spec or a plan, its path, copied to target-<round>.md next
           to OUT, because these documents are not committed and change between rounds
  --kind   diff by default
  --doc    a spec or plan the reviewer reads with the target; repeat for each
REPO and each --doc are written as absolute paths: the reviewer runs in REPO, and a doc under
the main checkout's gitignored docs/superpowers/ is not in a worktree.
  --focus  a file whose text goes under "# Focus"; without it, Focus is "none"
  --mutation-log  the log of `make mutation-test LOG=...` for the diff; repeat for each log, such as
           one for each part of a large diff. Focus has one line for each log, with its absolute
           path, so the reviewer checks its summary line. Fails when a file does not exist, or
           when the summary line of a log names a commit outside the range. A log measured
           at an earlier commit of the range is accepted, and Focus lists the commits after it,
           because later commits (such as a fix round's) are not mutated. A log
           measured before a rebase is accepted when a commit of the range has the same
           `git patch-id` as the measured commit; Focus names both. With --round above 1,
           a log measured at the range's base or before it is accepted as an earlier round's
           log, and Focus says so.
  --coverage  the output of `make coverage` for the diff; Focus names it. Fails when the file does
           not exist or its last `coverage:` line names a commit outside the range. Fails when
           the run measured uncommitted changes or saw HEAD change. Coverage of an earlier commit
           inside the range passes when later commits touch no coverage-relevant files.
           Those files include Rust, Cargo, runtime, diagnostic docs, benchmarks, and tests.
           Focus lists the non-Rust commits after it. Also fails on an uncovered changed region or
           missed changed branch unless --focus names its path:line.
  --memory-safety-log  the output of `make memory-safety` for the diff; Focus names it with its
           result. Fails as --coverage does, but a log of an earlier commit of the range is
           accepted. With --round above 1, so is a log of the range's base or before it. Focus
           then lists the commits after it. CI runs the memory tests only after the
           merge. So when the commits that no log covers change MEMORY_PATHS, Focus says that
           the tests did not run on them. That line only reports; it stops nothing.
For a diff, Focus also lists each line the diff removes from the tests with no identical line
added back, and each test file it deletes, and each sisu build in OUT's bin/<sha>/ that
build_sisu.sh wrote.
  --build-note  a note on which sisu binaries were built (passed by review_round.py).
  --round  the review round, 1 by default; a later round keeps the "# Re-review" section and
           needs --prior, the earlier reports, and --rulings, the caller's rulings on them
The template comes from origin/main, so a branch that started before a change to the review
criteria still gets the current ones. Without origin/main it falls back to ../brief.md.
CODING_STANDARDS.md also comes from origin/main: the script copies it next to OUT, and the brief
names the copy, so a diff cannot change the standards that judge it. A diff that changes the file
gets a Focus line that says so. Without origin/main's copy, the brief names the checkout's file,
and Focus says so.
"""

import argparse
import ast
import json
import os
import re
import shutil
import subprocess
import sys
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal

TEMPLATE = Path(__file__).resolve().parents[1] / "brief.md"
MAIN_TEMPLATE = "origin/main:.agents/skills/review-sisu/brief.md"
STANDARDS = "CODING_STANDARDS.md"
KINDS = ("spec", "plan", "diff")
AXES = ("all", "spec")
type RiskMode = Literal["all", "unsafe", "soundness"]
SIGNAL_LIMIT = 15
WILDCARD_ARM = re.compile(r"\b_\b\s*(?:if\b[^;]*?)?=>")
IGNORED_UNIFY = re.compile(r"\blet\s+_\s*=.*\.unify")
INLINE_CFG_TESTS = re.compile(
    r"^#\[cfg\(test\)\]\n(?:#\[(?:[^][]|\[[^]]*\])*\]\n|[ \t]*\n)*"
    r"(?:pub(?:\([^)\n]*\))? )?mod \w+ \{",
    re.MULTILINE,
)
FIXTURE_SISU = re.compile(r"^crates/sisuc/tests/(?:run|run-fail|diagnostics)/[^/]+\.sisu$")
BULK_FIXTURE_DELETE_LIMIT = 5
STRUCT_DEF = re.compile(r"\bstruct\s+(Checker|Body|Codegen|Gen)\b")
TARGET_DATE = re.compile(
    r"(?:\*\*)?(?:Date|Decided|Approved)(?::\*\*|\*\*:|:)\s*(?:\*\*)?(\d{4}-\d{2}-\d{2})",
    re.IGNORECASE,
)
SHORTCUT_RUST = re.compile(r"^\s*//[/!]?\s*shortcut:")
SHORTCUT_SHELL = re.compile(r"^\s*#\s*shortcut:")
SHORTCUT_PY = re.compile(r"^\s*(?:#\s*)?shortcut:")
# A full SHA-1 or SHA-256 commit name.
FULL_SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


def plugin_skill(skill: str, plugin: str | None = None) -> Path | None:
    """Return the SKILL.md of `skill` in Claude Code's installed plugins, or None."""
    try:
        installed = json.loads((Path.home() / ".claude/plugins/installed_plugins.json").read_text())
    except (OSError, ValueError):
        return None
    plugins = installed.get("plugins") if isinstance(installed, dict) else None
    if not isinstance(plugins, dict):
        return None
    groups = [plugins[plugin]] if plugin and plugin in plugins else plugins.values()
    for group in groups:
        if not isinstance(group, list):
            continue
        for entry in group:
            install_path = entry.get("installPath") if isinstance(entry, dict) else None
            if not isinstance(install_path, str):
                continue
            candidate = Path(install_path) / "skills" / skill / "SKILL.md"
            if candidate.exists():
                return candidate
    return None


def find_skill(skill: str, plugin: str | None = None) -> Path | None:
    """Return the first existing SKILL.md for `skill` across supported harnesses, or None."""
    home = Path.home()
    candidates = [
        home / ".agents/skills" / skill / "SKILL.md",
        home / ".claude/skills" / skill / "SKILL.md",
        home / ".gemini/config/skills" / skill / "SKILL.md",
        *sorted((home / ".gemini/config/plugins").glob(f"*/skills/{skill}/SKILL.md")),
    ]
    for candidate in candidates:
        if candidate.exists():
            return candidate
    return plugin_skill(skill, plugin)


SKILL_SPECS: dict[str, tuple[str, str | None]] = {
    "<test-audit SKILL.md path>": ("test-audit", None),
    "<codebase-design SKILL.md path>": ("codebase-design", None),
    "<rust-best-practices SKILL.md path>": ("rust-best-practices", "beautiful-rust@beautiful-rust"),
}


def run_git(
    repo: Path | str, *args: str, stdin: bytes | None = None, answers: tuple[int, ...] = (0,)
) -> subprocess.CompletedProcess[bytes]:
    """Run git in `repo`, and stop the script when its exit code is not in `answers`.

    GIT_DIFF_OPTS would beat `--unified=0`.
    """
    env = {key: value for key, value in os.environ.items() if key != "GIT_DIFF_OPTS"}
    done = subprocess.run(
        ["git", "-C", str(repo), *args], input=stdin, capture_output=True, env=env, check=False
    )
    if done.returncode not in answers:
        error = done.stderr.decode(errors="replace").strip()
        sys.exit(f"diff_brief: git {' '.join(args)}: {error}")
    return done


def git(repo: Path | str, *args: str) -> str:
    """Return the stripped stdout of a git command in `repo`.

    A byte that is not UTF-8, as some test fixtures hold, reads as U+FFFD, so the brief can still
    be written.
    """
    return run_git(repo, *args).stdout.decode(errors="replace").strip()


def commit(repo: Path | str, ref: str) -> str:
    """Return the full SHA of `ref` in `repo`, or '' when `ref` names no commit."""
    args = ("rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}")
    return run_git(repo, *args, answers=(0, 1)).stdout.decode().strip()


def is_ancestor(repo: Path | str, a: str, b: str) -> bool:
    """Tell whether the commit `a` is an ancestor of the commit `b`; both must be in `repo`."""
    return run_git(repo, "merge-base", "--is-ancestor", a, b, answers=(0, 1)).returncode == 0


def summary(log: Path) -> re.Match[str] | None:
    """Return the match of the last `mutation-test:` summary line of `log`, or None.

    Group 1 of the match is the measured SHA.
    """
    lines = [line for line in log.read_text().splitlines() if line.startswith("mutation-test: ")]
    return re.search(r"\(HEAD ([0-9a-f]{40})\)$", lines[-1]) if lines else None


def patch_id(repo: Path | str, sha: str) -> str:
    """Return the stable `git patch-id` of the commit `sha`, or '' for an empty commit."""
    shown = run_git(repo, "show", sha).stdout
    return run_git(repo, "patch-id", "--stable", stdin=shown).stdout.decode().partition(" ")[0]


def in_range(repo: Path | str, sha: str, base: str, head: str) -> str:
    """Return the commit of `base`..`head` that is `sha`, or that a rebase made of it, or ''.

    A rebase keeps the patch-id of a commit.
    """
    # In the range means reachable from head and not from base; base need not precede it after a
    # merge of main.
    if sha == commit(repo, head) or (
        not is_ancestor(repo, sha, base) and is_ancestor(repo, sha, head)
    ):
        return sha
    want = patch_id(repo, sha)
    return next(
        (
            c
            for c in git(repo, "rev-list", f"{base}..{head}").split()
            if want and patch_id(repo, c) == want
        ),
        "",
    )


def log_mismatch(
    log: Path, repo: Path | str, base: str, head: str, *, earlier: bool = False
) -> str | None:
    """Return why the summary line of `log` does not describe a commit in `base`..`head`, or None.

    With `earlier`, a commit that `base` reaches is accepted too: an earlier round's log.
    """
    found = summary(log)
    if not found:
        return f'no summary line ending "(HEAD <sha>)" in {log}'
    # A log can come from another clone, so this clone may not have the commit that it measured.
    known = commit(repo, found[1])
    if known and earlier and is_ancestor(repo, found[1], base):
        return None
    if not known or not in_range(repo, found[1], base, head):
        want = commit(repo, head)
        return (
            f"{log} measured {found[1][:8]}, which is not in {base}..{head} "
            f"({want[:8] or 'unknown'})"
        )
    return None


def last_line(path: Path, target: str) -> re.Match[str] | None:
    """Return the match of the last line of `path` that `make <target>` ends with, or None.

    The group `word` is the first word after the target, such as PASS; `sha` is the measured
    commit; `dirty` is set when the tree was not clean.
    """
    lines = [line for line in path.read_text().splitlines() if line.startswith(f"{target}: ")]
    pattern = (
        rf"^{re.escape(target)}: (?P<word>\S+).*"
        r"\(HEAD (?P<sha>[0-9a-f]{40})(?P<dirty> with uncommitted changes)?\)$"
    )
    return re.search(pattern, lines[-1]) if lines else None


def head_mismatch(  # noqa: PLR0913  two keyword options of one check: which earlier commits it accepts
    path: Path,
    repo: Path | str,
    head: str,
    target: str,
    *,
    base: str | None = None,
    earlier: bool = False,
) -> str | None:
    """Return why the last line of `make <target>` in `path` does not describe `head`, or None.

    With `base`, a commit of `base`..`head` is accepted too. With `earlier` as well, so is a
    commit that `base` reaches: an earlier round's run.
    """
    found = last_line(path, target)
    if not found:
        return f'no {target} line ending "(HEAD <sha>)" in {path}'
    measured, want = found["sha"], commit(repo, head)
    if found["dirty"]:
        return (
            f"{path} measured uncommitted changes on {measured[:8]}, or HEAD changed during the "
            f"run; run make {target} again at the head on a clean tree"
        )
    accepted = (
        base is not None
        and commit(repo, measured) != ""
        and is_ancestor(repo, measured, head)
        and (earlier or not is_ancestor(repo, measured, base))
    )
    if measured != want and not accepted:
        return (
            f"{path} measured {measured[:8]}, not the head {want[:8] or 'unknown'}; "
            f"run make {target} again at the head"
        )
    return None


COVERAGE_SECTIONS = (
    "Uncovered regions touching changed code:",
    "Missed branches on changed lines:",
)


def coverage_gaps(path: Path) -> list[str]:
    """Return deduplicated `path:line` entries of uncovered regions and missed branches."""
    lines = path.read_text().splitlines()
    start = max((i for i, line in enumerate(lines) if line.startswith("coverage: ")), default=0)
    gaps: dict[str, None] = {}
    in_section = False
    for line in lines[start:]:
        stripped = line.strip()
        if stripped in COVERAGE_SECTIONS:
            in_section = True
        elif not stripped:
            in_section = False
        elif in_section and (match := re.match(r"^([^:\s]+:\d+):", line)):
            gaps[match[1]] = None
    return list(gaps)


def unjustified_coverage_gaps(path: Path, focus_text: str) -> list[str]:
    """Return each `path:line` gap in `path` that `focus_text` does not name."""
    return [
        key
        for key in coverage_gaps(path)
        if not re.search(rf"(?<![A-Za-z0-9_./-]){re.escape(key)}(?!\d)", focus_text)
    ]


def changes(repo: Path | str, base: str, head: str, *paths: str) -> bool:
    """Tell whether `base`..`head` changes a file that one of the pathspecs `paths` matches."""
    return (
        run_git(repo, "diff", "--quiet", base, head, "--", *paths, answers=(0, 1)).returncode == 1
    )


# The paths whose change needs `make memory-safety`, as AGENTS.md says: codegen, drops (MIR), the
# runtimes and the harness, with the programs that the memory tests build and run. The Makefile is
# not here: most of its changes do not touch the memory tests.
MEMORY_PATHS = (
    "crates/runtime*",
    "crates/sisuc/src/codegen",
    "crates/sisuc/src/mir",
    "crates/sisuc/src/link.rs",
    "crates/sisuc/src/prelude.sisu",
    "crates/sisuc/tests/cases.rs",
    "crates/sisuc/tests/support",
    "crates/sisuc/tests/run",
    "site/programs/run",
    ".config/nextest.toml",
    "scripts/build-runtime.sh",
)


def main_standards(repo: Path) -> bytes | None:
    """Return origin/main's CODING_STANDARDS.md, or None when origin/main has none."""
    shown = subprocess.run(
        ["git", "-C", str(repo), "show", f"origin/main:{STANDARDS}"],
        capture_output=True,
        check=False,
    )
    if shown.returncode != 0:
        print(
            f"diff_brief: cannot read origin/main:{STANDARDS}; using the checkout's",
            file=sys.stderr,
        )
        return None
    return shown.stdout


# Test files whose removed lines Focus lists. Blessed output is left out: golden_diff.py checks
# a rewording.
TESTS = [":(glob)**/tests/**", ":(glob)**/tests.rs", ":(glob)scripts/test_*.py"]
EXPECTED = [":(exclude,glob)**/*.err", ":(exclude,glob)**/*.json", ":(exclude,glob)**/*.out"]
SHOWN = 40


def removed_tests(repo: Path | str, base: str, head: str) -> list[str]:
    """Return each line that base..head removes from a test file, then each deleted test file.

    A line counts when no identical line is added back to any test file. A line reads
    "path:line: text". Blank lines and comments are left out.
    """
    deleted = git(
        repo,
        "-c",
        "core.quotepath=off",
        "diff",
        "--name-only",
        "--diff-filter=D",
        base,
        head,
        "--",
        *TESTS,
    ).splitlines()
    # The same output under any user config: no quoted paths, external diff driver or text
    # conversion, and the `a/` and `b/` prefixes that the loop reads.
    diff = git(
        repo,
        "-c",
        "core.quotepath=off",
        "diff",
        "--unified=0",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--diff-filter=MR",
        base,
        head,
        "--",
        *TESTS,
        *EXPECTED,
    )
    # A removed line is named by its base path and line, so a renamed file reads as the base has
    # it.
    removed: list[tuple[str | None, str | None, int, str]] = []
    added: set[str] = set()
    for (old_path, _, _, new_path, _, _), events in _iter_diff_hunks(diff):
        for sign, lineno, raw in events:
            text = raw.strip()
            if sign == "-":
                removed.append((old_path, new_path, lineno, text))
            elif sign == "+":
                added.add(text)
    lines = [
        f"{o}:{n}: {text[:100]}"
        for o, p, n, text in removed
        if re.search(r"\w", text)
        and text not in added
        and not text.startswith("//")
        and not (p is not None and p.endswith(".py") and text.startswith("#"))
    ]
    return lines + [f"{p}: deleted" for p in deleted]


def drop_line(t: str, start: str) -> str:
    """Return `t` without the "- " list item that begins with `start`.

    The item ends at the next item or blank line.
    """
    return re.sub(rf"- {re.escape(start)}.*?(?=\n- |\n\n)\n?", "", t, flags=re.DOTALL)


ITEM_MODIFIERS = frozenset({"pub", "default", "const", "async", "unsafe", "safe", "extern"})
ITEM_KEYWORDS = frozenset(
    {"fn", "struct", "enum", "union", "trait", "impl", "mod", "use", "type", "static", "macro"}
)
SEMICOLON_ITEMS = frozenset({"use", "const", "static", "type"})
ITEM_BOUNDARY_TOKENS = frozenset({"", ";", "{", "}", "]"})
RUST_SCAN_TOKEN = re.compile(r'\n|"C(?:-unwind)?"|[A-Za-z_]\w*|->|[{}()\[\];:#!<>=]')
HUNK_HEADER = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
KEEP_ALL_STANDARDS_PATHS = ("CODING_STANDARDS.md", "AGENTS.md")
KEEP_ALL_STANDARDS_PREFIXES = (".agents/skills/",)
GENERAL_SECTIONS = frozenset({"Reviewing", "Tests", "Specs and plans", "Code", "Writing"})


def is_crate_lib(path: str | None) -> bool:
    """Tell whether `path` is `crates/<name>/src/lib.rs`."""
    if path is None:
        return False
    parts = path.split("/")
    return (
        len(parts) == 4  # noqa: PLR2004  crates/<name>/src/lib.rs has four path segments
        and parts[0] == "crates"
        and bool(parts[1])
        and parts[2:] == ["src", "lib.rs"]
    )


def _skip_block_comment(text: str, start: int) -> int:
    """Return index after a nested `/* ... */` comment starting at `start`."""
    depth = 1
    i = start + 2
    end = len(text)
    while i < end and depth > 0:
        pair = text[i : i + 2]
        if pair == "/*":
            depth += 1
            i += 2
        elif pair == "*/":
            depth -= 1
            i += 2
        else:
            i += 1
    return i


def _skip_raw_string(text: str, start: int, hashes: int) -> int:
    """Return index after a raw string whose content starts at `start`."""
    closing = '"' + "#" * hashes
    pos = text.find(closing, start)
    return len(text) if pos < 0 else pos + len(closing)


def _skip_quoted(text: str, start: int, quote: str) -> int:
    """Return index after a quoted string starting after `quote` at `start`."""
    i = start
    end = len(text)
    while i < end:
        ch = text[i]
        if ch == "\\":
            i += 2
        elif ch == quote:
            return i + 1
        else:
            i += 1
    return end


def _raw_string_prefix(text: str, i: int) -> tuple[int, int] | None:
    """Return `(content_start, hashes)` if a raw string starts at `i`, or None."""
    pos = i + 1 if text[i] in "bc" and text[i + 1 : i + 2] == "r" else i
    if text[pos : pos + 1] != "r":
        return None
    if i > 0 and (text[i - 1].isalnum() or text[i - 1] == "_"):
        return None
    j = pos + 1
    while text[j : j + 1] == "#":
        j += 1
    if text[j : j + 1] != '"':
        return None
    return j + 1, j - pos - 1


def _char_literal_end(text: str, i: int) -> int | None:
    """Return index after a char or byte literal at `i`, leaving lifetimes untouched."""
    pos = i + 1 if text[i : i + 2] == "b'" else i
    if text[pos : pos + 1] != "'":
        return None
    if text[pos + 1 : pos + 2] == "\\":
        j = pos + 2
        if text[j : j + 2] == "u{":
            close = text.find("'", j + 2)
            return close + 1 if close >= 0 and "\n" not in text[j:close] else None
        return pos + 4 if text[pos + 3 : pos + 4] == "'" else None
    if text[pos + 1 : pos + 2] not in ("", "'", "\n") and text[pos + 2 : pos + 3] == "'":
        return pos + 3
    return None


def strip_rust_preserving_lines(text: str) -> str:
    """Replace Rust comments and literals with spaces, keeping newlines and C ABI names."""
    out: list[str] = []
    i = 0
    end = len(text)
    while i < end:
        nxt: int | None = None
        if text[i : i + 2] == "//":
            nl = text.find("\n", i + 2)
            nxt = end if nl < 0 else nl
        elif text[i : i + 2] == "/*":
            nxt = _skip_block_comment(text, i)
        elif raw := _raw_string_prefix(text, i):
            nxt = _skip_raw_string(text, *raw)
        elif text[i] == '"' or text[i : i + 2] in ('b"', 'c"'):
            start = i + 1 if text[i] == '"' else i + 2
            nxt = _skip_quoted(text, start, '"')
            if text[i:nxt] in ('"C"', '"C-unwind"'):
                out.append(text[i:nxt])
                i = nxt
                continue
        else:
            nxt = _char_literal_end(text, i)
        if nxt is None:
            out.append(text[i])
            i += 1
            continue
        span = text[i:nxt]
        out.append("\n".join(" " * len(part) for part in span.split("\n")))
        i = nxt
    return "".join(out)


@dataclass
class _ScopeScan:
    """Parser state for finding risky Rust items and `unsafe` brace scopes."""

    crate_lib: bool = False
    unsafe_only: bool = False
    soundness_only: bool = False
    brace_depth: int = 0
    paren_depth: int = 0
    bracket_depth: int = 0
    lineno: int = 1
    prev_tok: str = ""
    attr_mode: str = ""
    attr_bracket_depth: int = 0
    attr_start: int | None = None
    attr_derive_error: bool = False
    attr_unsafe: bool = False
    in_derive: bool = False
    derive_paren_depth: int = 0
    pending_bang: bool = False
    closed_pub_vis: bool = False
    in_pub_vis: bool = False
    pub_vis_paren_depth: int = 0
    pub_pending: bool = False
    item_start: int | None = None
    item_brace_depth: int = 0
    item_kind: str = ""
    item_risky: bool = False
    item_after_sig: bool = False
    in_impl: bool = False
    unsafe_line: int | None = None
    scope_stack: list[tuple[int, int]] = field(default_factory=list)
    ranges: list[tuple[int, int]] = field(default_factory=list)

    def at_sig(self) -> bool:
        """Tell whether the scanner is outside parentheses and square brackets."""
        return self.paren_depth == 0 and self.bracket_depth == 0

    def _reset_item(self) -> None:
        self.pub_pending = False
        self.item_start = None
        self.item_kind = ""
        self.item_risky = False
        self.item_after_sig = False
        self.in_impl = False

    def _clear_attrs(self) -> None:
        self.attr_start = None
        self.attr_derive_error = False
        self.attr_unsafe = False

    def _record_line(self) -> None:
        if not self.scope_stack:
            self.ranges.append((self.lineno, self.lineno))

    def _step_attr_paren(self, tok: str) -> None:
        if tok == "(":
            if (
                self.attr_mode == "outer"
                and self.prev_tok == "derive"
                and self.bracket_depth == self.attr_bracket_depth
                and self.paren_depth == 0
            ):
                self.in_derive = True
                self.derive_paren_depth = 1
            self.paren_depth += 1
            return
        self.paren_depth = max(0, self.paren_depth - 1)
        if self.in_derive and self.paren_depth < self.derive_paren_depth:
            self.in_derive = False

    def _api_risky(self) -> bool:
        """Tell whether `pub` in `lib.rs` and custom `Error` types count as risky."""
        return not self.unsafe_only and not self.soundness_only

    def _step_attr(self, tok: str) -> None:
        if tok == "[":
            self.bracket_depth += 1
        elif tok == "]":
            self.bracket_depth = max(0, self.bracket_depth - 1)
            if self.bracket_depth < self.attr_bracket_depth:
                self.attr_mode = ""
                self.in_derive = False
        elif tok in ("{", "}"):
            self.brace_depth = max(0, self.brace_depth + (1 if tok == "{" else -1))
        elif tok in ("(", ")"):
            self._step_attr_paren(tok)
        elif self.attr_mode == "outer":
            if self.in_derive and tok == "Error" and self._api_risky():
                self.attr_derive_error = True
            elif (
                tok == "unsafe"
                and self.prev_tok == "["
                and self.bracket_depth == self.attr_bracket_depth
            ):
                self.attr_unsafe = True

    def _step_brace(self, tok: str) -> None:
        if tok == "{":
            self.brace_depth += 1
            if self.prev_tok == "unsafe" and self.unsafe_line is not None:
                start = (
                    self.item_start
                    if self.item_start is not None and self.at_sig()
                    else self.unsafe_line
                )
                if not self.scope_stack:
                    self.scope_stack.append((self.brace_depth, start))
                if self.at_sig():
                    self._reset_item()
                    self._clear_attrs()
            elif (
                self.at_sig()
                and self.item_start is not None
                and self.item_kind not in SEMICOLON_ITEMS
            ):
                if self.item_risky and not self.scope_stack:
                    self.scope_stack.append((self.brace_depth, self.item_start))
                self._reset_item()
                self._clear_attrs()
            return
        if self.scope_stack and self.scope_stack[-1][0] == self.brace_depth:
            _, start = self.scope_stack.pop()
            self.ranges.append((start, self.lineno))
        self.brace_depth = max(0, self.brace_depth - 1)
        if self.item_start is not None and self.brace_depth < self.item_brace_depth:
            self._reset_item()
        if self.at_sig() and self.item_start is None:
            self._clear_attrs()

    def _step_nested(self, tok: str) -> None:
        if tok == "(":
            self.paren_depth += 1
        elif tok == ")":
            self.paren_depth = max(0, self.paren_depth - 1)
            if self.in_pub_vis and self.paren_depth < self.pub_vis_paren_depth:
                self.in_pub_vis = False
                self.closed_pub_vis = True
        elif tok == "[":
            self.bracket_depth += 1
        elif tok == "]":
            self.bracket_depth = max(0, self.bracket_depth - 1)
        elif tok == "unsafe" and self.prev_tok != "#":
            self.unsafe_line = self.lineno
            self._record_line()
        elif tok in ('"C"', '"C-unwind"') and self.prev_tok == "extern" and not self.unsafe_only:
            self._record_line()

    def _step_item_keyword(self, tok: str) -> None:
        if tok in ("extern", "const"):
            if not self.item_kind:
                self.item_kind = tok
        elif not self.item_kind or self.item_kind in ("const", "extern"):
            self.item_kind = tok
            if tok == "impl":
                self.in_impl = True
            if tok in ("struct", "enum") and self.attr_derive_error and self._api_risky():
                self.item_risky = True

    def _step_item_header(self, tok: str) -> None:
        if tok == "unsafe" and self.prev_tok != "#":
            self.unsafe_line = self.lineno
            if not self.item_after_sig:
                self.item_risky = True
            else:
                self._record_line()
        elif tok in ('"C"', '"C-unwind"') and self.prev_tok == "extern" and not self.unsafe_only:
            if not self.item_after_sig or self.item_kind == "type":
                self.item_risky = True
            else:
                self._record_line()
        elif tok in ("extern", "const") or (tok in ITEM_KEYWORDS and self.prev_tok != "#"):
            self._step_item_keyword(tok)
        elif tok in ("->", "=", "where"):
            self.item_after_sig = True
        elif self._api_risky() and (
            (self.prev_tok in ("struct", "enum") and tok.endswith("Error"))
            or (self.in_impl and tok == "for" and self.prev_tok == "Error")
        ):
            self.item_risky = True

    def _step_pub_pending(self, tok: str) -> bool:
        self.pub_pending = False
        if tok == "(":
            self.in_pub_vis = True
            self.pub_vis_paren_depth = 1
            self.paren_depth += 1
            return True
        if tok in ITEM_MODIFIERS or tok in ITEM_KEYWORDS:
            if self.crate_lib and self._api_risky():
                self.item_risky = True
            return False
        self._reset_item()
        self._clear_attrs()
        return False

    def _step_semicolon(self) -> None:
        if (
            self.item_start is not None
            and self.brace_depth == self.item_brace_depth
            and self.item_risky
            and not self.scope_stack
        ):
            self.ranges.append((self.item_start, self.lineno))
        self._reset_item()
        self._clear_attrs()
        self.closed_pub_vis = False

    def _start_item(self, tok: str) -> bool:
        at_boundary = self.prev_tok in ITEM_BOUNDARY_TOKENS or self.closed_pub_vis
        self.closed_pub_vis = False
        if not (at_boundary and (tok in ITEM_MODIFIERS or tok in ITEM_KEYWORDS)):
            self._clear_attrs()
            self._record_inline_risk(tok)
            return False
        self.item_start = self.attr_start if self.attr_start is not None else self.lineno
        self.item_brace_depth = self.brace_depth
        self.attr_start = None
        if self.attr_unsafe:
            self.item_risky = True
        if tok == "pub":
            self.pub_pending = True
            return False
        return True

    def _record_inline_risk(self, tok: str) -> None:
        if tok == "unsafe" and self.prev_tok != "#":
            self.unsafe_line = self.lineno
            self._record_line()
        elif tok in ('"C"', '"C-unwind"') and self.prev_tok == "extern" and not self.unsafe_only:
            self._record_line()

    def _step_sig(self, tok: str) -> None:
        if self.pub_pending and self._step_pub_pending(tok):
            return
        if tok in ("(", "["):
            if tok == "(":
                self.paren_depth += 1
            else:
                self.bracket_depth += 1
            self.closed_pub_vis = False
            return
        if tok == ";":
            self._step_semicolon()
            return
        if tok in ("#", "!") and (tok == "#" or self.prev_tok == "#"):
            self.pending_bang = tok == "!"
            return
        self.pending_bang = False
        if self.item_start is None:
            if not self._start_item(tok):
                return
        else:
            self.closed_pub_vis = False
        if self.brace_depth == self.item_brace_depth:
            self._step_item_header(tok)

    def step(self, tok: str) -> None:
        """Advance scanner state by one token `tok`."""
        if tok == "\n":
            self.lineno += 1
            return
        if self.attr_mode:
            self._step_attr(tok)
        elif tok in ("{", "}"):
            self._step_brace(tok)
        elif tok == "[" and self.at_sig() and (self.prev_tok == "#" or self.pending_bang):
            self.attr_mode = "inner" if self.pending_bang else "outer"
            self.attr_bracket_depth = 1
            if self.attr_mode == "outer" and self.attr_start is None:
                self.attr_start = self.lineno
                self.attr_derive_error = False
                self.attr_unsafe = False
            self.bracket_depth += 1
            self.pending_bang = False
        elif not self.at_sig():
            self._step_nested(tok)
        else:
            self._step_sig(tok)
        self.prev_tok = tok


def _has_risky_keyword(
    text: str, *, crate_lib: bool, unsafe_only: bool, soundness_only: bool = False
) -> bool:
    """Return whether `text` contains any keyword that could start a risky scope."""
    if "unsafe" in text:
        return True
    if unsafe_only:
        return False
    if "extern" in text:
        return True
    if soundness_only:
        return False
    return "Error" in text or (crate_lib and "pub" in text)


def _rust_scope_lines(text: str, *, crate_lib: bool = False, mode: RiskMode = "all") -> set[int]:
    """Return 1-based line numbers inside risky Rust items or `unsafe` blocks."""
    unsafe_only = mode == "unsafe"
    soundness_only = mode == "soundness"
    cleaned = strip_rust_preserving_lines(text)
    if not _has_risky_keyword(
        cleaned, crate_lib=crate_lib, unsafe_only=unsafe_only, soundness_only=soundness_only
    ):
        return set()
    scan = _ScopeScan(crate_lib=crate_lib, unsafe_only=unsafe_only, soundness_only=soundness_only)
    for match in RUST_SCAN_TOKEN.finditer(cleaned):
        scan.step(match.group(0))
    scan.ranges.extend((start, scan.lineno) for _, start in scan.scope_stack)
    if scan.item_start is not None and scan.item_risky and not scan.scope_stack:
        scan.ranges.append((scan.item_start, scan.lineno))
    if not scan.ranges:
        return set()
    scan.ranges.sort()
    covered: set[int] = set()
    last_end = 0
    for start, end in scan.ranges:
        lo = max(start, last_end + 1)
        if lo <= end:
            covered.update(range(lo, end + 1))
            last_end = end
    return covered


def unsafe_lines(text: str) -> set[int]:
    """Return 1-based line numbers inside `unsafe` blocks or `unsafe` item bodies in `text`."""
    return _rust_scope_lines(text, mode="unsafe")


def file_scope_lines(
    repo: Path | str,
    rev: str,
    path: str | None,
    cache: dict[tuple[str, str], set[int]],
    *,
    mode: RiskMode = "all",
) -> set[int]:
    """Return cached risky Rust scope lines for `path` at `rev`."""
    if path is None:
        return set()
    key = (rev, path)
    if key not in cache:
        exists = (
            run_git(
                repo, "rev-parse", "--verify", "--quiet", f"{rev}:{path}", answers=(0, 1)
            ).returncode
            == 0
        )
        if exists:
            raw = run_git(repo, "show", f"{rev}:{path}").stdout.decode(errors="replace")
            crate_lib = is_crate_lib(path)
            needed = _has_risky_keyword(
                raw,
                crate_lib=crate_lib,
                unsafe_only=mode == "unsafe",
                soundness_only=mode == "soundness",
            )
            cache[key] = _rust_scope_lines(raw, crate_lib=crate_lib, mode=mode) if needed else set()
        else:
            cache[key] = set()
    return cache[key]


def file_unsafe_lines(
    repo: Path | str, rev: str, path: str | None, cache: dict[tuple[str, str], set[int]]
) -> set[int]:
    """Return cached `unsafe_lines` for `path` at `rev`, or an empty set when absent."""
    return file_scope_lines(repo, rev, path, cache, mode="unsafe")


def _hunk_hits_risky(
    repo: Path | str,
    revs: tuple[str, str],
    hunk: tuple[str | None, int, int, str | None, int, int],
    cache: dict[tuple[str, str], set[int]],
    *,
    mode: RiskMode = "all",
) -> bool:
    """Tell whether `hunk`'s old or new lines fall inside a risky Rust item or block."""
    base, head = revs
    old_path, old_start, old_count, new_path, new_start, new_count = hunk
    if new_path is not None and new_count > 0:
        head_scope = file_scope_lines(repo, head, new_path, cache, mode=mode)
        if any(line in head_scope for line in range(new_start, new_start + new_count)):
            return True
    if old_path is not None and old_count > 0:
        base_scope = file_scope_lines(repo, base, old_path, cache, mode=mode)
        if any(line in base_scope for line in range(old_start, old_start + old_count)):
            return True
    return False


def _diff_path(line: str, prefix: str) -> str | None:
    """Return the path from a `--- a/...` or `+++ b/...` diff header, or None for `/dev/null`."""
    rest = line[4:].removesuffix("\t")
    if rest == "/dev/null":
        return None
    return rest.removeprefix(prefix)


def _zero_context_diff(repo: Path | str, base: str, head: str, pathspecs: list[str]) -> str:
    """Return a zero-context git diff for `pathspecs` between `base` and `head`."""
    return git(
        repo,
        "-c",
        "core.quotepath=off",
        "diff",
        "--no-renames",
        "--unified=0",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        base,
        head,
        "--",
        *pathspecs,
    )


def _iter_diff_hunks(
    diff: str,
) -> list[tuple[tuple[str | None, int, int, str | None, int, int], list[tuple[str, int, str]]]]:
    """Return `(hunk_header, line_events)` with gated headers so body lines never hijack paths."""
    old_path: str | None = None
    new_path: str | None = None
    in_header = True
    hunks: list[
        tuple[tuple[str | None, int, int, str | None, int, int], list[tuple[str, int, str]]]
    ] = []
    old_line = new_line = 0
    for line in diff.splitlines():
        if line.startswith("diff --git "):
            old_path = new_path = None
            in_header = True
        elif in_header and line.startswith("--- "):
            old_path = _diff_path(line, "a/")
        elif in_header and line.startswith("+++ "):
            new_path = _diff_path(line, "b/")
        elif match := HUNK_HEADER.match(line):
            in_header = False
            old_line, new_line = int(match.group(1)), int(match.group(3))
            header = (
                old_path,
                old_line,
                int(match.group(2) or 1),
                new_path,
                new_line,
                int(match.group(4) or 1),
            )
            hunks.append((header, []))
        elif not in_header and line.startswith("+"):
            hunks[-1][1].append(("+", new_line, line[1:]))
            new_line += 1
        elif not in_header and line.startswith("-"):
            hunks[-1][1].append(("-", old_line, line[1:]))
            old_line += 1
    return hunks


def _diff_hunks(
    repo: Path | str, base: str, head: str, pathspecs: list[str]
) -> list[tuple[str | None, int, int, str | None, int, int]]:
    """Return `(old_path, old_start, old_count, new_path, new_start, new_count)` hunks."""
    return [hunk for hunk, _ in _iter_diff_hunks(_zero_context_diff(repo, base, head, pathspecs))]


def needs_rust_best_practices(
    repo: Path | str,
    base: str,
    head: str,
    changed_files: list[str],
    *,
    soundness_only: bool = False,
) -> bool:
    """Tell whether `base..head` touches unsafe, extern C, runtime, Cargo, lib.rs pub, or Error."""
    if any(
        path.startswith("crates/runtime/")
        or (not soundness_only and (path == "Cargo.toml" or path.endswith("/Cargo.toml")))
        for path in changed_files
    ):
        return True
    if not any(path.endswith(".rs") for path in changed_files):
        return False
    mode: RiskMode = "soundness" if soundness_only else "all"
    cache: dict[tuple[str, str], set[int]] = {}
    return any(
        _hunk_hits_risky(repo, (base, head), hunk, cache, mode=mode)
        for hunk in _diff_hunks(repo, base, head, ["*.rs"])
    )


def _is_compiler_source(path: str) -> bool:
    """Tell whether `path` is a non-test Rust source file under `crates/sisuc/src/`."""
    return (
        path.startswith("crates/sisuc/src/")
        and path.endswith(".rs")
        and "/tests/" not in path
        and not path.endswith("/tests.rs")
    )


def _show_text(repo: Path | str, rev: str, path: str) -> str | None:
    """Return `path` at `rev` as text, or None when absent."""
    result = run_git(repo, "show", f"{rev}:{path}", answers=(0, 128))
    if result.returncode != 0:
        return None
    return result.stdout.decode(errors="replace")


def _is_shortcut_line(path: str, line: str) -> bool:
    """Tell whether `line` in `path` is a `shortcut:` comment or docstring marker."""
    if path.endswith(".rs"):
        return bool(SHORTCUT_RUST.match(line))
    if path.endswith(".sh"):
        return bool(SHORTCUT_SHELL.match(line))
    if path.endswith(".py"):
        return bool(SHORTCUT_PY.match(line))
    return False


def _changed_shortcut_lines(diff: str) -> tuple[list[str], set[tuple[str, int]]]:
    """Extract added and removed `shortcut:` lines and newly touched `(path, line)` pairs."""
    changed: list[str] = []
    touched_new: set[tuple[str, int]] = set()
    for (old_path, _, _, new_path, _, _), events in _iter_diff_hunks(diff):
        for sign, lineno, raw in events:
            path = new_path if sign == "+" else old_path
            if path is None or not _is_shortcut_line(path, raw):
                continue
            changed.append(f"{sign} {path}:{lineno}: {raw.strip()[:100]}")
            if sign == "+":
                touched_new.add((path, lineno))
    return changed, touched_new


def _existing_shortcut_lines(
    repo: Path | str, head: str, files: list[str], touched_new: set[tuple[str, int]]
) -> list[str]:
    """Return untouched `shortcut:` lines in `files` at `head`."""
    existing: list[str] = []
    for path in sorted(files):
        raw = _show_text(repo, head, path)
        if raw is None or "shortcut:" not in raw:
            continue
        for lineno, line in enumerate(raw.splitlines(), 1):
            if _is_shortcut_line(path, line) and (path, lineno) not in touched_new:
                existing.append(f"{path}:{lineno}: {line.strip()[:100]}")
    return existing


def diff_shortcuts(
    repo: Path | str, base: str, head: str, changed_files: list[str]
) -> tuple[list[str], list[str]]:
    """Return changed `shortcut:` lines and untouched `shortcut:` lines in changed files."""
    code_files = [p for p in changed_files if p.endswith((".rs", ".py", ".sh"))]
    if not code_files:
        return [], []
    diff = _zero_context_diff(repo, base, head, code_files)
    changed, touched_new = _changed_shortcut_lines(diff)
    return changed, _existing_shortcut_lines(repo, head, code_files, touched_new)


def _added_line_numbers(
    repo: Path | str, base: str, head: str, files: list[str]
) -> tuple[dict[str, list[int]], dict[str, Counter[str]]]:
    """Return 1-based added line numbers and removed line counts per path in `base..head`."""
    if not files:
        return {}, {}
    added: dict[str, list[int]] = {}
    removed: dict[str, Counter[str]] = {}
    for (old_path, _, _, new_path, _, _), events in _iter_diff_hunks(
        _zero_context_diff(repo, base, head, files)
    ):
        for sign, lineno, raw in events:
            if sign == "+" and new_path is not None:
                added.setdefault(new_path, []).append(lineno)
            elif sign == "-" and old_path is not None:
                removed.setdefault(old_path, Counter())[raw.strip()] += 1
    return added, removed


COVERAGE_RELEVANT_FILES = frozenset(
    {
        "crates/sisuc/src/prelude.sisu",
        "crates/sisuc/src/lang.sisu",
        ".config/nextest.toml",
        "rust-toolchain.toml",
        "scripts/coverage.sh",
        "scripts/coverage_report.py",
        "scripts/coverage-toolchain",
        "scripts/build-runtime.sh",
        "docs/register.md",
    }
)
COVERAGE_RELEVANT_PREFIXES = (
    "crates/runtime",
    "crates/sisuc/tests/",
    "docs/diagnostics/",
    "docs/reference/",
    "bench/",
    "site/programs/",
    "selfhost/",
    ".cargo/",
)


def is_coverage_relevant(path: str) -> bool:
    """Tell whether changes to `path` can affect `make coverage` results."""
    return (
        is_rust_change([path])
        or path in COVERAGE_RELEVANT_FILES
        or path.startswith(COVERAGE_RELEVANT_PREFIXES)
    )


def deleted_test_fixtures(repo: Path | str, base: str, head: str) -> list[str]:
    """Return deleted `.sisu` fixture paths (excluding pure renames) in `base..head`."""
    deleted = git(
        repo,
        "-c",
        "core.quotepath=off",
        "diff",
        "-M100%",
        "--name-only",
        "--diff-filter=D",
        base,
        head,
        "--",
    ).splitlines()
    return [p for p in deleted if FIXTURE_SISU.match(p)]


def _added_compiler_matches(  # noqa: PLR0913  one helper for wildcard and ignored-unify scans
    repo: Path | str,
    base: str,
    head: str,
    files: list[str],
    pattern: re.Pattern[str],
    *,
    skip_inline_tests: bool = False,
) -> list[str]:
    """Return newly added lines matching `pattern` in compiler source `files`."""
    added, removed = _added_line_numbers(repo, base, head, files)
    hits: list[str] = []
    for path, lines in sorted(added.items()):
        raw = _show_text(repo, head, path)
        if raw is None:
            continue
        raw_lines = raw.splitlines()
        cleaned = strip_rust_preserving_lines(raw)
        cleaned_lines = cleaned.splitlines()
        limit = len(cleaned_lines)
        if skip_inline_tests and (tests := INLINE_CFG_TESTS.search(cleaned)):
            limit = cleaned[: tests.start()].count("\n")
        old_counts = removed.get(path, Counter())
        for lineno in lines:
            idx = lineno - 1
            if idx >= limit:
                continue
            stripped = raw_lines[idx].strip()
            if old_counts[stripped] > 0:
                old_counts[stripped] -= 1
                continue
            if pattern.search(cleaned_lines[idx]):
                hits.append(f"{path}:{lineno}: {stripped[:100]}")
    return hits


def added_ir_wildcards(
    repo: Path | str, base: str, head: str, changed_files: list[str]
) -> list[str]:
    """Return newly added wildcard match arms in non-test compiler source files."""
    files = [p for p in changed_files if _is_compiler_source(p)]
    return _added_compiler_matches(repo, base, head, files, WILDCARD_ARM)


def added_ignored_unify_calls(
    repo: Path | str, base: str, head: str, changed_files: list[str]
) -> list[str]:
    """Return newly added `let _ = ...unify` lines in non-test checker source files."""
    files = [
        p
        for p in changed_files
        if _is_compiler_source(p) and p.startswith("crates/sisuc/src/check/")
    ]
    return _added_compiler_matches(repo, base, head, files, IGNORED_UNIFY, skip_inline_tests=True)


def _scaling_known_lines(text: str) -> Counter[str]:
    """Return counts of canonical elements (or non-comment lines) in `KNOWN`."""
    try:
        tree = ast.parse(text)
    except SyntaxError:
        return Counter()
    for node in tree.body:
        if (
            isinstance(node, ast.AnnAssign)
            and isinstance(node.target, ast.Name)
            and node.target.id == "KNOWN"
            and node.value is not None
        ) or (
            isinstance(node, ast.Assign)
            and any(isinstance(t, ast.Name) and t.id == "KNOWN" for t in node.targets)
        ):
            if node.end_lineno is None:
                continue
            if isinstance(node.value, (ast.List, ast.Tuple)):
                return Counter(ast.unparse(elt) for elt in node.value.elts)
            lines = text.splitlines()[node.lineno - 1 : node.end_lineno]
            return Counter(
                line.strip() for line in lines if line.strip() and not line.strip().startswith("#")
            )
    return Counter()


def added_scaling_known_rows(
    repo: Path | str, base: str, head: str, changed_files: list[str]
) -> list[str]:
    """Return newly added non-comment lines in `scripts/scaling.py`'s `KNOWN` table."""
    if "scripts/scaling.py" not in changed_files:
        return []
    head_text = _show_text(repo, head, "scripts/scaling.py")
    if head_text is None:
        return []
    old_counts = _scaling_known_lines(_show_text(repo, base, "scripts/scaling.py") or "")
    added: list[str] = []
    for line, count in _scaling_known_lines(head_text).items():
        extra = count - old_counts[line]
        if extra > 0:
            added.extend([line[:100]] * extra)
    return added


def _state_struct_ranges(text: str) -> dict[str, set[int]]:
    """Return line sets for tracked state struct definitions in Rust `text`."""
    cleaned = strip_rust_preserving_lines(text)
    if not STRUCT_DEF.search(cleaned):
        return {}
    lines = cleaned.splitlines()
    found: dict[str, set[int]] = {}
    i = 0
    while i < len(lines):
        match = STRUCT_DEF.search(lines[i])
        if not match:
            i += 1
            continue
        name = match.group(1)
        depth = 0
        opened = False
        body_lines: set[int] = set()
        j = i
        while j < len(lines):
            segment = lines[j][match.start() :] if j == i else lines[j]
            body_lines.add(j + 1)
            for ch in segment:
                if ch == "{":
                    depth += 1
                    opened = True
                elif ch == "}" and opened:
                    depth -= 1
                    if depth == 0:
                        found.setdefault(name, set()).update(body_lines)
                        j = len(lines)
                        break
                elif ch == ";" and not opened:
                    j = len(lines)
                    break
            j += 1
        i += 1
    return found


def touched_state_structs(
    repo: Path | str, base: str, head: str, changed_files: list[str]
) -> list[str]:
    """Return tracked state structs whose definitions are edited in `base..head`."""
    files = [p for p in changed_files if _is_compiler_source(p)]
    if not files:
        return []
    touched: set[str] = set()
    cache: dict[tuple[str, str], dict[str, set[int]]] = {}

    def ranges(rev: str, path: str | None) -> dict[str, set[int]]:
        if path is None:
            return {}
        key = (rev, path)
        if key not in cache:
            raw = _show_text(repo, rev, path)
            cache[key] = _state_struct_ranges(raw) if raw is not None else {}
        return cache[key]

    for old_path, old_start, old_count, new_path, new_start, new_count in _diff_hunks(
        repo, base, head, files
    ):
        for rev, path, start, count in (
            (head, new_path, new_start, new_count),
            (base, old_path, old_start, old_count),
        ):
            if count <= 0 or path is None:
                continue
            span = range(start, start + count)
            for name, struct_lines in ranges(rev, path).items():
                if any(ln in struct_lines for ln in span):
                    touched.add(f"{path}: struct {name}")
    return sorted(touched)


def recent_adrs(repo: Path | str, target_path: Path) -> tuple[str, list[str]] | None:
    """Return `(date, adr_paths)` for ADRs added after `target_path`'s date, or None."""
    if not (Path(repo) / "docs/adr").is_dir():
        return None
    date_match = re.match(r"(\d{4}-\d{2}-\d{2})-", target_path.name)
    if date_match:
        date = date_match.group(1)
    else:
        head_lines = "\n".join(target_path.read_text(errors="replace").splitlines()[:20])
        meta = TARGET_DATE.search(head_lines)
        if not meta:
            return None
        date = meta.group(1)
    raw = git(
        repo,
        "log",
        "--diff-filter=A",
        f"--after={date}T23:59:59Z",
        "--name-only",
        "--format=",
        "--",
        "docs/adr/",
    )
    paths = sorted({line.strip() for line in raw.splitlines() if line.strip().endswith(".md")})
    return (date, paths) if paths else None


def _capped_block(header: str, items: list[str], limit: int = SIGNAL_LIMIT) -> str:
    """Format a Focus bullet list capped at `limit` items."""
    more = [f"- and {len(items) - limit} more: see the diff"] if len(items) > limit else []
    return header + "\n" + "\n".join([f"- {item}" for item in items[:limit]] + more)


def focus_signals(
    repo: Path | str, base: str, head: str, changed_files: list[str], *, axis: str
) -> list[str]:
    """Return mechanical Focus blocks for shortcuts, IR wildcards, and tracked state structs."""
    blocks: list[str] = []
    changed_sc, existing_sc = diff_shortcuts(repo, base, head, changed_files)
    if changed_sc:
        blocks.append(
            _capped_block(
                "Changed `shortcut:` comments (verify observed facts and upgrade triggers):",
                changed_sc,
            )
        )
    if existing_sc:
        blocks.append(
            _capped_block(
                "Existing `shortcut:` comments in changed files "
                "(check whether a trigger was crossed or is now stale):",
                existing_sc,
            )
        )
    if structs := touched_state_structs(repo, base, head, changed_files):
        blocks.append(
            _capped_block(
                "Tracked state structs touched (check `docs/register.md` debt rules):",
                structs,
            )
        )
    if axis == "all" and (wildcards := added_ir_wildcards(repo, base, head, changed_files)):
        blocks.append(
            _capped_block(
                "Added wildcard match arms in compiler source "
                "(check exhaustive IR and `Type` match rule):",
                wildcards,
            )
        )
    if axis == "all" and (known := added_scaling_known_rows(repo, base, head, changed_files)):
        blocks.append(
            _capped_block(
                "Added `KNOWN` rows in `scripts/scaling.py` "
                "(verify `BASE` vs `HEAD` linearity and issue attribution):",
                known,
            )
        )
    if axis == "all" and (
        ignored_unify := added_ignored_unify_calls(repo, base, head, changed_files)
    ):
        blocks.append(
            _capped_block(
                "Added ignored `.unify` calls in `crates/sisuc/src/check/` "
                "(verify discarded errors do not hide type mismatches):",
                ignored_unify,
            )
        )
    return blocks


def is_rust_change(changed_files: list[str]) -> bool:
    """Tell whether `changed_files` touches Rust code or Cargo manifests."""
    return any(
        f.endswith((".rs", "/Cargo.toml", "/Cargo.lock", "/build.rs"))
        or f in ("Cargo.toml", "Cargo.lock", "build.rs")
        for f in changed_files
    )


def section_applies(heading: str, changed_files: list[str]) -> bool:
    """Tell whether section `heading` of CODING_STANDARDS.md applies to `changed_files`."""
    if heading in GENERAL_SECTIONS:
        return True
    has_rust = is_rust_change(changed_files)
    if heading in ("Staging work across tasks", "Files the compiler writes"):
        return has_rust
    if heading == "Python":
        return any(
            f.endswith(".py") or f in ("ruff.toml", "pyrefly.toml", "pyproject.toml", "prek.toml")
            for f in changed_files
        )
    if heading == "Performance":
        return has_rust or any(
            f.startswith("bench/") or f == "scripts/scaling.py" for f in changed_files
        )
    if heading == "Diagnostics":
        return has_rust or any(
            f.startswith(
                (
                    "docs/diagnostics/",
                    "site/programs/diagnostics/",
                    "site/programs/explanations/",
                    "crates/sisuc/tests/diagnostics/",
                )
            )
            or f.endswith((".err", ".json"))
            for f in changed_files
        )
    return True


def filter_standards(raw: bytes, repo: Path, changed_files: list[str]) -> bytes:
    """Return `raw` with domain-irrelevant sections replaced by an `origin/main` git command."""
    if any(
        f in KEEP_ALL_STANDARDS_PATHS or f.startswith(KEEP_ALL_STANDARDS_PREFIXES)
        for f in changed_files
    ):
        return raw
    text = raw.decode("utf-8", errors="surrogateescape")
    preamble: list[str] = []
    sections: list[tuple[str, str, list[str]]] = []
    in_fence = False
    for line in text.splitlines(keepends=True):
        if line.lstrip().startswith(("```", "~~~")):
            in_fence = not in_fence
        if not in_fence and line.startswith("## "):
            sections.append((line, line[3:].strip(), []))
        elif sections:
            sections[-1][2].append(line)
        else:
            preamble.append(line)
    if not sections:
        return raw
    full_cmd = f"git -C {repo} show origin/main:{STANDARDS}"
    parts = ["".join(preamble)]
    for idx, (heading_line, name, body) in enumerate(sections):
        parts.append(heading_line)
        if section_applies(name, changed_files):
            parts.append("".join(body))
        else:
            suffix = "\n" if idx == len(sections) - 1 else "\n\n"
            parts.append(f"\nOmitted for this diff; run `{full_cmd}` for the full text.{suffix}")
    return "".join(parts).encode("utf-8", errors="surrogateescape")


def main() -> None:  # noqa: C901, PLR0912, PLR0915  one linear pass: a branch for each option, a statement for each step, and each step reads what the step before it set
    """Write the brief that the command line asks for, and print its path."""
    p = argparse.ArgumentParser()
    p.add_argument("repo")
    p.add_argument("target")
    p.add_argument("out")
    p.add_argument("--kind", choices=KINDS, default="diff")
    p.add_argument("--axis", choices=AXES, default="all")
    p.add_argument("--doc", action="append", default=[])
    p.add_argument("--focus")
    p.add_argument("--mutation-log", action="append", default=[])
    p.add_argument("--coverage")
    p.add_argument("--memory-safety-log")
    p.add_argument("--build-note")
    p.add_argument("--round", type=int, default=1)
    p.add_argument("--prior", action="append", default=[])
    p.add_argument("--rulings")
    a = p.parse_args()
    repo, out = Path(a.repo).resolve(), Path(a.out).resolve()
    if a.round > 1 and not (a.prior and a.rulings):
        sys.exit("diff_brief: a round after the first needs --prior and --rulings")
    if a.kind != "diff" and a.axis != "all":
        sys.exit("diff_brief: --axis spec is for a diff")
    if a.kind != "diff" and (a.mutation_log or a.coverage or a.memory_safety_log or a.build_note):
        sys.exit(
            "diff_brief: --mutation-log, --coverage, --memory-safety-log and --build-note "
            "are for a diff"
        )
    for path in [
        *a.mutation_log,
        a.coverage,
        a.memory_safety_log,
        a.focus,
        *a.prior,
        a.rulings,
        a.target if a.kind != "diff" else None,
    ]:
        if path and not Path(path).is_file():
            sys.exit(f"diff_brief: no file at {Path(path).resolve()}")

    rules = main_standards(repo)
    focus_text = Path(a.focus).read_text().strip() if a.focus else ""
    changed_files: list[str] = []
    shas: list[str] = []
    focus_lines = []
    if a.kind == "diff":
        base, _, head = a.target.partition("..")
        shas = [commit(repo, base), commit(repo, head)]
        if not all(shas):
            sys.exit(f"diff_brief: {a.target} is not a range of two commits in {repo}")
        target = "..".join(shas)
        changed_files = git(
            repo,
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-renames",
            "--name-only",
            shas[0],
            shas[1],
            "--",
        ).splitlines()
        for mutation_log in a.mutation_log:
            log = Path(mutation_log).resolve()
            if why := log_mismatch(log, repo, shas[0], shas[1], earlier=a.round > 1):
                sys.exit(f"diff_brief: {why}")
            # pyrefly: ignore[unsupported-operation]  `log_mismatch` has found the summary line
            measured = summary(log)[1]
            if a.round > 1 and is_ancestor(repo, measured, shas[0]):
                focus_lines.append(
                    f"Mutation-test log: {log}, measured at {measured[:8]}, "
                    "before this round: it covers the code of earlier rounds"
                )
                continue
            twin = in_range(repo, measured, *shas)
            later = git(repo, "rev-list", "--reverse", f"{twin}..{shas[1]}").split()
            note = f", measured at {measured[:8]}" if later or twin != measured else ""
            if twin != measured:
                note += f", which a rebase made {twin[:8]}"
            if later:
                note += f". Commits after it, not mutated: {' '.join(c[:8] for c in later)}"
            focus_lines.append(f"Mutation-test log: {log}{note}")
        focus_file = "RUN/focus.md" if a.round == 1 else f"RUN/focus-{a.round}.md"
        if a.coverage:
            coverage = Path(a.coverage).resolve()
            if why := head_mismatch(coverage, repo, shas[1], "coverage", base=shas[0]):
                sys.exit(f"diff_brief: {why}")
            found = last_line(coverage, "coverage")
            # pyrefly: ignore[unsupported-operation]  `head_mismatch` has found the last line
            measured = found["sha"]
            cov_note = ""
            if measured != shas[1]:
                trailing = git(
                    repo,
                    "-c",
                    "core.quotepath=off",
                    "diff",
                    "--no-renames",
                    "--name-only",
                    measured,
                    shas[1],
                    "--",
                ).splitlines()
                relevant = [p for p in trailing if is_coverage_relevant(p)]
                if relevant:
                    sys.exit(
                        f"diff_brief: {coverage} measured {measured[:8]}, not the head "
                        f"{shas[1][:8]}; later commits touched coverage-relevant files "
                        f"({', '.join(relevant[:5])}); run make coverage again at the head"
                    )
                later = git(repo, "rev-list", "--reverse", f"{measured}..{shas[1]}").split()
                cov_note = (
                    f", measured at {measured[:8]}. Commits after it, non-Rust: "
                    f"{' '.join(c[:8] for c in later)}"
                )
            if gaps := unjustified_coverage_gaps(coverage, focus_text):
                sys.exit(
                    "diff_brief: unjustified coverage gaps: "
                    + ", ".join(gaps)
                    + f"; add tests or justify each path:line in {focus_file}"
                )
            focus_lines.append(f"Coverage result: {coverage}{cov_note}")
        if a.axis == "all":
            deleted_fixtures = deleted_test_fixtures(repo, shas[0], shas[1])
            if len(deleted_fixtures) > BULK_FIXTURE_DELETE_LIMIT:
                covered = "bulk test deletion" in focus_text.lower() or all(
                    re.search(
                        rf"(?<![A-Za-z0-9_./-]){re.escape(Path(p).name)}"
                        r"(?![A-Za-z0-9_-]|\.[A-Za-z0-9_-])",
                        focus_text,
                    )
                    for p in deleted_fixtures
                )
                if not covered:
                    sys.exit(
                        f"diff_brief: {len(deleted_fixtures)} test fixture files deleted; "
                        f'name each deleted file or write "bulk test deletion" in {focus_file}'
                    )
        ran = shas[0]
        if a.memory_safety_log:
            log = Path(a.memory_safety_log).resolve()
            if why := head_mismatch(
                log, repo, shas[1], "memory-safety", base=shas[0], earlier=a.round > 1
            ):
                sys.exit(f"diff_brief: {why}")
            found = last_line(log, "memory-safety")
            # pyrefly: ignore[unsupported-operation]  `head_mismatch` has found the last line
            word, ran = found["word"], found["sha"]
            note = ""
            if ran != shas[1]:
                later = git(repo, "rev-list", "--reverse", f"{ran}..{shas[1]}").split()
                note = (
                    f", measured at {ran[:8]}. Commits after it: {' '.join(c[:8] for c in later)}"
                )
            focus_lines.append(f"Memory-safety log: {log}: {word}{note}")
        if a.axis == "all" and changes(repo, ran, shas[1], *MEMORY_PATHS):
            after = " on the commits after the log" if a.memory_safety_log else ""
            focus_lines.append(
                f"Memory tests: not run{after}. CI runs `make memory-safety` only after the merge. "
                "Name the riskiest changed path that only ASan, Valgrind or `--rc-checks` would "
                "catch, or say that there is none."
            )
        if rules is None:
            focus_lines.append(
                f"The brief names the checkout's `{STANDARDS}`, because origin/main has none. "
                "So a change in the diff to those standards also judges the diff."
            )
        if changes(repo, shas[0], shas[1], STANDARDS):
            judge = (
                "Judge the diff by the copy that the brief names, and review" if rules else "Review"
            )
            focus_lines.append(
                f"The diff changes `{STANDARDS}`. {judge} the changed rules as part of the target."
            )
        if a.axis == "all" and (removed := removed_tests(repo, *shas)):
            more = (
                [f"- and {len(removed) - SHOWN} more: see the diff"] if len(removed) > SHOWN else []
            )
            focus_lines.append(
                "Removed from the tests, with no identical line added back. For each, find its "
                "keeper or the reason:\n" + "\n".join([f"- {r}" for r in removed[:SHOWN]] + more)
            )
        focus_lines.extend(focus_signals(repo, shas[0], shas[1], changed_files, axis=a.axis))
        # build_sisu.sh names each folder by a full SHA; another folder there is not a build.
        builds = sorted(
            b for b in (out.parent / "bin").glob("*/sisu") if FULL_SHA.fullmatch(b.parent.name)
        )
        if builds:
            focus_lines.append(
                "Prebuilt sisu:\n"
                + "\n".join(
                    f"- {b.parent.name[:8]} "
                    f"{git(repo, 'log', '-1', '--format=%s', b.parent.name)}: {b}"
                    for b in builds
                )
            )
        if a.build_note:
            focus_lines.append(a.build_note)
    else:
        target = out.parent / f"target-{a.round}{Path(a.target).suffix}"
        if adr_drift := recent_adrs(repo, Path(a.target)):
            date, adr_paths = adr_drift
            focus_lines.append(
                _capped_block(
                    f"ADRs added after {date} (check for ADR drift):",
                    adr_paths,
                )
            )

    shown = subprocess.run(
        ["git", "-C", str(repo), "show", MAIN_TEMPLATE], capture_output=True, text=True, check=False
    )
    if shown.returncode == 0:
        t = shown.stdout
    elif TEMPLATE.is_file():
        print(f"diff_brief: cannot read {MAIN_TEMPLATE}; using {TEMPLATE}", file=sys.stderr)
        t = TEMPLATE.read_text()
    else:
        sys.exit(f"diff_brief: cannot read {MAIN_TEMPLATE}; run git fetch origin")
    t = t.replace("a <spec | plan | diff> of Sisu", f"a {a.kind} of Sisu")
    t = t.replace("Target: <path, or base..head>.", f"Target: {target}.")
    t = t.replace("<repository root>", str(repo))
    t = t.replace("<base>..<head>", str(target))
    if "<coding standards path>" not in t:
        rules = None
    rules_path = out.parent / STANDARDS if rules is not None else repo / STANDARDS
    t = t.replace("<coding standards path>", str(rules_path))
    docs = "".join(f"- {Path(d).resolve()}\n" for d in a.doc)
    t = re.sub(r"- <the other documents to read.*?>\n", docs, t, flags=re.DOTALL)
    if a.kind != "diff":
        t = drop_line(t, "For a diff,")
    if a.axis == "spec":
        for slot in SKILL_SPECS:
            t = drop_line(t, f"`{slot}`")
    # In round 2+, keep rust-best-practices only for soundness or ABI seams in the fix diff.
    elif a.kind != "diff" or not needs_rust_best_practices(
        repo, shas[0], shas[1], changed_files, soundness_only=a.round > 1
    ):
        t = drop_line(t, "`<rust-best-practices SKILL.md path>`")
    for slot, spec in SKILL_SPECS.items():
        if slot not in t:
            continue
        path = find_skill(*spec)
        if path and path.exists():
            t = t.replace(slot, str(path))
        else:
            print(
                f"diff_brief: {path or slot} is missing; its line is dropped, so tell the user",
                file=sys.stderr,
            )
            t = drop_line(t, f"`{slot}`")
    if a.axis == "spec":
        if "# Check, for a spec-axis review\n" not in t:
            sys.exit("diff_brief: template has no '# Check, for a spec-axis review' section")
        for section in (
            "Check, for every kind",
            "Diagnostics",
            *(f"Check, for a {k}" for k in KINDS),
        ):
            t = re.sub(rf"# {re.escape(section)}\n.*?(?=\n# )\n", "", t, flags=re.DOTALL)
    else:
        t = re.sub(r"# Check, for a spec-axis review\n.*?(?=\n# )\n", "", t, flags=re.DOTALL)
        for kind in KINDS:
            if kind != a.kind:
                t = re.sub(rf"# Check, for a {kind}\n.*?(?=\n# )\n", "", t, flags=re.DOTALL)
    if a.round == 1:
        t = re.sub(r"# Re-review\n.*?(?=\n# )\n", "", t, flags=re.DOTALL)
    else:
        t = t.replace("<round>", str(a.round))
        t = t.replace("<prior reports>", ", ".join(str(Path(r).resolve()) for r in a.prior))
        t = t.replace("<rulings>", str(Path(a.rulings).resolve()))
        t = t.replace("<path of the first brief>", str(out.parent / "brief.md"))
        previous = out.parent / f"target-{a.round - 1}{Path(a.target).suffix}"
        if a.kind == "diff" or not previous.exists():
            t = drop_line(t, "The previous version:")
        t = t.replace("<previous version>", str(previous))
    # Checked before Focus goes in, so text in the caller's focus cannot trip it.
    focus_slot = '<what the caller knows that the target does not say, or "none">'
    top = t.split("# Report", 1)[0].replace(focus_slot, "", 1)
    left = re.findall(
        r"<(?:spec|path|repository|base|coding standards|the other|test-audit|codebase-design"
        r"|rust-best-practices"
        r"|round|prior|rulings|previous|what the caller)[^>]*>",
        top,
    )
    if left or focus_slot not in t:
        sys.exit(f"diff_brief: unfilled slots: {left or [focus_slot + ' missing']}")
    focus = "\n\n".join(filter(None, ["\n".join(focus_lines), focus_text])) or "none"
    if a.kind != "diff":
        shutil.copyfile(a.target, target)
    if rules is not None:
        written_rules = filter_standards(rules, repo, changed_files) if a.kind == "diff" else rules
        rules_path.write_bytes(written_rules)
    out.write_text(t.replace(focus_slot, focus))
    print(out)


if __name__ == "__main__":
    main()
