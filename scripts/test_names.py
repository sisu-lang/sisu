"""Reject a `#[test]` whose name does not say what should hold, an end-to-end test without
GIVEN, WHEN and THEN lines above it, and a new `.sisu` fixture without leading `// GIVEN`,
`// WHEN` and `// THEN` lines (CODING_STANDARDS.md, Tests). The tests in
test_names_baseline.txt were named before the rule and are skipped.

With `--diff REF`, it also rejects a baseline test whose body differs from REF: the change is
the time to rename it. It skips `.sisu` fixtures that already exist at REF. It also rejects spec
scenario IDs in test names, changed test helpers and changed test comments. With `--baseline`, it
rejects a line of the baseline that names no test.

Usage: python3 test_names.py [--diff REF] FILE...
       python3 test_names.py --baseline
"""

import argparse
import collections
import dataclasses
import os
import re
import subprocess
import sys
from collections.abc import Sequence
from pathlib import Path

import changed_tests

ROOT = Path(__file__).absolute().parent / ".."
BASELINE = ROOT / "scripts" / "test_names_baseline.txt"
END_TO_END = re.compile(r"(^|/)crates/[^/]+/tests/")
TEST_FILE = re.compile(r"(^|/)tests(/|\.rs$)")
SISU_CASE = re.compile(r"(^|/)crates/sisuc/tests/(?:diagnostics|run|run-fail)/[^/]+\.sisu$")
# At the start of a line, so `fn` inside an attribute such as `#[should_panic(expected = "fn f")]`
# is not the test's name. rustfmt puts `#[test]` and `fn` on lines of their own.
FN = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe)\s+)*fn\s+(\w+)")
SCENARIO_NAME = re.compile(r"(?:^|_)s\d+[a-z]?(?:_|$)")
SCENARIO_COMMENT = re.compile(r"\bS\d+[a-z]?\b")
CODE_SPAN = re.compile(r"`[^`]*`")


def tests(lines: Sequence[str]) -> list[tuple[int, str, list[str]]]:  # noqa: C901  one scan with a branch for each token that ends a function head
    """(line, name, doc lines) of each `#[test]` function. The doc is the run of `///` lines above
    the function's attributes.
    """
    found = []
    for i, line in enumerate(lines):
        if line.strip() != "#[test]":
            continue
        # The first line after the attributes, comments and blank lines is the function.
        j, depth = i + 1, 0
        while j < len(lines):
            text = lines[j].strip()
            if depth > 0 or text.startswith("#["):
                depth += text.count("[") - text.count("]")
            elif text and not text.startswith("//"):
                break
            j += 1
        fn = FN.search(lines[j]) if j < len(lines) else None
        if fn is None:  # a test a macro writes, such as `fn $name()`: its name is not in the file
            continue
        top = i
        while top > 0:
            text = lines[top - 1].strip()
            if text.startswith("#["):
                top -= 1
            elif text.endswith("]") and not text.startswith("//"):  # the end of a long attribute
                top -= 1
                while top > 0 and not lines[top].strip().startswith("#["):
                    top -= 1
            else:
                break
        comment = []
        while top > 0 and lines[top - 1].strip().startswith("///"):
            top -= 1
            comment.insert(0, lines[top].strip()[3:].strip())
        found.append((j + 1, fn.group(1), comment))
    return found


def sisu_comment(lines: Sequence[str]) -> list[str]:
    """Return the leading `//` comment lines of a `.sisu` fixture, with `//` stripped."""
    comment = []
    for idx, line in enumerate(lines):
        text = line.removeprefix("\ufeff") if idx == 0 else line
        text = text.strip()
        if text.startswith("//"):
            comment.append(text[2:].strip())
        elif not text:
            continue
        else:
            break
    return comment


def sisu_trailing_comment(lines: Sequence[str]) -> list[str]:
    """Return the trailing `//` comment lines of a `.sisu` fixture, in source order."""
    comment = []
    for line in reversed(lines):
        text = line.strip()
        if text.startswith("//"):
            comment.append(text[2:].strip())
        elif not text:
            continue
        else:
            break
    comment.reverse()
    return comment


def tracked_paths(ref: str, *roots: str) -> frozenset[str]:
    """Return the real paths tracked under `roots` at `ref`."""
    top = changed_tests.git(".", "rev-parse", "--show-toplevel").rstrip("\n")
    out = changed_tests.git(
        ".",
        "-c",
        "core.quotepath=off",
        "ls-tree",
        "-r",
        "--name-only",
        ref,
        "--",
        *roots,
    )
    return frozenset(os.path.realpath(Path(top) / rel) for rel in out.splitlines() if rel)


def changed_lines_in_diff(ref: str) -> dict[str, set[int]]:
    """Return changed line numbers per real file path in `git diff -U0 REF`."""
    top = changed_tests.git(".", "rev-parse", "--show-toplevel").rstrip("\n")
    diff = changed_tests.git(".", *changed_tests.DIFF, ref).splitlines()
    found: dict[str, set[int]] = {}
    current: set[int] = set()
    left = [0, 0]
    for line in diff:
        if left[0] or left[1]:
            left[line.startswith("+")] -= line[:1] in ("-", "+")
            continue
        if line.startswith("+++ "):
            new_path = line[4:].split("\t")[0].removeprefix("b/") if line != "+++ /dev/null" else ""
            current = (
                found.setdefault(os.path.realpath(Path(top) / new_path), set())
                if new_path
                else set()
            )
        elif m := changed_tests.HUNK.match(line):
            _, b, c, d = (int(x) if x is not None else 1 for x in m.groups())
            left = [b, d]
            current.update(range(c, c + d))
    return found


def scenario_findings(
    path: str,
    lines: Sequence[str],
    line_numbers: set[int],
    test_lines: set[int],
) -> list[str]:
    """Return findings for spec scenario IDs on `line_numbers` of a test or fixture file."""
    out: list[str] = []
    for n in sorted(line_numbers):
        if n < 1 or n > len(lines):
            continue
        text = lines[n - 1]
        stripped = text.lstrip()
        if stripped.startswith("//"):
            body = CODE_SPAN.sub("", stripped.lstrip("/").strip())
            if m := SCENARIO_COMMENT.search(body):
                out.append(
                    f"{path}:{n}: comment names spec scenario ID `{m.group(0)}`: "
                    "describe the behaviour instead"
                )
        elif n not in test_lines and (fn := FN.match(text)):
            fn_name = fn.group(1)
            if m := SCENARIO_NAME.search(fn_name):
                tag = m.group(0).strip("_")
                out.append(
                    f"{path}:{n}: helper name `{fn_name}` holds spec scenario ID `{tag}`: "
                    "describe the behaviour instead"
                )
    return out


def has_given_when_then(comment: list[str]) -> bool:
    """Whether lines that start with GIVEN, WHEN and THEN come in that order."""
    words = iter(line.split(" ", 1)[0] for line in comment)
    return all(want in words for want in ("GIVEN", "WHEN", "THEN"))


@dataclasses.dataclass(frozen=True)
class DiffState:
    """Git diff context for checking changed baseline tests, new fixtures, and scenario IDs."""

    changed: frozenset[tuple[str, str]] = frozenset()
    existing_sisu: frozenset[str] = frozenset()
    changed_by_path: dict[str, set[int]] | None = None
    existing_rs: frozenset[str] | None = None


def check_sisu_fixture(path: str, existing_sisu: frozenset[str]) -> int:
    """Check a `.sisu` fixture when it is new or renamed relative to `existing_sisu`."""
    if os.path.realpath(path) in existing_sisu:
        return 0
    with Path(path).open(encoding="utf-8", errors="replace") as f:
        lines = f.read().splitlines()
    bad = 0
    if not (
        has_given_when_then(sisu_comment(lines))
        or has_given_when_then(sisu_trailing_comment(lines))
    ):
        print(
            f"{path}:1: new fixture `{Path(path).name}` needs leading "
            "// GIVEN, // WHEN and // THEN lines"
        )
        bad = 1
    for msg in scenario_findings(path, lines, set(range(1, len(lines) + 1)), set()):
        print(msg)
        bad = 1
    return bad


def check_rust_file(
    path: str,
    old: collections.Counter[str],
    diff: DiffState,
) -> int:
    """Check all `#[test]` names and changed lines in a Rust source file."""
    with Path(path).open(encoding="utf-8") as f:
        lines = f.read().splitlines()
    found_tests = tests(lines)
    test_lines = {n for n, _, _ in found_tests}
    bad = 0
    for n, name, comment in found_tests:
        if old[f"{path}::{name}"] > 0:
            old[f"{path}::{name}"] -= 1
            if (path, name) in diff.changed:
                print(
                    f"{path}:{n}: test `{name}` is in test_names_baseline.txt and its body "
                    "changed: rename it to <subject>_should_<result> and remove its "
                    "baseline line"
                )
                bad = 1
            continue
        if "_should_" not in name:
            print(
                f"{path}:{n}: test name `{name}` should say what should hold: "
                "<subject>_should_<result>"
            )
            bad = 1
        if m := SCENARIO_NAME.search(name):
            tag = m.group(0).strip("_")
            print(
                f"{path}:{n}: test name `{name}` holds spec scenario ID `{tag}`: "
                "describe the behaviour instead"
            )
            bad = 1
        if END_TO_END.search(path) and not has_given_when_then(comment):
            print(
                f"{path}:{n}: end-to-end test `{name}` needs GIVEN, WHEN and THEN lines "
                "in its doc comment"
            )
            bad = 1
    if TEST_FILE.search(path) and diff.changed_by_path is not None:
        real = os.path.realpath(path)
        is_new = diff.existing_rs is not None and real not in diff.existing_rs
        line_numbers = (
            set(range(1, len(lines) + 1)) if is_new else diff.changed_by_path.get(real, set())
        )
        for msg in scenario_findings(path, lines, line_numbers, test_lines):
            print(msg)
            bad = 1
    return bad


def main(
    paths: list[str],
    baseline: Path = BASELINE,
    diff: DiffState | None = None,
) -> int:
    """Check each path in `paths` against test naming and scenario-ID rules."""
    state = diff or DiffState()
    # A count, so a new test that reuses an old name in another module of the file is checked.
    with baseline.open(encoding="utf-8") as f:
        old = collections.Counter(
            line.strip() for line in f if line.strip() and not line.startswith("#")
        )
    bad = 0
    for path in paths:
        if SISU_CASE.search(path):
            bad |= check_sisu_fixture(path, state.existing_sisu)
        else:
            bad |= check_rust_file(path, old, state)
    return bad


def check_baseline(baseline: Path = BASELINE, root: Path = ROOT) -> int:
    """Prints each line of `baseline` whose file, under `root`, has no test of that name."""
    have: dict[str, collections.Counter[str]] = {}
    seen: collections.Counter[str] = collections.Counter()
    bad = 0
    with baseline.open(encoding="utf-8") as f:
        entries = f.read().splitlines()
    for n, entry in enumerate(entries, 1):
        if not entry.strip() or entry.startswith("#"):
            continue
        path, _, name = entry.strip().rpartition("::")
        if path not in have:
            try:
                with Path(root, path).open(encoding="utf-8") as f:
                    have[path] = collections.Counter(t[1] for t in tests(f.read().splitlines()))
            except FileNotFoundError:
                have[path] = collections.Counter()
        seen[entry] += 1
        if seen[entry] > have[path][name]:
            print(f"{os.path.relpath(baseline, root)}:{n}: `{entry.strip()}` names no test")
            bad = 1
    return bad


def cli(argv: list[str], baseline: Path = BASELINE) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--diff", metavar="REF")
    parser.add_argument("--baseline", action="store_true", dest="check")
    parser.add_argument("files", nargs="*")
    args = parser.parse_args(argv)
    if args.check:
        return check_baseline(baseline)
    changed = frozenset()
    existing_sisu: frozenset[str] = frozenset()
    changed_by_path: dict[str, set[int]] | None = None
    existing_rs: frozenset[str] | None = None
    if args.diff and args.files:
        try:
            changed = frozenset(changed_tests.changed(args.diff))
            changed_by_path = changed_lines_in_diff(args.diff)
        except subprocess.CalledProcessError as error:
            print(f"test_names: `git diff {args.diff}` failed: {error.stderr.strip()}")
            return 1
        if any(SISU_CASE.search(path) for path in args.files):
            try:
                existing_sisu = tracked_paths(args.diff, "crates/sisuc/tests")
            except subprocess.CalledProcessError as error:
                print(f"test_names: `git ls-tree {args.diff}` failed: {error.stderr.strip()}")
                return 1
        if any(TEST_FILE.search(path) for path in args.files):
            try:
                existing_rs = tracked_paths(args.diff, "crates")
            except subprocess.CalledProcessError as error:
                print(f"test_names: `git ls-tree {args.diff}` failed: {error.stderr.strip()}")
                return 1
    return main(
        args.files,
        baseline,
        DiffState(changed, existing_sisu, changed_by_path, existing_rs),
    )


if __name__ == "__main__":
    sys.exit(cli(sys.argv[1:]))
