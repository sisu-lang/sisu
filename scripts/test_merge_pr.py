"""Unit tests for merge_pr.py: python3 -m unittest discover -s scripts -p 'test_*.py'.

Each test runs the script with a fake `gh` on PATH that answers from a table and logs each call,
on a small repository with one worktree.
"""

import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Any, override
from unittest import mock

import merge_pr as mp

SCRIPT = Path(__file__).resolve().parent / "merge_pr.py"
# A pre-commit hook runs these tests with GIT_DIR and the other GIT_ variables set to the outer repository.
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
# The fake gh finds the answer for the first argument that names an endpoint. A list answers in
# order, one item per call, and then repeats its last item.
FAKE_GH = f"""#!{sys.executable}
import json, os, sys
args = sys.argv[2:]
with open(os.environ['GH_LOG'], 'a') as f:
    f.write(json.dumps(args) + '\\n')
table = json.load(open(os.environ['GH_TABLE']))
endpoint = next(a for a in args if a.startswith('repos/')).split('?')[0]
answer = table[endpoint]
if isinstance(answer, list):
    calls = sum(endpoint in line for line in open(os.environ['GH_LOG']))
    answer = answer[min(calls, len(answer)) - 1]
print(json.dumps(answer))
"""


class MergePr(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        fake = bin_dir / "gh"
        fake.write_text(FAKE_GH)
        fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
        self.repo, self.tree = self.dir / "repo", self.dir / "tree"
        self.git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-C"]
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True, env=ENV)
        subprocess.run(
            [*self.git, str(self.repo), "commit", "-q", "--allow-empty", "-m", "one"],
            check=True,
            env=ENV,
        )
        subprocess.run(
            [*self.git, str(self.repo), "worktree", "add", "-q", "-b", "fix/x", str(self.tree)],
            check=True,
            env=ENV,
        )
        self.sha = subprocess.run(
            ["git", "-C", str(self.tree), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        self.log = self.dir / "log"
        self.env = dict(
            ENV,
            PATH=f"{bin_dir}:{ENV['PATH']}",
            GH_LOG=str(self.log),
            GH_TABLE=str(self.dir / "table.json"),
            MERGE_PR_POLL="0",
        )

    def run_script(self, *args: str, **changes: object) -> subprocess.CompletedProcess[str]:
        r = "repos/sisu-lang/sisu"
        done = {"name": "Test", "status": "completed", "conclusion": "success"}
        table: dict[str, object] = {
            f"{r}/pulls/7": {
                "state": "open",
                "title": "Fix x",
                "body": "Text\n\nCloses #3\n",
                "head": {"sha": self.sha, "ref": "fix/x"},
                "base": {"ref": "main"},
            },
            f"{r}/compare/main...{self.sha}": {"behind_by": 0},
            f"{r}/commits/{self.sha}/check-runs": {
                "total_count": 2,
                "check_runs": [
                    done,
                    {"name": "Test (ARM64)", "status": "completed", "conclusion": "skipped"},
                ],
            },
            f"{r}/pulls/7/merge": {"merged": True, "sha": "abcdef0123"},
            f"{r}/issues/3": {"state": "closed"},
        }
        table.update({f"{r}/{k}": v for k, v in changes.items()})
        (self.dir / "table.json").write_text(json.dumps(table))
        args = args or ("7",)
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args, str(self.repo)],
            capture_output=True,
            text=True,
            env=self.env,
            check=False,
        )

    def checks(self, *runs: Mapping[str, object], total: int | None = None) -> dict[str, Any]:
        return {"total_count": len(runs) if total is None else total, "check_runs": list(runs)}

    def merges(self) -> list[list[str]]:
        calls = [json.loads(line) for line in self.log.read_text().splitlines()]
        return [c for c in calls if "PUT" in c]

    def test_a_green_pull_request_should_merge_at_its_checked_head_and_remove_its_worktree(
        self,
    ) -> None:
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        [merge] = self.merges()
        self.assertIn(f"sha={self.sha}", merge)
        self.assertIn("commit_title=Fix x (#7)", merge)
        self.assertIn("issues: #3 closed", result.stdout)
        self.assertFalse(self.tree.exists())
        branches = subprocess.run(
            ["git", "-C", str(self.repo), "branch", "--list", "fix/x"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout
        self.assertEqual(branches, "")

    def test_a_failed_check_should_stop_before_the_merge(self) -> None:
        failed = {"name": "Test", "status": "completed", "conclusion": "failure"}
        result = self.run_script(**{f"commits/{self.sha}/check-runs": self.checks(failed)})
        self.assertEqual(result.returncode, 1)
        self.assertIn("Test: failure", result.stdout)
        self.assertEqual(self.merges(), [])

    def test_a_head_behind_main_should_stop_before_the_merge(self) -> None:
        result = self.run_script(**{f"compare/main...{self.sha}": {"behind_by": 2}})
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not contain main", result.stdout)
        self.assertEqual(self.merges(), [])

    def test_a_head_behind_main_should_not_wait_when_the_local_branch_is_at_the_head(
        self,
    ) -> None:
        result = self.run_script(**{f"compare/main...{self.sha}": {"behind_by": 2}})
        self.assertEqual(result.returncode, 1)
        calls = self.log.read_text().splitlines()
        self.assertEqual(sum("pulls/7" in line for line in calls), 1)

    def test_a_worktree_with_changes_should_stay_after_the_merge(self) -> None:
        (self.tree / "note").write_text("draft\n")
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("it has uncommitted changes", result.stdout)
        self.assertTrue((self.tree / "note").exists())

    def test_a_worktree_with_a_commit_after_the_merged_head_should_stay(self) -> None:
        subprocess.run(
            [*self.git, str(self.tree), "commit", "-q", "--allow-empty", "-m", "two"],
            check=True,
            env=ENV,
        )
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("its head is not the merged head", result.stdout)
        self.assertTrue(self.tree.exists())

    def test_a_running_check_should_be_waited_for_before_the_merge(self) -> None:
        running = {"name": "Test", "status": "in_progress", "conclusion": None}
        done = dict(running, status="completed", conclusion="success")
        result = self.run_script(
            **{f"commits/{self.sha}/check-runs": [self.checks(running), self.checks(done)]}
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(len(self.merges()), 1)

    def test_a_head_with_no_checks_should_stop_before_the_merge(self) -> None:
        self.env["MERGE_PR_CHECKS_LIMIT"] = "0"
        result = self.run_script(**{f"commits/{self.sha}/check-runs": self.checks()})
        self.assertEqual(result.returncode, 1)
        self.assertIn("the head has no checks", result.stdout)
        self.assertEqual(self.merges(), [])

    def test_checks_on_a_second_page_should_stop_before_the_merge(self) -> None:
        done = {"name": "Test", "status": "completed", "conclusion": "success"}
        result = self.run_script(**{f"commits/{self.sha}/check-runs": self.checks(done, total=101)})
        self.assertEqual(result.returncode, 1)
        self.assertIn("more than one page", result.stdout)
        self.assertEqual(self.merges(), [])

    def test_a_closed_pull_request_should_not_merge(self) -> None:
        result = self.run_script(**{"pulls/7": {"state": "closed"}})
        self.assertEqual(result.returncode, 1)
        self.assertIn("#7 is closed", result.stdout)
        self.assertEqual(self.merges(), [])

    def test_main_that_moves_during_the_wait_should_stop_the_merge(self) -> None:
        result = self.run_script(
            **{f"compare/main...{self.sha}": [{"behind_by": 0}, {"behind_by": 1}]}
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not contain main", result.stdout)
        self.assertEqual(self.merges(), [])

    def test_main_that_moves_while_a_check_runs_should_stop_before_the_checks_end(self) -> None:
        running = {"name": "Test", "status": "in_progress", "conclusion": None}
        done = dict(running, status="completed", conclusion="success")
        result = self.run_script(
            **{
                f"compare/main...{self.sha}": [{"behind_by": 0}, {"behind_by": 1}],
                f"commits/{self.sha}/check-runs": [self.checks(running), self.checks(done)],
            }
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not contain main", result.stdout)
        self.assertEqual(self.merges(), [])
        calls = self.log.read_text().splitlines()
        self.assertEqual(sum("check-runs" in line for line in calls), 1)

    def test_cleanup_of_an_open_pull_request_should_stop_and_keep_the_worktree(self) -> None:
        result = self.run_script(
            "--cleanup",
            "7",
            **{
                "pulls/7": {
                    "state": "open",
                    "merged": False,
                    "head": {"sha": self.sha, "ref": "fix/x"},
                }
            },
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("#7 is not merged", result.stdout)
        self.assertTrue(self.tree.exists())

    def test_cleanup_of_a_merged_pull_request_should_remove_its_worktree_and_branch(self) -> None:
        merged = {"state": "closed", "merged": True, "head": {"sha": self.sha, "ref": "fix/x"}}
        result = self.run_script("--cleanup", "7", **{"pulls/7": merged})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("removed", result.stdout)
        self.assertFalse(self.tree.exists())
        branches = subprocess.run(
            ["git", "-C", str(self.repo), "branch", "--list", "fix/x"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout
        self.assertEqual(branches, "")
        self.assertEqual(self.merges(), [])

    def test_a_pull_request_read_with_an_old_head_should_be_read_again_before_the_base_check(
        self,
    ) -> None:
        pr = {"state": "open", "title": "Fix x", "body": "", "base": {"ref": "main"}}
        old = dict(pr, head={"sha": "old", "ref": "fix/x"})
        new = dict(pr, head={"sha": self.sha, "ref": "fix/x"})
        result = self.run_script(**{"pulls/7": [old, new], "compare/main...old": {"behind_by": 1}})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        [merge] = self.merges()
        self.assertIn(f"sha={self.sha}", merge)

    def test_cleanup_after_the_number_should_stop_on_an_open_pull_request_and_not_merge(
        self,
    ) -> None:
        result = self.run_script(
            "7",
            "--cleanup",
            **{
                "pulls/7": {
                    "state": "open",
                    "merged": False,
                    "title": "Fix x",
                    "body": "",
                    "base": {"ref": "main"},
                    "head": {"sha": self.sha, "ref": "fix/x"},
                }
            },
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("#7 is not merged", result.stdout)
        self.assertEqual(self.merges(), [])
        self.assertTrue(self.tree.exists())

    def test_cleanup_with_no_number_should_fail_and_not_merge(self) -> None:
        # run_script adds the repo path, which argparse would take as the number.
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--cleanup"],
            capture_output=True,
            text=True,
            env=self.env,
            check=False,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("required: pr", result.stderr)
        self.assertFalse(self.log.exists())
        self.assertTrue(self.tree.exists())

    def test_cleanup_of_a_closed_pull_request_that_was_not_merged_should_keep_the_worktree(
        self,
    ) -> None:
        closed = {"state": "closed", "merged": False, "head": {"sha": self.sha, "ref": "fix/x"}}
        result = self.run_script("--cleanup", "7", **{"pulls/7": closed})
        self.assertEqual(result.returncode, 1)
        self.assertIn("#7 is not merged", result.stdout)
        self.assertTrue(self.tree.exists())
        branches = subprocess.run(
            ["git", "-C", str(self.repo), "branch", "--list", "fix/x"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout
        self.assertIn("fix/x", branches)


class TestSyncCodegraph(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        self.bin = self.dir / "bin"
        self.bin.mkdir()
        gh = self.bin / "gh"
        gh.write_text(FAKE_GH, encoding="utf-8")
        gh.chmod(gh.stat().st_mode | stat.S_IXUSR)

    def make_repo(self, name: str, *, with_origin: bool = False) -> tuple[Path, Path, str]:
        repo = self.dir / f"{name}_repo"
        tree = self.dir / f"{name}_tree"
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-C"]
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True, env=ENV)
        (repo / "a.txt").write_text("base\n", encoding="utf-8")
        (repo / "b.txt").write_text("keep\n", encoding="utf-8")
        subprocess.run([*git, str(repo), "add", "a.txt", "b.txt"], check=True, env=ENV)
        subprocess.run([*git, str(repo), "commit", "-q", "-m", "one"], check=True, env=ENV)
        if with_origin:
            origin = self.dir / f"{name}_origin.git"
            subprocess.run(
                ["git", "clone", "--bare", "-q", str(repo), str(origin)], check=True, env=ENV
            )
            subprocess.run(
                [*git, str(repo), "remote", "add", "origin", str(origin)], check=True, env=ENV
            )
            work = self.dir / f"{name}_push"
            subprocess.run(["git", "clone", "-q", str(origin), str(work)], check=True, env=ENV)
            (work / "a.txt").write_text("remote\n", encoding="utf-8")
            subprocess.run(
                [*git, str(work), "commit", "-q", "-am", "upstream"], check=True, env=ENV
            )
            subprocess.run([*git, str(work), "push", "-q", "origin", "main"], check=True, env=ENV)
        subprocess.run(
            [*git, str(repo), "worktree", "add", "-q", "-b", "fix/x", str(tree)],
            check=True,
            env=ENV,
        )
        sha = subprocess.run(
            ["git", "-C", str(tree), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        return repo, tree, sha

    def run_merge(self, repo: Path, sha: str) -> subprocess.CompletedProcess[str]:
        r = "repos/sisu-lang/sisu"
        table = {
            f"{r}/pulls/7": {
                "state": "open",
                "title": "Fix x",
                "body": "",
                "head": {"sha": sha, "ref": "fix/x"},
                "base": {"ref": "main"},
            },
            f"{r}/compare/main...{sha}": {"behind_by": 0},
            f"{r}/commits/{sha}/check-runs": {
                "total_count": 1,
                "check_runs": [{"name": "Test", "status": "completed", "conclusion": "success"}],
            },
            f"{r}/pulls/7/merge": {"merged": True, "sha": "abcdef0123"},
        }
        table_path = self.dir / "table.json"
        log_path = self.dir / "gh.log"
        table_path.write_text(json.dumps(table), encoding="utf-8")
        env = dict(
            ENV,
            PATH=f"{self.bin}:{ENV['PATH']}",
            GH_LOG=str(log_path),
            GH_TABLE=str(table_path),
            MERGE_PR_POLL="0",
        )
        return subprocess.run(
            [sys.executable, str(SCRIPT), "7", str(repo)],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def write_codegraph(self, body: str) -> Path:
        cg = self.bin / "codegraph"
        cg.write_text(body, encoding="utf-8")
        cg.chmod(cg.stat().st_mode | stat.S_IXUSR)
        return cg

    def test_merge_should_sync_codegraph_best_effort_and_survive_errors(self) -> None:
        cg_log = self.dir / "cg.log"
        self.write_codegraph(f"#!/usr/bin/env bash\necho \"$PWD|$*\" >> '{cg_log}'\n")

        # 1. Absent .codegraph skips codegraph completely.
        repo_no_cg, _, sha_no_cg = self.make_repo("absent")
        res = self.run_merge(repo_no_cg, sha_no_cg)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse(cg_log.exists())
        self.assertNotIn("codegraph", res.stdout)

        # 2. Present .codegraph fast-forwards clean main and runs `codegraph sync -q`.
        repo_ok, _, sha_ok = self.make_repo("ok", with_origin=True)
        (repo_ok / ".codegraph").mkdir()
        res = self.run_merge(repo_ok, sha_ok)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("codegraph synced", res.stdout)
        self.assertEqual((repo_ok / "a.txt").read_text(encoding="utf-8"), "remote\n")
        self.assertIn(f"{repo_ok.resolve()}|sync -q", cg_log.read_text(encoding="utf-8"))

        # 3. Non-zero exit warns and exits 0.
        self.write_codegraph("#!/usr/bin/env bash\necho boom >&2\nexit 2\n")
        repo_fail, _, sha_fail = self.make_repo("nonzero")
        (repo_fail / ".codegraph").mkdir()
        res = self.run_merge(repo_fail, sha_fail)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("codegraph sync warning: boom", res.stdout)

        # 4. OSError (unusable executable) warns and exits 0.
        self.write_codegraph("#!/nonexistent/interpreter\n")
        repo_os, _, sha_os = self.make_repo("oserr")
        (repo_os / ".codegraph").mkdir()
        res = self.run_merge(repo_os, sha_os)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("codegraph sync warning:", res.stdout)

        # 5. TimeoutExpired warns and returns cleanly without raising Stop.
        real_run = mp.subprocess.run

        def timeout_on_codegraph(
            cmd: list[str], **_kwargs: object
        ) -> subprocess.CompletedProcess[str]:
            if cmd[:2] == ["codegraph", "sync"]:
                raise subprocess.TimeoutExpired(cmd, 30)
            return real_run(cmd, capture_output=True, text=True, timeout=30, check=False, env=ENV)

        with (
            mock.patch.object(mp.shutil, "which", return_value="/usr/bin/codegraph"),
            mock.patch.object(mp.subprocess, "run", side_effect=timeout_on_codegraph),
        ):
            status = mp.sync_codegraph(str(repo_ok))
            self.assertIsNotNone(status)
            assert status is not None
            self.assertIn("codegraph sync warning:", status)

    def test_merge_should_skip_fast_forward_when_dirty_or_off_main(self) -> None:
        cg_log = self.dir / "cg.log"
        self.write_codegraph(f"#!/usr/bin/env bash\necho \"$PWD|$*\" >> '{cg_log}'\n")

        # 1. Dirty tracked edit on main skips fast-forward while codegraph sync still runs.
        repo_dirty, _, sha_dirty = self.make_repo("dirty", with_origin=True)
        (repo_dirty / ".codegraph").mkdir()
        base_head = subprocess.run(
            ["git", "-C", str(repo_dirty), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        (repo_dirty / "b.txt").write_text("dirty\n", encoding="utf-8")
        res = self.run_merge(repo_dirty, sha_dirty)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("codegraph synced", res.stdout)
        self.assertEqual((repo_dirty / "a.txt").read_text(encoding="utf-8"), "base\n")
        self.assertEqual((repo_dirty / "b.txt").read_text(encoding="utf-8"), "dirty\n")
        dirty_head = subprocess.run(
            ["git", "-C", str(repo_dirty), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        self.assertEqual(dirty_head, base_head)
        self.assertIn(f"{repo_dirty.resolve()}|sync -q", cg_log.read_text(encoding="utf-8"))

        # 2. Non-main checkout skips fast-forward while codegraph sync still runs.
        repo_feat, _, sha_feat = self.make_repo("feature", with_origin=True)
        (repo_feat / ".codegraph").mkdir()
        subprocess.run(
            ["git", "-C", str(repo_feat), "checkout", "-q", "-b", "feature"],
            check=True,
            env=ENV,
        )
        res = self.run_merge(repo_feat, sha_feat)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("codegraph synced", res.stdout)
        self.assertEqual((repo_feat / "a.txt").read_text(encoding="utf-8"), "base\n")
        self.assertIn(f"{repo_feat.resolve()}|sync -q", cg_log.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
