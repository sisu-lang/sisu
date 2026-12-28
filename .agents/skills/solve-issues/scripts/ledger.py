"""Manage a batch ledger or save and apply executor patches (ledger.md gives its form).

Usage:
  python3 ledger.py init <scratch-dir> <prefix>
      creates <scratch-dir>/<batch>/progress.md atomically and prints its path.
  python3 ledger.py <progress.md> event "<text>"
  python3 ledger.py event <progress.md> "<text>"
      adds "- <date time> <text>" at the end of Events.
  python3 ledger.py <progress.md> after-merge "<text>"
  python3 ledger.py after-merge <progress.md> "<text>"
      adds "- <text>" at the end of "After the merge".
  python3 ledger.py <progress.md> group <group> "<state>"
  python3 ledger.py group <progress.md> <group> "<state>"
      sets the State cell of the group's row in Groups.
  python3 ledger.py save-patch <worktree> <patch-file>
      writes all changes since HEAD, new files included, to <patch-file>.
  python3 ledger.py apply-patches <worktree> <patch1> <message1> [<patch2> <message2> ...]
      checks the last patch against <worktree> and commits each pair in order.
"""

import os
import string
import subprocess
import sys
import tempfile
from collections.abc import Mapping, Sequence
from datetime import datetime
from pathlib import Path

SUBCOMMANDS = ("event", "after-merge", "group")
DIFF_CMD = (
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "-U3",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--binary",
)
TEMPLATE = (
    "# Batch {batch}\n\n"
    "Started {date} on origin/main <sha>. Build: <path of the origin/main sisu>.\n\n"
    "## Issues\n\n"
    "| Issue | State | Group | Note |\n"
    "| --- | --- | --- | --- |\n\n"
    "## Groups\n\n"
    "| Group | Issues | Order | Flow | Branch | Worktree | State |\n"
    "| --- | --- | --- | --- | --- | --- | --- |\n\n"
    "## Decisions\n\n"
    "## Tasks\n\n"
    "| Group | Task | Issues | Base | Head | Mutation (commit, last line, tally) "
    "| Review run | Rulings | Verdict |\n"
    "| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n\n"
    "## After the merge\n\n"
    "## Events\n"
)


def init_batch(scratch_dir: Path, prefix: str, now: datetime) -> Path:
    """Create a unique `<scratch_dir>/<batch>/progress.md` atomically and return its path."""
    if (
        not prefix
        or any(ch.isspace() for ch in prefix)
        or "/" in prefix
        or "\\" in prefix
        or prefix in (".", "..")
    ):
        raise ValueError(f"invalid batch prefix {prefix!r}")
    scratch_dir.mkdir(parents=True, exist_ok=True)
    candidates = [
        prefix,
        *(f"{prefix}{letter}" for letter in string.ascii_lowercase[1:]),
        *(f"{prefix}-{n}" for n in range(2, 100)),
    ]
    for batch in candidates:
        folder = scratch_dir / batch
        try:
            folder.mkdir(exist_ok=False)
        except FileExistsError:
            continue
        ledger_path = folder / "progress.md"
        ledger_path.write_text(
            TEMPLATE.format(batch=batch, date=f"{now:%Y-%m-%d}"), encoding="utf-8"
        )
        return ledger_path
    raise ValueError(f"no free batch folder for prefix {prefix!r} in {scratch_dir}")


def add(ledger: str, kind: str, text: str, now: datetime) -> str:
    """Return the ledger text with the new line in its section."""
    if kind == "event":
        line = f"- {now:%Y-%m-%d %H:%M} {text}"
        heading = "## Events"
    elif kind == "after-merge":
        line = f"- {text}"
        heading = "## After the merge"
    else:
        raise ValueError(f"unknown kind {kind!r}: use event or after-merge")
    lines = ledger.splitlines()
    if heading not in lines:
        raise ValueError(f"the ledger has no {heading!r} section")
    end = lines.index(heading) + 1
    while end < len(lines) and not lines[end].startswith("## "):
        end += 1
    # The new line goes after the last line of the section, before its trailing blank lines.
    while end > 0 and not lines[end - 1].strip():
        end -= 1
    lines.insert(end, line)
    return "\n".join(lines) + "\n"


def set_group(ledger: str, group: str, state: str) -> str:
    """Return the ledger text with `state` in the last cell of the row of `group` in Groups."""
    if "|" in state or state.splitlines() not in ([], [state]):
        raise ValueError("the state has a `|` or a line break, which would split its row")
    lines = ledger.splitlines()
    if "## Groups" not in lines:
        raise ValueError("the ledger has no '## Groups' section")
    rows = lines.index("## Groups") + 1
    table_row = 0
    header: list[str] = []
    for row in range(rows, len(lines)):
        line = lines[row].strip()
        if line.startswith("## "):
            break  # the next section starts
        if not line.startswith("|"):
            if table_row:
                break  # the table has ended
            continue
        table_row += 1
        cells = line.removeprefix("|").removesuffix("|").split("|")
        if table_row == 1:
            header = cells
        # The first two rows of the table are its header and its delimiter, not groups.
        if table_row > 2 and cells[0].strip() == group:  # noqa: PLR2004  the header and the delimiter
            if len(cells) != len(header):
                msg = f"the row of group {group!r} has {len(cells)} cells, the header {len(header)}"
                raise ValueError(msg)
            cells[-1] = f" {state} "
            lines[row] = "|" + "|".join(cells) + "|"
            return "\n".join(lines) + "\n"
    raise ValueError(f"Groups has no row for group {group!r}")


def parse_args(argv: list[str]) -> tuple[str, str, list[str]] | None:
    """Return `(kind, path, rest)` for an edit command, accepting path-first or kind-first."""
    if len(argv) < 2:  # noqa: PLR2004  need at least a path and a subcommand
        return None
    if argv[0] in SUBCOMMANDS and not Path(argv[0]).is_file():
        kind, path, rest = argv[0], argv[1], argv[2:]
    else:
        path, kind, rest = argv[0], argv[1], argv[2:]
    want = 2 if kind == "group" else 1
    if len(rest) != want:
        return None
    return kind, path, rest


def run_init(argv: list[str], now: datetime) -> int:
    """Handle `ledger.py init <scratch-dir> <prefix>` and return its exit code."""
    if len(argv) != 3:  # noqa: PLR2004  init, scratch dir and prefix
        print(__doc__, file=sys.stderr)
        return 2
    try:
        created = init_batch(Path(argv[1]), argv[2], now)
    except (OSError, ValueError) as e:
        print(f"ledger.py: {e}", file=sys.stderr)
        return 2
    print(created)
    return 0


def run_git(
    worktree: Path,
    args: Sequence[str],
    *,
    ok_codes: tuple[int, ...] = (0,),
    env: Mapping[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    """Run `git -C <worktree>` with `args`, and raise `ValueError` on an unexpected exit."""
    done = subprocess.run(
        ["git", "-C", str(worktree), *args],
        capture_output=True,
        check=False,
        env=env,
    )
    if done.returncode not in ok_codes:
        raw = done.stderr.strip() or done.stdout
        err = raw.decode("utf-8", errors="replace").strip()
        raise ValueError(f"git {' '.join(args)} failed ({done.returncode}): {err}")
    return done


def require_worktree_root(worktree: Path) -> None:
    """Verify that `worktree` is a repository root, not a subdirectory."""
    if not worktree.is_dir():
        raise ValueError(f"worktree does not exist: {worktree}")
    prefix = (
        run_git(worktree, ("rev-parse", "--show-prefix"))
        .stdout.decode("utf-8", errors="replace")
        .strip()
    )
    if prefix:
        raise ValueError(
            f"pass the repository or worktree root, not a subdirectory ({prefix}): {worktree}"
        )


def build_patch(worktree: Path) -> tuple[bytes, list[str]]:
    """Return the uncommitted patch since `HEAD` and the untracked relative paths."""
    require_worktree_root(worktree)
    parts = [run_git(worktree, (*DIFF_CMD, "HEAD")).stdout]
    raw_untracked = run_git(worktree, ("ls-files", "--others", "--exclude-standard", "-z")).stdout
    untracked = [os.fsdecode(part) for part in raw_untracked.split(b"\x00") if part]
    for rel in untracked:
        # `git diff --no-index` exits 1 when differences exist and 0 when none do.
        diff = run_git(
            worktree,
            (*DIFF_CMD, "--no-index", "--", "/dev/null", rel),
            ok_codes=(0, 1),
        )
        parts.append(diff.stdout)
    return b"".join(parts), untracked


def remove_paths(worktree: Path, rel_paths: Sequence[str]) -> None:
    """Delete `rel_paths` in `worktree` and prune any parent directories left empty."""
    root = worktree.resolve()
    for rel in rel_paths:
        path = root / rel
        if path.is_symlink() or path.exists():
            path.unlink()
        parent = path.parent
        while parent != root:
            try:
                parent.rmdir()
            except OSError:
                break
            parent = parent.parent


def save_patch(worktree: Path, patch_path: Path) -> None:
    """Write all changes since `HEAD` in `worktree`, new files included, to `patch_path`."""
    patch, _ = build_patch(worktree)
    if not patch:
        raise ValueError(f"worktree has no uncommitted changes: {worktree}")
    patch_path.parent.mkdir(parents=True, exist_ok=True)
    patch_path.write_bytes(patch)


def resolve_patch_pairs(pairs: Sequence[tuple[Path, Path]]) -> list[tuple[Path, Path]]:
    """Validate each `<patch> <message>` pair and return resolved paths."""
    if not pairs:
        raise ValueError("at least one <patch> <message> pair is required")
    resolved: list[tuple[Path, Path]] = []
    for patch, msg in pairs:
        p = patch.resolve()
        m = msg.resolve()
        if not p.is_file():
            raise ValueError(f"patch file does not exist: {patch}")
        if not m.is_file():
            raise ValueError(f"message file does not exist: {msg}")
        if not m.read_text(encoding="utf-8").strip():
            raise ValueError(f"message file is empty: {msg}")
        resolved.append((p, m))
    return resolved


def apply_patches(worktree: Path, pairs: Sequence[tuple[Path, Path]]) -> str:
    """Verify the last patch matches `worktree`, then reset, apply, and commit each pair."""
    require_worktree_root(worktree)
    resolved = resolve_patch_pairs(pairs)
    base = run_git(worktree, ("rev-parse", "--verify", "HEAD")).stdout.decode("utf-8").strip()
    staged = run_git(worktree, ("diff", "--cached", "--quiet", "HEAD", "--"), ok_codes=(0, 1))
    if staged.returncode != 0:
        raise ValueError(f"worktree has staged changes in the index: {worktree}")
    expected = resolved[-1][0].read_bytes()
    patch, untracked = build_patch(worktree)
    if patch != expected:
        raise ValueError(f"the last patch {pairs[-1][0]} does not match {worktree}")
    with tempfile.TemporaryDirectory() as tmp:
        dry_env = os.environ | {"GIT_INDEX_FILE": str(Path(tmp) / "index")}
        for patch_file, _ in resolved:
            run_git(worktree, ("read-tree", base), env=dry_env)
            run_git(
                worktree,
                ("apply", "--cached", "--whitespace=nowarn", str(patch_file)),
                env=dry_env,
            )
    remove_paths(worktree, untracked)
    for patch_file, msg_file in resolved:
        run_git(worktree, ("read-tree", "--reset", "-u", base))
        run_git(worktree, ("apply", "--index", "--whitespace=nowarn", str(patch_file)))
        run_git(worktree, ("commit", "-F", str(msg_file)))
        status = run_git(
            worktree, ("status", "--porcelain=v1", "--untracked-files=all")
        ).stdout.decode("utf-8", errors="replace")
        if status.strip():
            raise ValueError(f"worktree is not clean after commit:\n{status}")
    return run_git(worktree, ("log", f"-{len(resolved)}", "--oneline")).stdout.decode(
        "utf-8", errors="replace"
    )


def run_save_patch(argv: list[str]) -> int:
    """Handle `ledger.py save-patch <worktree> <patch-file>` and return its exit code."""
    match argv[1:]:
        case [worktree, patch_file]:
            try:
                save_patch(Path(worktree), Path(patch_file))
            except (OSError, ValueError) as e:
                print(f"ledger.py: {e}", file=sys.stderr)
                return 2
            return 0
        case _:
            print(__doc__, file=sys.stderr)
            return 2


def run_apply_patches(argv: list[str]) -> int:
    """Handle `ledger.py apply-patches <worktree> <patch> <msg>...` and return its exit code."""
    pair_size = 2
    match argv[1:]:
        case [worktree, *rest] if rest and len(rest) % pair_size == 0:
            pairs = [(Path(rest[i]), Path(rest[i + 1])) for i in range(0, len(rest), pair_size)]
            try:
                log = apply_patches(Path(worktree), pairs)
            except (OSError, ValueError) as e:
                print(f"ledger.py: {e}", file=sys.stderr)
                return 2
            print(log, end="")
            return 0
        case _:
            print(__doc__, file=sys.stderr)
            return 2


def main(argv: list[str]) -> int:
    """Run the command that `argv` gives on the ledger, and return the exit code."""
    now = datetime.now().astimezone()
    if argv and argv[0] == "init":
        return run_init(argv, now)
    if argv and argv[0] == "save-patch":
        return run_save_patch(argv)
    if argv and argv[0] == "apply-patches":
        return run_apply_patches(argv)
    parsed = parse_args(argv)
    if parsed is None:
        print(__doc__, file=sys.stderr)
        return 2
    kind, path, rest = parsed
    try:
        ledger = Path(path).read_text(encoding="utf-8")
        if kind == "group":
            updated = set_group(ledger, rest[0], rest[1])
        else:
            updated = add(ledger, kind, rest[0], now)
        Path(path).write_text(updated, encoding="utf-8")
    except (OSError, ValueError) as e:
        print(f"ledger.py: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
