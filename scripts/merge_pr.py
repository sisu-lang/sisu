"""Squash-merges a pull request of sisu-lang/sisu when it is safe, and removes its local worktree.

Usage: python3 scripts/merge_pr.py [--cleanup] PR [REPO_ROOT]

Run it only after the user says to merge. It stops, with no merge, when a check fails or the head
does not contain main. It waits for running checks, merges at the head it checked, waits for each
`Closes #N` issue to close, and removes a clean local worktree whose branch is at the merged head.
After merging, it fast-forwards a clean `main` checkout and runs best-effort `codegraph sync` when
`.codegraph/` exists.
With `--cleanup`, it merges nothing. It is for a pull request that was merged in the GitHub UI.
It removes the same worktree and branch, under the same rules.
It calls `gh api` (REST), so it needs the network: run it with the sandbox off.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

REPO = "repos/sisu-lang/sisu"
POLL = float(os.environ.get("MERGE_PR_POLL", "30"))
CHECKS_LIMIT = float(os.environ.get("MERGE_PR_CHECKS_LIMIT", str(90 * 60)))
NO_CHECKS_LIMIT = min(CHECKS_LIMIT, 10 * 60)
ISSUES_LIMIT = 120
CLOSES = re.compile(r"^Closes #(\d+)\s*$", re.MULTILINE | re.IGNORECASE)
PASSED = {"success", "skipped", "neutral"}


class Stop(Exception):  # noqa: N818  a signal to stop with no merge, not a fault: `merge` catches it to read again, `main` to exit with 1
    """A reason to stop with no merge: `main` prints the message and returns 1."""


def run(args: list[str]) -> str:
    """Run the command `args` and return its stdout; raise Stop when it fails."""
    try:
        return subprocess.run(args, capture_output=True, text=True, check=True).stdout
    except subprocess.CalledProcessError as e:
        raise Stop(f"{' '.join(args[:4])}: {e.stderr.strip() or e}") from None


def gh(*args: str) -> Any:  # noqa: ANN401  gh answers with JSON of any shape
    """Run `gh api` with `args`, and return its JSON answer, or None for no output."""
    out = run(["gh", "api", *args])
    return json.loads(out) if out.strip() else None


def wait_for_checks(pr: dict[str, Any], sha: str) -> list[str]:
    """Return the checks that did not pass, after every check ends.

    It stops at the time limit, and when main moves while a check runs: the head must then merge
    main and run its checks again.
    """
    start = time.monotonic()
    while True:
        page = gh(f"{REPO}/commits/{sha}/check-runs?per_page=100")
        runs = page["check_runs"]
        if page["total_count"] > len(runs):
            raise Stop(f"{page['total_count']} checks, more than one page: merge by hand")
        if runs and all(r["status"] == "completed" for r in runs):
            return [
                f"{r['name']}: {r['conclusion']}" for r in runs if r["conclusion"] not in PASSED
            ]
        waited = time.monotonic() - start
        if not runs and waited >= NO_CHECKS_LIMIT:
            raise Stop("the head has no checks")
        if waited >= CHECKS_LIMIT:
            raise Stop("the checks did not end in time")
        check_base(pr, sha)
        time.sleep(POLL)


def check_base(pr: dict[str, Any], sha: str) -> None:
    """Raise Stop when the head `sha` does not contain the base branch of the pull request."""
    if gh(f"{REPO}/compare/{pr['base']['ref']}...{sha}")["behind_by"]:
        raise Stop(
            f"{pr['head']['ref']} does not contain {pr['base']['ref']}: merge it, run make test"
        )


def wait_for_issues(numbers: list[str]) -> list[str]:
    """Return `#N state` for each issue, after all close or the time limit."""
    start = time.monotonic()
    while True:
        states = {n: gh(f"{REPO}/issues/{n}")["state"] for n in numbers}
        if all(s == "closed" for s in states.values()) or time.monotonic() - start >= ISSUES_LIMIT:
            return [f"#{n} {s}" for n, s in states.items()]
        time.sleep(min(POLL, 5))


def git(root: str, *args: str) -> str:
    """Run git in `root` with `args`, and return its stdout."""
    return run(["git", "-C", root, *args])


def local_head(root: str, branch: str) -> str | None:
    """Return the commit SHA of local `branch` in `root`, or None when no such branch exists."""
    done = subprocess.run(
        ["git", "-C", root, "rev-parse", "--verify", "--quiet", f"refs/heads/{branch}"],
        capture_output=True,
        text=True,
        check=False,
    )
    return done.stdout.strip() if done.returncode == 0 else None


def remove_worktree(root: str, branch: str, sha: str) -> str:
    """Remove the worktree of `branch` and the branch, only when it is clean and at `sha`."""
    path = None
    for block in git(root, "worktree", "list", "--porcelain").split("\n\n"):
        fields = dict(line.split(" ", 1) for line in block.splitlines() if " " in line)
        if fields.get("branch") == f"refs/heads/{branch}":
            path = fields["worktree"]
            if fields.get("HEAD") != sha:
                return f"kept {path}: its head is not the merged head"
    if path is None:
        return f"no local worktree for {branch}"
    if git(path, "status", "--porcelain"):
        return f"kept {path}: it has uncommitted changes"
    # No --force: git checks again for changes when it removes the worktree.
    git(root, "worktree", "remove", path)
    # The branch delete writes .git/config. A separate short command lowers the chance that the
    # sandbox of another command puts its lock file there first.
    git(root, "branch", "-D", branch)
    return f"removed {path} and branch {branch}"


def _ff_main_if_clean(root: str) -> None:
    """Fast-forward `main` in `root` when it is checked out and clean of tracked edits."""
    try:
        branch = subprocess.run(
            ["git", "-C", root, "symbolic-ref", "--short", "-q", "HEAD"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if branch.returncode != 0 or branch.stdout.strip() != "main":
            return
        status = subprocess.run(
            ["git", "-C", root, "status", "--porcelain", "--untracked-files=no"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if status.returncode != 0 or status.stdout.strip():
            return
        fetch = subprocess.run(
            ["git", "-C", root, "fetch", "origin", "main"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        if fetch.returncode == 0:
            subprocess.run(
                ["git", "-C", root, "merge", "--ff-only", "origin/main"],
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
    except (subprocess.TimeoutExpired, OSError):
        return


def sync_codegraph(root: str) -> str | None:
    """Best-effort sync of `.codegraph` in `root`, returning status text or None."""
    if not (Path(root) / ".codegraph").is_dir() or shutil.which("codegraph") is None:
        return None
    _ff_main_if_clean(root)
    try:
        done = subprocess.run(
            ["codegraph", "sync", "-q"],
            cwd=root,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    except (subprocess.TimeoutExpired, OSError) as e:
        return f"codegraph sync warning: {e}"
    if done.returncode != 0:
        detail = done.stderr.strip() or f"exit {done.returncode}"
        return f"codegraph sync warning: {detail}"
    return "codegraph synced"


def merge(number: str, root: str) -> None:
    """Squash-merge the pull request `number` when it is safe, then remove its worktree."""
    pr = gh(f"{REPO}/pulls/{number}")
    if pr["state"] != "open":
        raise Stop(f"#{number} is {pr['state']}")
    sha = pr["head"]["sha"]
    try:
        check_base(pr, sha)
    except Stop:
        # Right after a push, GitHub can still answer with the old head. Skip the wait when the
        # head already matches the local branch.
        if local_head(root, pr["head"]["ref"]) == sha:
            raise
        time.sleep(POLL)
        pr = gh(f"{REPO}/pulls/{number}")
        sha = pr["head"]["sha"]
        check_base(pr, sha)
    failed = wait_for_checks(pr, sha)
    if failed:
        raise Stop("; ".join(failed))
    # main can move during the wait.
    check_base(pr, sha)
    merged = gh(
        "-X",
        "PUT",
        f"{REPO}/pulls/{number}/merge",
        "-f",
        "merge_method=squash",
        "-f",
        f"sha={sha}",
        "-f",
        f"commit_title={pr['title']} (#{number})",
    )
    print(f"merged #{number} as {merged['sha'][:8]}")
    issues = CLOSES.findall(pr["body"] or "")
    if issues:
        print("issues: " + ", ".join(wait_for_issues(issues)))
    print(remove_worktree(root, pr["head"]["ref"], sha))
    synced = sync_codegraph(root)
    if synced is not None:
        print(synced)


def cleanup(number: str, root: str) -> None:
    """Remove the worktree of the merged pull request `number`; raise Stop when it is not merged."""
    pr = gh(f"{REPO}/pulls/{number}")
    if not pr["merged"]:
        raise Stop(f"#{number} is not merged")
    print(remove_worktree(root, pr["head"]["ref"], pr["head"]["sha"]))


def main(argv: list[str]) -> int:
    """Run the command line `argv`, and return the exit code."""
    parser = argparse.ArgumentParser(description="Squash-merges a pull request of sisu-lang/sisu.")
    parser.add_argument("pr")
    parser.add_argument("root", nargs="?", default=".")
    parser.add_argument("--cleanup", action="store_true", help="remove the worktree of a merged PR")
    args = parser.parse_intermixed_args(argv)
    try:
        (cleanup if args.cleanup else merge)(args.pr, args.root)
    except Stop as e:
        print(f"merge_pr: FAIL: {e}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
