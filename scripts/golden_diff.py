"""Check that a re-bless changed the expected files only by the given text substitutions.

A review can then sample a mechanical golden diff instead of reading it: every changed `.err`,
`.out` and `.json` of a test case between BASE and HEAD keeps its line count, and each changed
line equals its old line with every OLD replaced by NEW.

Usage: python3 golden_diff.py [-C REPO] BASE..HEAD OLD NEW [OLD NEW]...
Exits 1 when a file differs in any other way.
"""

import argparse
import subprocess
import sys
from pathlib import Path

SUFFIXES = (".err", ".out", ".json")
# Where the test cases and their expected files live.
CASES = (":(glob)crates/*/tests/**", ":(glob)site/programs/**")


def git(*args: str, repo: str | Path = ".") -> str:
    """Run git in `repo` with `args`, and return its stdout."""
    # An `.out` file holds the program's raw bytes, so a byte that is not UTF-8 is kept as a
    # surrogate.
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="surrogateescape",
        check=True,
    ).stdout


def main(span: str, subs: list[tuple[str, str]], repo: str | Path = ".") -> int:
    """Check the golden files changed between the ends of `span`, and return the exit code."""
    base, head = span.split("..")
    changed = git("diff", "--name-only", "--diff-filter=M", base, head, "--", *CASES, repo=repo)
    files = [f for f in changed.split() if f.endswith(SUFFIXES)]
    lines = problems = 0
    for f in files:
        old = git("show", f"{base}:{f}", repo=repo).split("\n")
        new = git("show", f"{head}:{f}", repo=repo).split("\n")
        if len(old) != len(new):
            print(f"{f}: {len(old)} lines became {len(new)}")
            problems += 1
            continue
        for a, b in zip(old, new, strict=False):
            if a == b:
                continue
            lines += 1
            want = a
            for o, n in subs:
                want = want.replace(o, n)
            if want != b:
                print(f"{f}: {a!r} became {b!r}")
                problems += 1
    print(f"golden_diff: {len(files)} files, {lines} changed lines, {problems} problems")
    return 1 if problems else 0


def parse_args(argv: list[str] | None = None) -> tuple[str, str, list[tuple[str, str]]]:
    """Parse `-C`/`--repo`, `BASE..HEAD`, and `OLD NEW` pairs from `argv`."""
    parser = argparse.ArgumentParser(
        description="Check that a re-bless changed expected files only by given substitutions."
    )
    parser.add_argument("-C", "--repo", default=".", help="Repository path (default: .)")
    parser.add_argument("span", metavar="BASE..HEAD")
    parser.add_argument("pairs", nargs=argparse.REMAINDER, metavar="OLD NEW")
    args = parser.parse_args(argv)
    if ".." not in args.span or len(args.pairs) < 2 or len(args.pairs) % 2:  # noqa: PLR2004  one OLD NEW pair minimum
        parser.error("pass BASE..HEAD and one or more OLD NEW pairs")
    subs = list(zip(args.pairs[0::2], args.pairs[1::2], strict=False))
    return args.repo, args.span, subs


if __name__ == "__main__":
    repo_path, span_arg, sub_pairs = parse_args()
    sys.exit(main(span_arg, sub_pairs, repo=repo_path))
