"""Manage git-excluded `.kaizen/` retro records in the main checkout."""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from datetime import UTC, datetime
from pathlib import Path

SLUG_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
NOW_RE = re.compile(r"^\d{4}-\d{2}-\d{2}-\d{4}$")
EXCLUDE_ENTRY = "/.kaizen/"
EXCLUDE_NAMES = frozenset({".kaizen/", "/.kaizen/"})


def _run_git(repo: Path, *args: str) -> str:
    """Run git in `repo` and return stripped stdout, or raise RuntimeError."""
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        detail = result.stderr.strip() or result.stdout.strip() or "git command failed"
        raise RuntimeError(detail)
    return result.stdout.strip()


def _main_checkout_and_common_dir(repo: Path) -> tuple[Path, Path]:
    """Return `(main_checkout, git_common_dir)` for `repo`."""
    common_dir = Path(_run_git(repo, "rev-parse", "--path-format=absolute", "--git-common-dir"))
    return common_dir.parent, common_dir


def _ensure_exclude(common_dir: Path) -> None:
    """Ensure `<git-common-dir>/info/exclude` ignores `/.kaizen/` without duplicates."""
    exclude_path = common_dir / "info" / "exclude"
    exclude_path.parent.mkdir(parents=True, exist_ok=True)
    existing = exclude_path.read_text(encoding="utf-8") if exclude_path.exists() else ""
    lines = {line.strip() for line in existing.splitlines() if line.strip()}
    if lines & EXCLUDE_NAMES:
        return
    prefix = "" if (not existing or existing.endswith("\n")) else "\n"
    exclude_path.write_text(f"{existing}{prefix}{EXCLUDE_ENTRY}\n", encoding="utf-8")


def _ensure_store(repo: Path) -> Path:
    """Exclude and create `<main-checkout>/.kaizen/`, returning its path."""
    main_checkout, common_dir = _main_checkout_and_common_dir(repo)
    _ensure_exclude(common_dir)
    kaizen_dir = main_checkout / ".kaizen"
    kaizen_dir.mkdir(parents=True, exist_ok=True)
    return kaizen_dir


def _validate_slug(slug: str) -> None:
    """Reject empty, traversal, or unsafe slug names."""
    if not SLUG_RE.fullmatch(slug) or ".." in slug:
        raise ValueError(f"invalid slug {slug!r}: use [A-Za-z0-9._-] without '..' or slashes")


def _parse_now(raw: str | None) -> datetime:
    """Parse strict `YYYY-MM-DD-HHMM` or return current local time."""
    if raw is None:
        return datetime.now().astimezone()
    if not NOW_RE.fullmatch(raw):
        raise ValueError(f"invalid --now {raw!r}: expected YYYY-MM-DD-HHMM")
    try:
        return datetime.strptime(raw, "%Y-%m-%d-%H%M").replace(tzinfo=UTC)
    except ValueError as exc:
        raise ValueError(f"invalid --now {raw!r}: expected YYYY-MM-DD-HHMM") from exc


def _render_template(slug: str, branch: str, date_str: str) -> str:
    """Return the markdown template for a new kaizen record."""
    return (
        "---\n"
        f"date: {date_str}\n"
        f"branch: {branch}\n"
        "status: not-done\n"
        "pr:\n"
        "---\n"
        "\n"
        f"# Kaizen — {slug}\n"
        "\n"
        "## 1. What went wrong?\n"
        "\n"
        "## 2. What was difficult?\n"
        "\n"
        "## 3. How do we do better tomorrow?\n"
        "\n"
        "## 4. What can we leave in better shape?\n"
        "\n"
        "## 5. What can go?\n"
    )


def _write_unique_record(kaizen_dir: Path, stamp: str, slug: str, content: str) -> Path:
    """Create `<stamp>-<slug>.md` atomically, adding `-2`, `-3`, ... on collision."""
    attempt = 1
    while True:
        suffix = "" if attempt == 1 else f"-{attempt}"
        target = kaizen_dir / f"{stamp}-{slug}{suffix}.md"
        try:
            with target.open("x", encoding="utf-8") as handle:
                handle.write(content)
        except FileExistsError:
            attempt += 1
            continue
        return target


def _unquote_yaml(value: str) -> str:
    """Strip one pair of matching outer single or double quotes."""
    if len(value) > 1 and value[0] == value[-1] and value[0] in {'"', "'"}:
        return value[1:-1]
    return value


def _format_pr(pr_ref: str) -> str:
    """Validate and YAML-quote a `pr:` frontmatter value."""
    if "\n" in pr_ref or "\r" in pr_ref:
        raise ValueError(f"invalid --pr {pr_ref!r}: must be a single line")
    if pr_ref.startswith("#"):
        if '"' in pr_ref:
            escaped = pr_ref.replace("'", "''")
            return f"'{escaped}'"
        return f'"{pr_ref}"'
    return pr_ref


def _parse_frontmatter(text: str) -> dict[str, str]:
    """Parse key-value pairs from the leading `--- ... ---` block only."""
    lines = text.splitlines()
    if not lines or lines[0] != "---":
        return {}
    fields: dict[str, str] = {}
    for line in lines[1:]:
        if line == "---":
            return fields
        key, sep, value = line.partition(":")
        if sep:
            fields[key.strip()] = _unquote_yaml(value.strip())
    return {}


def _split_eol(line: str) -> tuple[str, str]:
    """Split a line into `(content, eol)` preserving CRLF or LF."""
    if line.endswith("\r\n"):
        return line[:-2], "\r\n"
    if line.endswith("\n"):
        return line[:-1], "\n"
    return line, ""


def _update_frontmatter(path: Path, pr_ref: str | None) -> str:
    """Set `status: done` (and optional `pr:`) inside the leading frontmatter block only."""
    text = path.read_bytes().decode("utf-8")
    lines = text.splitlines(keepends=True)
    if not lines or _split_eol(lines[0])[0] != "---":
        raise ValueError(f"{path}: missing leading frontmatter")
    closing_idx = next(
        (idx for idx in range(1, len(lines)) if _split_eol(lines[idx])[0] == "---"),
        None,
    )
    if closing_idx is None:
        raise ValueError(f"{path}: missing closing frontmatter delimiter")

    header_eol = _split_eol(lines[0])[1] or "\n"
    header = lines[1:closing_idx]
    has_status = False
    has_pr = False
    updated_header: list[str] = []

    formatted_pr = _format_pr(pr_ref) if pr_ref is not None else None
    for line in header:
        content, eol = _split_eol(line)
        key, sep, _ = content.partition(":")
        name = key.strip() if sep else ""
        if name == "status":
            updated_header.append(f"status: done{eol or header_eol}")
            has_status = True
        elif name == "pr" and formatted_pr is not None:
            updated_header.append(f"pr: {formatted_pr}{eol or header_eol}")
            has_pr = True
        else:
            updated_header.append(line)

    if not has_status:
        raise ValueError(f"{path}: missing status field in frontmatter")
    if formatted_pr is not None and not has_pr:
        updated_header.append(f"pr: {formatted_pr}{header_eol}")

    return lines[0] + "".join(updated_header) + "".join(lines[closing_idx:])


def _cmd_ensure(args: argparse.Namespace) -> int:
    kaizen_dir = _ensure_store(Path(args.repo))
    print(kaizen_dir)
    return 0


def _cmd_create(args: argparse.Namespace) -> int:
    _validate_slug(args.slug)
    moment = _parse_now(args.now)
    repo = Path(args.repo)
    branch = args.branch or _run_git(repo, "branch", "--show-current") or "HEAD"
    kaizen_dir = _ensure_store(repo)
    content = _render_template(args.slug, branch, moment.strftime("%Y-%m-%dT%H:%M"))
    created = _write_unique_record(kaizen_dir, moment.strftime("%Y-%m-%d-%H%M"), args.slug, content)
    print(created)
    return 0


def _cmd_list(args: argparse.Namespace) -> int:
    main_checkout, _ = _main_checkout_and_common_dir(Path(args.repo))
    kaizen_dir = main_checkout / ".kaizen"
    if not kaizen_dir.is_dir():
        return 0
    rows: list[tuple[str, str, str, Path]] = []
    for path in kaizen_dir.glob("*.md"):
        if not path.is_file():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as exc:
            print(f"warning: skipping unreadable record {path}: {exc}", file=sys.stderr)
            continue
        fields = _parse_frontmatter(text)
        status = fields.get("status", "")
        if args.status not in {"all", status}:
            continue
        rows.append((fields.get("date", ""), status, fields.get("branch", ""), path))
    rows.sort(key=lambda item: (item[0], item[3].name), reverse=True)
    for date_val, status, branch, path in rows:
        print(f"{date_val}\t{status}\t{branch}\t{path}")
    return 0


def _cmd_mark_done(args: argparse.Namespace) -> int:
    updates: list[tuple[Path, str]] = []
    for raw_path in args.files:
        path = Path(raw_path)
        if not path.is_file():
            raise ValueError(f"{path}: file does not exist")
        updates.append((path, _update_frontmatter(path, args.pr)))
    for path, content in updates:
        path.write_bytes(content.encode("utf-8"))
        print(path)
    return 0


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Manage git-excluded .kaizen/ retro records.")
    sub = parser.add_subparsers(dest="command", required=True)

    ensure_p = sub.add_parser("ensure", help="Exclude and create <main-checkout>/.kaizen/.")
    ensure_p.add_argument("--repo", default=".", help="Repository or worktree path.")
    ensure_p.set_defaults(handler=_cmd_ensure)

    create_p = sub.add_parser("create", help="Create a new timestamped kaizen record.")
    create_p.add_argument("slug", help="Short record name ([A-Za-z0-9._-]).")
    create_p.add_argument("--branch", default=None, help="Branch name (defaults to current).")
    create_p.add_argument("--repo", default=".", help="Repository or worktree path.")
    create_p.add_argument("--now", default=None, help="Timestamp override (YYYY-MM-DD-HHMM).")
    create_p.set_defaults(handler=_cmd_create)

    list_p = sub.add_parser("list", help="List kaizen records newest-first.")
    list_p.add_argument(
        "--status",
        choices=("not-done", "done", "all"),
        default="all",
        help="Filter by frontmatter status.",
    )
    list_p.add_argument("--repo", default=".", help="Repository or worktree path.")
    list_p.set_defaults(handler=_cmd_list)

    done_p = sub.add_parser("mark-done", help="Mark kaizen record(s) done in frontmatter.")
    done_p.add_argument("files", nargs="+", help="Record path(s) to update.")
    done_p.add_argument("--pr", default=None, help="Pull request reference (for example #1005).")
    done_p.set_defaults(handler=_cmd_mark_done)

    return parser


def main(argv: list[str] | None = None) -> int:
    """CLI entry point for `kaizen_store.py`."""
    args = _build_parser().parse_args(argv)
    try:
        return int(args.handler(args))
    except (OSError, RuntimeError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
