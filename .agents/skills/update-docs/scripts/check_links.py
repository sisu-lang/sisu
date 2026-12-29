"""Check the links and paths in Markdown files.

A relative link or image source must resolve, anchors included. Each repository path written as
code in prose, such as `crates/sisuc/src/main.rs`, must be tracked by git or ignored on purpose.
Each Rust file named by its last parts, such as `lexer.rs` or `check/mod.rs`, must end a tracked
path.

Usage: python3 check_links.py FILE.md... Prints each broken link or path and exits 1 if any.
A git command that fails stops the script with its error, so no path reads as missing because of it.
"""

import re
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

INLINE = re.compile(r'\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)')
REF_DEF = re.compile(r'^\s*\[[^\]]+\]:\s+<?(\S+?)>?(?:\s+"[^"]*")?\s*$', re.MULTILINE)
ATTR = re.compile(r'\b(src|href|srcset)="([^"]+)"')
FENCE = re.compile(r"`{3,}|~{3,}")
# A code span naming a path under one of the repository's top-level directories. Placeholders
# such as `<name>` and globs such as `*.md` do not match, so they are not checked.
REPO_PATH = re.compile(r"`((?:crates|docs|scripts|\.agents|\.cargo|\.config|\.github)/[\w./-]*)`")
# A code span naming a Rust file without its directory, such as `lexer.rs`. A module that
# becomes a directory leaves such names stale.
RUST_FILE = re.compile(
    r"`(?!(?:crates|docs|scripts|\.agents|\.cargo|\.config|\.github)/)([\w-]+(?:/[\w-]+)*\.rs)`"
)
DIAG_FILE = re.compile(r"^([EW]\d{4})\.md$")
DIAG_REF = re.compile(r"\[([EW]\d{4})\]")
ROOT = Path(__file__).resolve().parents[4]


def git(*args: str, answers: tuple[int, ...] = (0,)) -> subprocess.CompletedProcess[str]:
    """Run git in the repository root, and stop the script on an exit code not in `answers`."""
    done = subprocess.run(
        ["git", "-C", str(ROOT), *args], capture_output=True, text=True, check=False
    )
    if done.returncode not in answers:
        sys.exit(f"check_links: git {' '.join(args)}: {done.stderr.strip()}")
    return done


# What a clean checkout holds: each tracked file and each directory above one. Checking the
# working tree instead would pass on local files that CI's checkout lacks.
TRACKED: set[str] = set()
for name in git("ls-files", "-z").stdout.split("\0"):
    parts = name.split("/")
    TRACKED.update("/".join(parts[:i]) for i in range(1, len(parts) + 1))


def in_repo(path: str) -> bool:
    """Tell whether `path` is tracked, or ignored on purpose like `docs/superpowers/`."""
    return (
        path.rstrip("/") in TRACKED
        or git("check-ignore", "-q", path, answers=(0, 1)).returncode == 0
    )


def fence_after(line: str, fence: str | None) -> str | None:
    """Return the fence that is open after `line`, when `fence` is open before it (None: no fence).

    A fence closes only on a line of its character, at least as long, with only spaces or tabs
    after it, so a ```` fence can show a ``` one.
    """
    run = FENCE.match(line)
    if fence is None:
        return run and run[0]
    closes = (
        run
        and run[0][0] == fence[0]
        and len(run[0]) >= len(fence)
        and not line[run.end() :].strip(" \t")
    )
    return None if closes else fence


def prose(path: Path) -> str:
    """Return the file's text with fenced code blocks removed, each line read once."""
    kept: list[str] = []
    fence: str | None = None
    for line in path.read_text().split("\n"):
        before, fence = fence, fence_after(line, fence)
        if before is None and fence is None:
            kept.append(line)
    return "\n".join(kept)


def anchors(path: Path) -> Iterator[str]:
    """Yield GitHub's heading slugs: link text kept, punctuation dropped, duplicates numbered."""
    seen: dict[str, int] = {}
    for heading in re.findall(r"^#{1,6}\s+(.*?)\s*#*\s*$", prose(path), re.MULTILINE):
        text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", heading).replace("`", "")
        slug = re.sub(r"[^\w\- ]", "", text.lower()).replace(" ", "-")
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        yield slug if count == 0 else f"{slug}-{count}"


def targets(text: str) -> Iterator[str]:
    """Yield each link target in `text`: inline links, reference definitions and attributes."""
    for m in INLINE.finditer(text):
        yield m.group(1)
    for m in REF_DEF.finditer(text):
        yield m.group(1)
    for attr, value in ATTR.findall(text):
        if attr == "srcset":
            yield from (part.split()[0] for part in value.split(",") if part.strip())
        else:
            yield value


def load_diagnostic_codes(root: Path) -> tuple[set[str], set[str]]:
    """Return `(live_codes, retired_codes)` from `root/docs/diagnostics`."""
    live: set[str] = set()
    retired: set[str] = set()
    diag_dir = root / "docs" / "diagnostics"
    if not diag_dir.is_dir():
        return live, retired
    for path in diag_dir.glob("*.md"):
        match = DIAG_FILE.match(path.name)
        if match is None:
            continue
        text = path.read_text(encoding="utf-8")
        first_heading = next((line for line in text.splitlines() if line.startswith("#")), "")
        if "retired" in first_heading.lower() or "Status: retired" in text:
            retired.add(match.group(1))
        else:
            live.add(match.group(1))
    return live, retired


def check_diagnostic_refs(
    md: Path, text: str, root: Path, live_codes: set[str], retired_codes: set[str]
) -> int:
    """Flag retired or unknown `[E0001]`-style diagnostic references in live docs."""
    try:
        rel = md.resolve().relative_to(root.resolve())
    except ValueError:
        return 0
    parts = rel.parts
    if len(parts) < 2 or parts[0] != "docs":  # noqa: PLR2004  docs/<section>/...
        return 0
    if parts[1] == "diagnostics":
        file_match = DIAG_FILE.match(md.name)
        if file_match and file_match.group(1) in retired_codes:
            return 0
    elif parts[1] != "reference":
        return 0
    bad = 0
    for code in DIAG_REF.findall(text):
        if code in retired_codes:
            print(f"{md}: link to retired diagnostic [{code}]")
            bad += 1
        elif code not in live_codes:
            print(f"{md}: unknown diagnostic [{code}]")
            bad += 1
    return bad


def main() -> None:
    """Check each file named on the command line, print each broken link and exit."""
    live_codes, retired_codes = load_diagnostic_codes(ROOT)
    bad = 0
    for md in map(Path, sys.argv[1:]):
        text = prose(md)
        for target in targets(text):
            if re.match(r"[a-z][a-z0-9+.-]*:", target):
                continue
            file, _, anchor = target.split("?")[0].partition("#")
            dest = (md.parent / file).resolve() if file else md.resolve()
            if not dest.exists():
                print(f"{md}: missing {target}")
                bad += 1
            elif anchor and dest.suffix == ".md" and anchor.lower() not in set(anchors(dest)):
                print(f"{md}: missing anchor {target}")
                bad += 1
        for path in REPO_PATH.findall(text):
            if not in_repo(path):
                print(f"{md}: missing path `{path}`")
                bad += 1
        for name in RUST_FILE.findall(text):
            if not any(path == name or path.endswith("/" + name) for path in TRACKED):
                print(f"{md}: no tracked file ends with `{name}`")
                bad += 1
        bad += check_diagnostic_refs(md, text, ROOT, live_codes, retired_codes)
    print("broken:", bad)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
