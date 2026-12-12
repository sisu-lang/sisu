"""Decide whether a pull request diff must run the Rust `Test` job in CI.

Usage: python3 ci_needs_test.py [-C REPO] BASE_REF HEAD_REF.

Prints `false` only when every changed path sits in the non-tested allowlist.
Prints `true` otherwise.
"""

import argparse
import subprocess
import sys
from collections.abc import Iterable
from pathlib import Path

# Top-level files that the `Test` job does not read or execute.
SKIP_EXACT = frozenset(
    {
        "AGENTS.md",
        "CODING_STANDARDS.md",
        "CONTRIBUTING.md",
        "GLOSSARY.md",
        "LICENSE",
        "Makefile",
        "README.md",
        "_typos.toml",
        ".shellcheckrc",
        "codspeed.yml",
        "codspeed-main.yml",
        "deny.toml",
        "install.sh",
        "prek.toml",
        "pyrefly.toml",
        "ruff.toml",
    }
)
# Directories whose files the `Test` job never reads.
SKIP_PREFIXES = (
    ".agents/",
    ".claude/",
    ".greptile/",
)
# Files under `docs/`, `.github/`, and `scripts/` that the `Test` job reads or executes.
TEST_DOCS_EXACT = frozenset({"docs/register.md"})
TEST_DOCS_PREFIXES = ("docs/diagnostics/", "docs/reference/")
TEST_GITHUB_EXACT = frozenset({".github/workflows/ci.yml"})
TEST_GITHUB_PREFIXES = (".github/actions/install-llvm/",)
TEST_SCRIPTS_EXACT = frozenset(
    {
        "scripts/build-runtime.sh",
        "scripts/changed_tests.py",
        "scripts/ci_needs_test.py",
        "scripts/install-llvm.sh",
        "scripts/nextest_filters.py",
        "scripts/slow_tests.py",
        "scripts/test_health.py",
        "scripts/test_names.py",
        "scripts/test_names_baseline.txt",
    }
)


def path_skips_test(path: str) -> bool:
    """Tell whether changes to `path` alone cannot affect the Rust `Test` job."""
    if path.endswith(".rs"):
        return False
    if path in SKIP_EXACT or path.startswith(SKIP_PREFIXES):
        return True
    if path.startswith("docs/"):
        return path not in TEST_DOCS_EXACT and not path.startswith(TEST_DOCS_PREFIXES)
    if path.startswith(".github/"):
        return path not in TEST_GITHUB_EXACT and not path.startswith(TEST_GITHUB_PREFIXES)
    if path.startswith("scripts/"):
        return path not in TEST_SCRIPTS_EXACT
    return False


def needs_test(paths: Iterable[str]) -> bool:
    """Tell whether a diff touching `paths` must run the Rust `Test` job."""
    items = list(paths)
    if not items:
        return True
    return any(not path_skips_test(path) for path in items)


def git(repo: Path | str, *args: str) -> str:
    """Run git in `repo` with `args`, and return its stdout."""
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="surrogateescape",
        check=True,
    ).stdout


def changed_files(base_ref: str, head_ref: str, repo: Path | str = ".") -> list[str]:
    """Return paths changed between `merge-base(base_ref, head_ref)` and `head_ref`."""
    base = git(repo, "merge-base", base_ref, head_ref).strip()
    out = git(
        repo,
        "-c",
        "core.quotepath=off",
        "diff",
        "-z",
        "--no-renames",
        "--name-only",
        base,
        head_ref,
        "--",
    )
    return [path for path in out.split("\0") if path]


def main(argv: list[str] | None = None) -> int:
    """Print `true` or `false` for the diff between `base_ref` and `head_ref`."""
    parser = argparse.ArgumentParser(description="Decide whether CI must run the Rust Test job.")
    parser.add_argument("-C", "--repo", default=".", help="repository path")
    parser.add_argument("base_ref", help="base ref, such as origin/main")
    parser.add_argument("head_ref", help="head ref, such as HEAD")
    args = parser.parse_args(argv)
    print("true" if needs_test(changed_files(args.base_ref, args.head_ref, args.repo)) else "false")
    return 0


if __name__ == "__main__":
    sys.exit(main())
