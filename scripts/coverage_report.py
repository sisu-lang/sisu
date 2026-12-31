"""Report uncovered regions and missed branches for a diff or the whole codebase.

The script turns a cargo-llvm-cov export and its LCOV file into a diff report or a `--gaps`
branch ranking against workflow gates. The diff branch list appears only for a `--branch` run.

Diff mode: `python3 coverage_report.py COVERAGE.json LCOV.info CHANGES.diff`.
Gaps mode: `python3 coverage_report.py --gaps COVERAGE.json LCOV.info [--workflow PATH]`.
Exits 0 for any valid report, however low the coverage, and 1 when an input is unusable.
"""

import json
import re
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any, NamedTuple

# Integration tests, and unit-test modules in their own file (src/**/tests.rs, src/**/tests/).
TEST_DIR = re.compile(r"^crates/[^/]+/(?:tests/|src/(?:.+/)?tests(?:\.rs$|/))")
# A panic that states an invariant, which no test should reach.
INVARIANT = re.compile(r"\b(?:unreachable|panic)!\(")
# An assert's message arguments run only when it fails, so on a line that ran they stay at zero.
ASSERT = re.compile(r"\b(?:debug_)?assert(?:_eq|_ne)?!\(")
# Continuation walk limit for `unmeasured`, in lines.
CONTINUATION = 30
# Maximum missed lines shown per file in `--gaps`.
TOP_MISSED_LINES = 10
# What `code_of` strips: a raw string, a string, a one-char literal (a lifetime has no closing
# quote), a `/* */` comment and a `//` comment. A string or a `/* */` comment that runs over
# several lines is not handled.
BRACE_NOISE = re.compile(r"""r(#*)".*?"\1|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'|/\*.*?\*/|//.*""")
TEST_MOD = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
# `BRACE_NOISE` for a whole file, where a string or a `/* */` comment can run over several lines.
CODE_NOISE = re.compile(
    r"""(?s:r(#*)".*?"\1|"(?:\\.|[^"\\])*")|'(?:\\.|[^'\\])'|(?s:/\*.*?\*/)|//[^\n]*"""
)
HUNK = re.compile(r"^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


class Region(NamedTuple):
    """A span of source that has a zero count, or a function that never ran."""

    start: int
    start_col: int
    end: int
    end_col: int
    never_run: bool


def changed_lines(diff: str) -> dict[str, set[int]]:
    """Return the new-side line numbers of added lines, per Rust file that is not test code.

    Test code is what `TEST_DIR` matches.
    """
    result: dict[str, set[int]] = {}
    path = None
    line = old_left = new_left = 0
    for text in diff.splitlines():
        if old_left > 0 or new_left > 0:  # inside a hunk, "+++ " is an added line
            if text.startswith("+"):
                if path:
                    result.setdefault(path, set()).add(line)
                line += 1
                new_left -= 1
            elif text.startswith("-"):
                old_left -= 1
            elif text.startswith(" "):
                line += 1
                old_left -= 1
                new_left -= 1
        elif text.startswith("+++ "):
            name = text[4:].removeprefix("b/")
            ok = name.endswith(".rs") and not TEST_DIR.match(name)
            path = name if ok else None
        elif text.startswith("diff --git "):
            path = None
        elif m := HUNK.match(text):
            old_left = int(1 if m[1] is None else m[1])
            line = int(m[2])
            new_left = int(1 if m[3] is None else m[3])
    return result


def relative(path: str, root: str) -> str | None:
    """Return `path` relative to `root`, or None when `path` is not under `root`."""
    return path[len(root) + 1 :] if path.startswith(root + "/") else None


def uncovered(export: dict[str, Any], root: str) -> dict[str, list[Region]]:
    """Return the zero-count regions per file; a function that never ran is one never_run region."""
    # A source function is its file plus the span of its first region; its instantiations
    # have different mangled names, so they are grouped by that key and merged span by span.
    functions: dict[
        tuple[str, tuple[int, ...]], tuple[int, dict[tuple[str, int, int, int, int], int]]
    ] = {}
    for record in export["data"][0]["functions"]:
        regions = [r for r in record["regions"] if r[7] == 0]
        if not regions:
            continue
        names = record["filenames"]
        first = regions[0]
        count, spans = functions.setdefault((names[first[5]], tuple(first[:4])), (0, {}))
        functions[(names[first[5]], tuple(first[:4]))] = (max(count, record["count"]), spans)
        for r in regions:
            key = (names[r[5]], *r[:4])
            spans[key] = max(spans.get(key, 0), r[4])
    result: dict[str, list[Region]] = {}
    for (name, _first), (count, spans) in functions.items():
        if count == 0:
            path = relative(name, root)
            if path is None:
                continue
            # The head region alone often misses the body, so the function spans all its regions.
            own = [k for k in spans if k[0] == name]
            top = min(own, key=lambda k: k[1:])
            result.setdefault(path, []).append(
                Region(top[1], top[2], max(k[3] for k in own), 0, never_run=True)
            )
            continue
        for (file, *span), n in spans.items():
            if n == 0 and (path := relative(file, root)) is not None:
                result.setdefault(path, []).append(Region(*span, never_run=False))
    return {p: sorted(rs) for p, rs in result.items()}


def line_hits(lcov: str, root: str) -> dict[str, dict[int, int]]:
    """Return the hit count of each instrumented line, per file under `root`, from LCOV text."""
    result: dict[str, dict[int, int]] = {}
    hits: dict[int, int] = {}
    for text in lcov.splitlines():
        if text.startswith("SF:"):
            path = relative(text[3:], root)
            hits = result.setdefault(path, {}) if path else {}
        elif text.startswith("DA:"):
            number, count = text[3:].split(",")[:2]
            hits[int(number)] = hits.get(int(number), 0) + int(count)
    return result


def all_branches(lcov: str, root: str) -> dict[str, dict[int, tuple[int, int]]]:
    """Return (missed, total) branch outcomes per line, per file under `root`.

    A `BRDA:<line>,<block>,<branch>,<taken>` record is one outcome; it is missed when `taken`
    is `-` (the branch was never reached) or 0.
    """
    result: dict[str, dict[int, tuple[int, int]]] = {}
    seen: dict[int, tuple[int, int]] = {}
    for text in lcov.splitlines():
        if text.startswith("SF:"):
            path = relative(text[3:], root)
            seen = result.setdefault(path, {}) if path else {}
        elif text.startswith("BRDA:"):
            number, _block, _branch, taken = text[5:].split(",")
            missed, total = seen.get(int(number), (0, 0))
            seen[int(number)] = (missed + (taken in ("-", "0")), total + 1)
    return result


def branch_misses(lcov: str, root: str) -> dict[str, dict[int, tuple[int, int]]]:
    """Return (missed, total) branch outcomes per line with a missed one, per file under `root`."""
    return {
        path: {n: mt for n, mt in lines.items() if mt[0] > 0}
        for path, lines in all_branches(lcov, root).items()
    }


def report(
    export: dict[str, Any], lcov: str, diff: str, root: str, read_line: Callable[[str, int], str]
) -> str:
    """Return the figures, the uncovered regions in changed files, then the figures again."""
    # The figures come last too: a `make coverage` log is long, and its end is what a reader sees.
    totals = export["data"][0]["totals"]
    changed = changed_lines(diff)
    hits = line_hits(lcov, root)
    instrumented = [h[n] for p, ns in changed.items() for n in ns if n in (h := hits.get(p, {}))]
    if instrumented:
        covered = sum(1 for h in instrumented if h > 0)
        pct = (
            f"changed lines {100 * covered / len(instrumented):.1f}% "
            f"({covered} of {len(instrumented)})"
        )
    else:
        pct = "changed lines: none"
    branches = totals.get("branches", {})
    measured = branches.get("count", 0) > 0
    branch_pct = f"branches {branches['percent']:.1f}%, " if measured else ""
    head = (
        f"Coverage: lines {totals['lines']['percent']:.1f}%, "
        f"regions {totals['regions']['percent']:.1f}%, {branch_pct}{pct}."
    )

    touching: list[str] = []
    other: list[str] = []
    for path, regions in sorted(uncovered(export, root).items()):
        if path not in changed:
            continue
        for r in regions:
            line = read_line(path, r.start)
            source = line.strip()[:80]
            if r.never_run:
                text = f"{path}:{r.start}: never run: {source}"
            else:
                text = f"{path}:{r.start}:{r.start_col}-{r.end}:{r.end_col}: {source}"
            code = code_of(line)
            hit = any(
                n in changed[path] for n in range(r.start, r.end + 1)
            ) and not INVARIANT.search(code)
            if not r.never_run and ASSERT.search(code) and hits.get(path, {}).get(r.start, 0) > 0:
                hit = False
            (touching if hit else other).append(text)
    text = f"{head}\n\nUncovered regions touching changed code:\n" + "\n".join(
        touching or ["(none)"]
    )
    missed: list[str] = []
    if measured:
        missed = missed_branches(lcov, changed, root, read_line)
        text += "\n\nMissed branches on changed lines:\n" + "\n".join(missed or ["(none)"])
    text += "\n\nOther uncovered regions in changed files (advisory):\n" + "\n".join(
        other or ["(none)"]
    )
    text += justify_section(touching, missed)
    return f"{text}\n\n{head}"


def justify_section(touching: list[str], missed: list[str]) -> str:
    """Return the deduplicated, sorted lines-to-justify section, or empty text."""
    gaps: set[tuple[str, int]] = set()
    for entry in (*touching, *missed):
        path, lineno, _rest = entry.split(":", 2)
        gaps.add((path, int(lineno)))
    if not gaps:
        return ""
    lines = [f"{path}:{lineno}" for path, lineno in sorted(gaps)]
    return "\n\nLines to justify (path:line):\n" + "\n".join(lines)


def test_module_lines(path: str, last: int, read_line: Callable[[str, int], str]) -> set[int]:
    """Return the lines up to `last` that an inline `#[cfg(test)] mod name {` encloses."""
    code = code_lines(path, last, read_line)
    result: set[int] = set()
    armed = False
    depth = 0
    for number in range(1, last + 1):
        text = read_line(path, number).strip()
        braces = code[number - 1].count("{") - code[number - 1].count("}")
        if depth > 0:
            result.add(number)
            depth += braces
        elif text.startswith("#[cfg(test)]"):
            armed = True
        elif armed and TEST_MOD.match(text):
            result.add(number)
            depth = braces
            armed = False
        elif armed and not text.startswith(("#[", "//")):
            armed = False
    return result


def code_lines(path: str, last: int, read_line: Callable[[str, int], str]) -> list[str]:
    """Return lines 1 to `last` of `path` without literals and comments, even multi-line ones."""
    text = "\n".join(read_line(path, number) for number in range(1, last + 1))
    return CODE_NOISE.sub(lambda m: "\n" * m.group().count("\n"), text).split("\n")


def code_of(line: str) -> str:
    """Return `line` without its literals and comments, which hold no code."""
    return BRACE_NOISE.sub("", line)


def unmeasured(path: str, number: int, read_line: Callable[[str, int], str]) -> bool:
    """Return whether line `number` is one whose branches no test should take.

    That is an assert, or a line that an assert spans, or a `let ... else {` whose body is
    an invariant panic, as in the region lists. Comments do not count.

    shortcut: a statement ends at a line that ends in `;`, `{` or `}`. The walk goes on past
    an assert that closes before line `number`, because an outer assert can still be open. It
    goes on over a commented-out line too, so it can hide a branch below commented-out code.
    No such line exists in the repository now.
    """
    code = code_of(read_line(path, number))
    if ASSERT.search(code) or INVARIANT.search(code):
        return True
    if code.rstrip().endswith("else {") and INVARIANT.search(code_of(read_line(path, number + 1))):
        return True
    for before in range(number - 1, max(number - CONTINUATION, 0), -1):
        raw = read_line(path, before).strip()
        if not raw:
            return False
        text = code_of(raw).rstrip()
        if text.endswith((";", "{", "}")):
            return False
        if found := ASSERT.search(text):
            rest = text[found.end() :] + "".join(
                code_of(read_line(path, n)) for n in range(before + 1, number)
            )
            if not closes(rest):
                return True
    return False


def closes(code: str) -> bool:
    """Return whether `code`, which follows an open `(`, closes it."""
    depth = 1
    for char in code:
        depth += {"(": 1, ")": -1}.get(char, 0)
        if depth == 0:
            return True
    return False


def missed_branches(
    lcov: str, changed: dict[str, set[int]], root: str, read_line: Callable[[str, int], str]
) -> list[str]:
    """Return one line per changed line that has a missed branch outcome.

    The list leaves out what `unmeasured` names and the lines of inline test modules. The
    region lists keep their own rules.
    """
    result = []
    for path, lines in sorted(branch_misses(lcov, root).items()):
        wanted = [n for n in sorted(lines) if n in changed.get(path, ())]
        if not wanted:
            continue
        in_tests = test_module_lines(path, wanted[-1], read_line)
        for number in wanted:
            if number in in_tests or unmeasured(path, number, read_line):
                continue
            missed, total = lines[number]
            source = read_line(path, number).strip()[:80]
            result.append(f"{path}:{number}: missed {missed} of {total}: {source}")
    return result


def workflow_gates(text: str) -> tuple[float, float]:
    """Return `(MIN_LINE_COVERAGE, MIN_BRANCH_COVERAGE)` from workflow YAML text."""
    gates: dict[str, float] = {}
    for key in ("MIN_LINE_COVERAGE", "MIN_BRANCH_COVERAGE"):
        match = re.search(
            rf"^\s*{key}:\s*['\"]?([0-9]+(?:\.[0-9]+)?)['\"]?\s*(?:#.*)?$",
            text,
            re.MULTILINE,
        )
        if match is None:
            raise ValueError(f"missing {key} in workflow")
        gates[key] = float(match.group(1))
    return gates["MIN_LINE_COVERAGE"], gates["MIN_BRANCH_COVERAGE"]


def format_gate(label: str, pct: float, gate: float) -> str:
    """Format one exact 4-decimal coverage percentage against its workflow gate."""
    status = "PASS" if pct >= gate else "BELOW GATE"
    return f"{label}: {pct:.4f}% (gate {gate:.4f}%, {status}, {pct - gate:+.4f}%)"


def file_branch_gaps(
    path: str, lines: dict[int, tuple[int, int]], read_line: Callable[[str, int], str]
) -> tuple[int, int, list[tuple[int, int, int, str]]]:
    """Return `(missed, total, missed_lines)` for product branches of one file."""
    in_tests = test_module_lines(path, max(lines), read_line)
    file_missed = 0
    file_total = 0
    missed_lines: list[tuple[int, int, int, str]] = []
    for number, (missed, total) in sorted(lines.items()):
        if number in in_tests or unmeasured(path, number, read_line):
            continue
        file_missed += missed
        file_total += total
        if missed > 0:
            source = read_line(path, number).strip()[:80]
            missed_lines.append((missed, number, total, source))
    missed_lines.sort(key=lambda item: (-item[0], item[1]))
    return file_missed, file_total, missed_lines


def gaps_report(
    export: dict[str, Any],
    lcov: str,
    workflow: str,
    root: str,
    read_line: Callable[[str, int], str],
) -> str:
    """Rank product files by missed LCOV branches and compare totals against workflow gates."""
    totals = export["data"][0]["totals"]
    min_line, min_branch = workflow_gates(workflow)
    header = [
        format_gate("Lines", float(totals["lines"]["percent"]), min_line),
        format_gate("Branches", float(totals["branches"]["percent"]), min_branch),
    ]
    ranked: list[tuple[int, int, str, list[tuple[int, int, int, str]]]] = []
    total_missed = 0
    total_branches = 0
    for path, lines in all_branches(lcov, root).items():
        if TEST_DIR.match(path) or not lines:
            continue
        file_missed, file_total, missed_lines = file_branch_gaps(path, lines, read_line)
        total_missed += file_missed
        total_branches += file_total
        if file_missed > 0:
            ranked.append((file_missed, file_total, path, missed_lines))
    ranked.sort(key=lambda item: (-item[0], item[2]))
    body = [f"Missed branches by file ({total_missed} missed / {total_branches} total):"]
    if not ranked:
        body.append("(none)")
    for file_missed, file_total, path, missed_lines in ranked:
        body.append(f"{path}: {file_missed} / {file_total} missed")
        for missed, number, total, source in missed_lines[:TOP_MISSED_LINES]:
            body.append(f"  {path}:{number}: missed {missed} of {total}: {source}")
        if len(missed_lines) > TOP_MISSED_LINES:
            body.append(f"  ... and {len(missed_lines) - TOP_MISSED_LINES} more")
    return "\n".join([*header, "", *body])


def parse_gaps_args(argv: list[str]) -> tuple[list[str], str | None]:
    """Parse `--gaps` arguments and return `(paths, workflow)`."""
    paths: list[str] = []
    workflow: str | None = None
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg == "--gaps":
            i += 1
        elif arg == "--workflow":
            if i + 1 >= len(argv):
                raise ValueError("missing value for --workflow")
            workflow = argv[i + 1]
            i += 2
        elif arg.startswith("--workflow="):
            workflow = arg.split("=", 1)[1]
            i += 1
        elif arg.startswith("-"):
            raise ValueError(f"unknown option: {arg}")
        else:
            paths.append(arg)
            i += 1
    if len(paths) != 2:  # noqa: PLR2004  COVERAGE.json and LCOV.info
        raise ValueError(
            "usage: coverage_report.py --gaps COVERAGE.json LCOV.info [--workflow PATH]"
        )
    return paths, workflow


def parse_args(argv: list[str]) -> tuple[bool, list[str], str | None]:
    """Parse diff-mode or `--gaps` arguments and return `(is_gaps, paths, workflow)`."""
    if "--gaps" in argv:
        paths, workflow = parse_gaps_args(argv)
        return True, paths, workflow
    if len(argv) != 3 or any(  # noqa: PLR2004  the three paths of the usage line
        arg == "--workflow" or arg.startswith("--workflow=") for arg in argv
    ):
        raise ValueError("usage: coverage_report.py COVERAGE.json LCOV.info CHANGES.diff")
    return False, argv, None


def validate_percent(totals: dict[str, Any], kind: str) -> None:
    """Ensure `totals[kind].percent` is a number."""
    val = totals[kind]["percent"]
    if not isinstance(val, (int, float)) or isinstance(val, bool):
        raise ValueError(f"totals.{kind}.percent is not a number")  # noqa: TRY004  main prints ValueError uniformly


def main(argv: list[str]) -> int:
    """Print the report for `argv`, and return the exit code."""
    cache: dict[str, list[str]] = {}

    def read_line(path: str, number: int) -> str:
        if path not in cache:
            try:
                cache[path] = Path(f"{root}/{path}").read_text(errors="replace").splitlines()
            except OSError:
                cache[path] = []
        lines = cache[path]
        return lines[number - 1] if 0 < number <= len(lines) else ""

    try:
        is_gaps, paths, workflow = parse_args(argv)
        texts = [Path(path).read_text(errors="replace") for path in paths]
        export = json.loads(texts[0])
        data = export["data"][0]
        totals = data["totals"]
        validate_percent(totals, "lines")
        if is_gaps:
            branches = totals.get("branches", {})
            count = branches.get("count", 0)
            if not isinstance(count, int) or isinstance(count, bool) or count <= 0:
                raise ValueError("branch coverage is missing (branches.count == 0)")  # noqa: TRY301  main catches ValueError and formats it
            validate_percent(totals, "branches")
            if not re.search(r"^BRDA:", texts[1], re.MULTILINE):
                raise ValueError(  # noqa: TRY301  main catches ValueError and formats it
                    "the JSON measured branches, but the LCOV file has no BRDA record"
                )
            root = subprocess.run(
                ["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=True
            ).stdout.strip()
            wf_path = (
                Path(workflow)
                if workflow is not None
                else Path(root) / ".github" / "workflows" / "coverage.yml"
            )
            wf_text = wf_path.read_text(errors="replace")
            text = gaps_report(export, texts[1], wf_text, root, read_line)
        else:
            validate_percent(totals, "regions")
            if not isinstance(data["functions"], list):
                raise ValueError("functions is not a list")  # noqa: TRY301  as for `percent`: the handler prints the message, and TypeError would change the type name
            if totals.get("branches", {}).get("count", 0) > 0 and not re.search(
                r"^BRDA:", texts[1], re.MULTILINE
            ):
                raise ValueError(  # noqa: TRY301  as for `percent`: the handler prints the message
                    "the JSON measured branches, but the LCOV file has no BRDA record"
                )
            root = subprocess.run(
                ["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=True
            ).stdout.strip()
            text = report(export, texts[1], texts[2], root, read_line)
    except (
        OSError,
        ValueError,
        LookupError,
        TypeError,
        AttributeError,
        subprocess.CalledProcessError,
    ) as e:
        reason = " ".join(f"{type(e).__name__}: {e}".split())
        print(f"coverage_report: {reason}", file=sys.stderr)
        return 1
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
