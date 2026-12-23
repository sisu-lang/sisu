"""Count hand-written lists that name the number types, for the `structure` area.

A list is a run of two or more `Type::X` or `TypeKind::X` names joined by `|` or `,`.
It can span one line or several lines.
It counts when it names two or more of `I64`, `U8`, and `F64`, and none of `Unit`, `Never`,
and `Param`.
A table counts each list in it, such as each row of a `match` on a pair of types.
Test code does not count: files under `tests/`, files ending in `tests.rs`, and lines after
an inline `#[cfg(test)] mod`.
Comments and the program generator's `SEEDS` table do not count.

Usage:
  python3 -I number_lists.py REPO REV
    Print `<file>:<line>: <list>` for each list in `crates/sisuc/src` at REV, then `TOTAL <n>`.
  python3 -I number_lists.py --ratchet MAX [REPO]
    Scan all `.rs` files on disk under `crates/sisuc/src` in REPO (default `.`).
    Exit 0 when the count equals MAX.
    Exit 1 when the count is above or below MAX.
"""

import re
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

NAME = r"(?:Type|TypeKind)::\w+"
RUN = re.compile(NAME + r"(?:\s*[|,]\s*" + NAME + r")+")
NUMBERS = frozenset({"I64", "U8", "F64"})
# A list that names one of these lists every leaf kind on purpose (#361), so it is no number list.
LEAVES = frozenset({"Unit", "Never", "Param"})
CFG_TEST = re.compile(r"\s*#\[cfg\(test\)\]\s*$")
INLINE_MOD = re.compile(r"\s*(pub(\([a-z]+\))? )?mod \w+\s*\{")
SEEDS = re.compile(r"const SEEDS.*?\];", re.DOTALL)


def is_source_path(rel_posix: str) -> bool:
    """Return True if `rel_posix` is a non-test Rust source file."""
    return (
        rel_posix.endswith(".rs")
        and "/tests/" not in rel_posix
        and not rel_posix.endswith("tests.rs")
    )


def git(repo: str, *args: str) -> str:
    """Return the output of `git -C repo args`."""
    return subprocess.run(
        ["git", "-C", repo, *args], capture_output=True, text=True, check=True
    ).stdout


def code(text: str) -> str:
    """`text` without comments, the `SEEDS` table, and an inline test module and the lines after it.

    The lines keep their numbers.
    """
    keep: list[str] = []
    after_cfg_test = False
    for line in text.split("\n"):
        if after_cfg_test and INLINE_MOD.match(line):
            break
        after_cfg_test = bool(CFG_TEST.match(line)) or (
            after_cfg_test and line.strip().startswith("#[")
        )
        keep.append(re.sub(r"//.*", "", line))
    return SEEDS.sub(lambda m: "\n" * m.group().count("\n"), "\n".join(keep))


def lists(text: str) -> Iterator[tuple[int, str]]:
    """Yield the line and the names of each number-type list in the Rust source `text`."""
    body = code(text)
    for m in RUN.finditer(body):
        names = set(re.findall(r"::(\w+)", m.group()))
        if len(names & NUMBERS) > 1 and not names & LEAVES:
            yield body.count("\n", 0, m.start()) + 1, " ".join(m.group().split())


def check_ratchet(repo: str, raw_max: str) -> int:
    """Check the working-tree list count against `raw_max`."""
    try:
        cap = int(raw_max)
    except ValueError:
        cap = -1
    if cap < 0:
        print(
            f"error: invalid ratchet MAX {raw_max!r}: expected a non-negative integer.",
            file=sys.stderr,
        )
        return 1

    repo_path = Path(repo)
    src_dir = repo_path / "crates/sisuc/src"
    if not src_dir.is_dir():
        print(f"error: source directory not found: {src_dir}", file=sys.stderr)
        return 1

    matches: list[tuple[str, int, str]] = []
    for path in sorted(src_dir.rglob("*")):
        if not path.is_file():
            continue
        rel_posix = path.relative_to(repo_path).as_posix()
        if not is_source_path(rel_posix):
            continue
        matches.extend(
            (rel_posix, line, names) for line, names in lists(path.read_text(encoding="utf-8"))
        )

    total = len(matches)
    if total == cap:
        return 0
    if total > cap:
        for rel_posix, line, names in matches:
            print(f"{rel_posix}:{line}: {names}")
        print(f"Found {total} numeric-type lists, exceeding ratchet {cap} in prek.toml.")
        return 1
    print(f"Found {total} numeric-type lists, below ratchet {cap}. Lower the cap in prek.toml.")
    return 1


def main(argv: list[str] | None = None) -> int:
    """Run revision-mode counting or working-tree ratchet checking."""
    args = sys.argv[1:] if argv is None else argv
    match args:
        case ["--ratchet", raw_max]:
            return check_ratchet(".", raw_max)
        case ["--ratchet", raw_max, repo]:
            return check_ratchet(repo, raw_max)
        case [repo, rev]:
            total = 0
            for path in git(repo, "ls-tree", "-r", "--name-only", rev, "crates/sisuc/src").split():
                if not is_source_path(path):
                    continue
                for line, names in lists(git(repo, "show", f"{rev}:{path}")):
                    total += 1
                    print(f"{path}:{line}: {names}")
            print("TOTAL", total)
            return 0
        case _:
            print(__doc__, file=sys.stderr)
            return 1


if __name__ == "__main__":
    raise SystemExit(main())
