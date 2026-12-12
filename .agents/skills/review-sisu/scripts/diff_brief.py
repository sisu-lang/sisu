"""Write a reviewer's brief from origin/main's brief.md.

The script fills every slot above "# Report", keeps the sections for the target's kind and drops
the others. It fails, writing nothing, when a slot above "# Report" is left unfilled, so a
template change cannot slip past it. A git command that fails stops the script with its error, so
a failure cannot read as an empty result.

Usage: python3 diff_brief.py REPO TARGET OUT [--kind spec|plan|diff] [--doc PATH]... [--focus FILE]
           [--mutation-log LOG]... [--coverage FILE] [--build-note TEXT]
           [--round N --prior REPORT... --rulings FILE].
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
           not exist, or when its last `coverage:` line does not name the diff's head commit, or
           says the run measured uncommitted changes or saw HEAD change. Unlike a mutation log,
           coverage of an earlier commit is refused: it is cheap to run again at the head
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
import json
import os
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

TEMPLATE = Path(__file__).resolve().parents[1] / "brief.md"
MAIN_TEMPLATE = "origin/main:.agents/skills/review-sisu/brief.md"
STANDARDS = "CODING_STANDARDS.md"
KINDS = ("spec", "plan", "diff")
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
    removed: list[tuple[str | None, str, int, str]] = []
    added: set[str] = set()
    old: str | None = None
    new: str | None = None
    number = 0
    for line in diff.splitlines():
        if line.startswith("diff --git"):
            new = None
        elif new is None:
            if line.startswith("--- a/"):
                old = line[6:]
            elif line.startswith("+++ b/"):
                new = line[6:]
        elif line.startswith("@@"):
            # pyrefly: ignore[unsupported-operation]  every hunk header starts with "@@ -N"
            number = int(re.match(r"@@ -(\d+)", line)[1])
        elif line.startswith("-"):
            removed.append((old, new, number, line[1:].strip()))
            number += 1
        elif line.startswith("+"):
            added.add(line[1:].strip())
    lines = [
        f"{o}:{n}: {text[:100]}"
        for o, p, n, text in removed
        if re.search(r"\w", text)
        and text not in added
        and not text.startswith("//")
        and not (p.endswith(".py") and text.startswith("#"))
    ]
    return lines + [f"{p}: deleted" for p in deleted]


def drop_line(t: str, start: str) -> str:
    """Return `t` without the "- " list item that begins with `start`.

    The item ends at the next item or blank line.
    """
    return re.sub(rf"- {re.escape(start)}.*?(?=\n- |\n\n)\n?", "", t, flags=re.DOTALL)


RUST_ERROR_PATTERN = re.compile(
    r"\b(?:enum|struct)\s+\w*Error\b|\bError\s+for\b|#\[derive\([^\]]*\bError\b"
)
EXTERN_C_PATTERN = re.compile(r'\bextern\s+"C(?:-unwind)?"')
UNSAFE_PATTERN = re.compile(r"\bunsafe\b")
PUB_ITEM_PATTERN = re.compile(r"^\s*(?:#\[[^\]]*\]\s*)*pub(?:\s|$)")
# Matches comments, char/byte literals, raw strings, and quoted strings on one line.
RUST_LINE_TOKEN = re.compile(
    r"//.*|/\*.*?\*/|b?'(?:\\(?:u\{[^}\n]*\}|.)|[^'\\\n])'|[bc]?r(#*)\".*?\"\1|[bc]?\"(?:\\.|[^\"\\])*\""
)
ITEM_START_TOKENS = frozenset({"", ";", "{", "}", "pub", "const", "async", "default", ")", "]"})
RUST_SCAN_TOKEN = re.compile(r"\n|[A-Za-z_]\w*|->|[{}()\[\];:<>]")
HUNK_HEADER = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
KEEP_ALL_STANDARDS_PATHS = ("CODING_STANDARDS.md", "AGENTS.md")
KEEP_ALL_STANDARDS_PREFIXES = (".agents/skills/",)
GENERAL_SECTIONS = frozenset({"Reviewing", "Tests", "Specs and plans", "Code", "Writing"})


def strip_rust_line(line: str) -> str:
    """Return `line` without comments, char literals, or strings other than C ABI names."""

    def replace(match: re.Match[str]) -> str:
        token = match.group(0)
        if token in ('"C"', '"C-unwind"'):
            return token
        if token.startswith("/*"):
            return " "
        if token.startswith("//"):
            return ""
        return '""'

    return RUST_LINE_TOKEN.sub(replace, line)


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


def rust_line_triggers_skill(line: str, *, crate_lib: bool = False) -> bool:
    """Tell whether one changed Rust line touches unsafe, extern C, Error, or lib.rs pub."""
    code = strip_rust_line(line)
    if not code.strip():
        return False
    if (
        UNSAFE_PATTERN.search(code)
        or EXTERN_C_PATTERN.search(code)
        or RUST_ERROR_PATTERN.search(code)
    ):
        return True
    return crate_lib and PUB_ITEM_PATTERN.match(code) is not None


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
    """Replace Rust comments and string/char literals with spaces while keeping newlines."""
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
        else:
            nxt = _char_literal_end(text, i)
        if nxt is None:
            out.append(text[i])
            i += 1
            continue
        span = text[i:nxt]
        out.append("".join("\n" if ch == "\n" else " " for ch in span))
        i = nxt
    return "".join(out)


@dataclass
class _ScopeScan:
    """Parser state for finding `unsafe` and custom `Error` brace scopes."""

    include_errors: bool = False
    brace_depth: int = 0
    paren_depth: int = 0
    bracket_depth: int = 0
    pending_scope: bool = False
    in_impl: bool = False
    prev_tok: str = ""
    before_unsafe: str = ""

    def at_signature_level(self) -> bool:
        """Tell whether the scanner is outside parentheses and square brackets."""
        return self.paren_depth == 0 and self.bracket_depth == 0

    def _step_header(self, tok: str) -> None:
        """Update pending scope flags for a signature-level token `tok`."""
        if (
            tok in ("fn", "trait", "impl", "extern")
            and self.prev_tok == "unsafe"
            and self.before_unsafe in ITEM_START_TOKENS
        ):
            self.pending_scope = True
        if not self.include_errors:
            return
        if tok == "impl" and self.prev_tok in ITEM_START_TOKENS:
            self.in_impl = True
        elif self.prev_tok in ("enum", "struct") and tok.endswith("Error"):
            self.pending_scope = True
        elif self.in_impl and tok == "for" and self.prev_tok == "Error":
            self.pending_scope = True
            self.in_impl = False

    def step_non_brace(self, tok: str) -> None:
        """Update depths and pending scope flags for a non-brace token `tok`."""
        if tok in ("(", ")"):
            self.paren_depth = max(0, self.paren_depth + (1 if tok == "(" else -1))
        elif tok in ("[", "]"):
            self.bracket_depth = max(0, self.bracket_depth + (1 if tok == "[" else -1))
        elif tok == ";" and self.at_signature_level():
            self.pending_scope = False
            self.in_impl = False
        elif tok == "unsafe":
            self.before_unsafe = self.prev_tok
        elif self.at_signature_level():
            self._step_header(tok)


def _rust_scope_lines(text: str, *, include_errors: bool = False) -> set[int]:
    """Return 1-based line numbers inside `unsafe` (and optionally `Error`) brace scopes."""
    cleaned = strip_rust_preserving_lines(text)
    if "unsafe" not in cleaned and not (include_errors and "Error" in cleaned):
        return set()
    ranges: list[tuple[int, int]] = []
    lineno = 1
    scope_stack: list[tuple[int, int]] = []
    scan = _ScopeScan(include_errors=include_errors)
    for match in RUST_SCAN_TOKEN.finditer(cleaned):
        tok = match.group(0)
        if tok == "\n":
            lineno += 1
            continue
        if tok == "{":
            scan.brace_depth += 1
            if scan.prev_tok == "unsafe" or (scan.pending_scope and scan.at_signature_level()):
                scope_stack.append((scan.brace_depth, lineno))
            if scan.at_signature_level():
                scan.pending_scope = False
                scan.in_impl = False
        elif tok == "}":
            if scope_stack and scope_stack[-1][0] == scan.brace_depth:
                _, start = scope_stack.pop()
                ranges.append((start, lineno))
            scan.brace_depth = max(0, scan.brace_depth - 1)
        else:
            scan.step_non_brace(tok)
        scan.prev_tok = tok
    ranges.extend((start, lineno) for _, start in scope_stack)
    return {line for start, end in ranges for line in range(start, end + 1)}


def unsafe_lines(text: str) -> set[int]:
    """Return 1-based line numbers inside `unsafe` blocks or `unsafe` item bodies in `text`."""
    return _rust_scope_lines(text, include_errors=False)


def file_scope_lines(
    repo: Path | str,
    rev: str,
    path: str | None,
    cache: dict[tuple[str, str], set[int]],
    *,
    include_errors: bool = False,
) -> set[int]:
    """Return cached `unsafe` (and optionally `Error`) scope lines for `path` at `rev`."""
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
            needed = "unsafe" in raw or (include_errors and "Error" in raw)
            cache[key] = _rust_scope_lines(raw, include_errors=include_errors) if needed else set()
        else:
            cache[key] = set()
    return cache[key]


def file_unsafe_lines(
    repo: Path | str, rev: str, path: str | None, cache: dict[tuple[str, str], set[int]]
) -> set[int]:
    """Return cached `unsafe_lines` for `path` at `rev`, or an empty set when absent."""
    return file_scope_lines(repo, rev, path, cache, include_errors=False)


def _hunk_hits_unsafe(
    repo: Path | str,
    base: str,
    head: str,
    hunk: tuple[str | None, int, int, str | None, int, int],
    cache: dict[tuple[str, str], set[int]],
) -> bool:
    """Tell whether `hunk`'s old or new lines fall inside an `unsafe` or `Error` scope."""
    old_path, old_start, old_count, new_path, new_start, new_count = hunk
    if new_path is not None and new_count > 0:
        head_scope = file_scope_lines(repo, head, new_path, cache, include_errors=True)
        if any(line in head_scope for line in range(new_start, new_start + new_count)):
            return True
    if old_path is not None and old_count > 0:
        base_scope = file_scope_lines(repo, base, old_path, cache, include_errors=True)
        if any(line in base_scope for line in range(old_start, old_start + old_count)):
            return True
    return False


def _diff_path(line: str, prefix: str) -> str | None:
    """Return the path from a `--- a/...` or `+++ b/...` diff header, or None for `/dev/null`."""
    rest = line[4:].removesuffix("\t")
    if rest == "/dev/null":
        return None
    return rest.removeprefix(prefix)


def needs_rust_best_practices(
    repo: Path | str, base: str, head: str, changed_files: list[str]
) -> bool:
    """Tell whether `base..head` touches unsafe, extern C, runtime, Cargo, lib.rs pub, or Error."""
    if any(
        path.startswith("crates/runtime/") or path == "Cargo.toml" or path.endswith("/Cargo.toml")
        for path in changed_files
    ):
        return True
    if not any(path.endswith(".rs") for path in changed_files):
        return False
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
        base,
        head,
        "--",
        "*.rs",
    )
    old_path: str | None = None
    new_path: str | None = None
    hunks: list[tuple[str | None, int, int, str | None, int, int]] = []
    for line in diff.splitlines():
        if line.startswith("--- "):
            old_path = _diff_path(line, "a/")
        elif line.startswith("+++ "):
            new_path = _diff_path(line, "b/")
        elif match := HUNK_HEADER.match(line):
            hunks.append(
                (
                    old_path,
                    int(match.group(1)),
                    int(match.group(2) or 1),
                    new_path,
                    int(match.group(3)),
                    int(match.group(4) or 1),
                )
            )
        elif (
            line.startswith("-")
            and rust_line_triggers_skill(line[1:], crate_lib=is_crate_lib(old_path))
        ) or (
            line.startswith("+")
            and rust_line_triggers_skill(line[1:], crate_lib=is_crate_lib(new_path))
        ):
            return True
    cache: dict[tuple[str, str], set[int]] = {}
    return any(_hunk_hits_unsafe(repo, base, head, hunk, cache) for hunk in hunks)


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
    if a.kind != "diff" and (a.mutation_log or a.coverage or a.memory_safety_log or a.build_note):
        sys.exit(
            "diff_brief: --mutation-log, --coverage, --memory-safety-log and --build-note "
            "are for a diff"
        )
    for path in [
        *a.mutation_log,
        a.coverage,
        a.memory_safety_log,
        *a.prior,
        a.rulings,
        a.target if a.kind != "diff" else None,
    ]:
        if path and not Path(path).is_file():
            sys.exit(f"diff_brief: no file at {Path(path).resolve()}")

    rules = main_standards(repo)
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
            repo, "-c", "core.quotepath=off", "diff", "--name-only", shas[0], shas[1], "--"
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
        if a.coverage:
            coverage = Path(a.coverage).resolve()
            if why := head_mismatch(coverage, repo, shas[1], "coverage"):
                sys.exit(f"diff_brief: {why}")
            focus_lines.append(f"Coverage result: {coverage}")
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
        if changes(repo, ran, shas[1], *MEMORY_PATHS):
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
        if removed := removed_tests(repo, *shas):
            more = (
                [f"- and {len(removed) - SHOWN} more: see the diff"] if len(removed) > SHOWN else []
            )
            focus_lines.append(
                "Removed from the tests, with no identical line added back. For each, find its "
                "keeper or the reason:\n" + "\n".join([f"- {r}" for r in removed[:SHOWN]] + more)
            )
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
    # A departure from the Rust idiom is a nit, and a later round accepts no nit.
    if (
        a.kind != "diff"
        or a.round > 1
        or not needs_rust_best_practices(repo, shas[0], shas[1], changed_files)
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
    focus = Path(a.focus).read_text().strip() if a.focus else ""
    focus = "\n\n".join(filter(None, ["\n".join(focus_lines), focus])) or "none"
    if a.kind != "diff":
        shutil.copyfile(a.target, target)
    if rules is not None:
        written_rules = filter_standards(rules, repo, changed_files) if a.kind == "diff" else rules
        rules_path.write_bytes(written_rules)
    out.write_text(t.replace(focus_slot, focus))
    print(out)


if __name__ == "__main__":
    main()
