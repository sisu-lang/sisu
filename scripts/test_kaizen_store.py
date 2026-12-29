"""Unit tests for kaizen_store.py: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import git_fixture

SCRIPT = Path(__file__).resolve().parents[1] / ".agents/skills/kaizen/scripts/kaizen_store.py"


def _run(*args: str, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        check=False,
        capture_output=True,
        text=True,
        cwd=cwd,
        env=git_fixture.env(),
    )


def _add_worktree(repo: str, branch: str, parent: Path) -> Path:
    wt = parent / f"wt-{branch}"
    git_fixture.git(repo, "worktree", "add", "-q", "-b", branch, str(wt), "HEAD")
    return wt


class KaizenStoreTest(unittest.TestCase):
    def test_ensure_should_add_kaizen_to_git_exclude_idempotently_from_main_and_worktree(
        self,
    ) -> None:
        with (
            git_fixture.repo({".gitignore": "target/\n"}) as repo,
            tempfile.TemporaryDirectory() as tmp,
        ):
            wt = _add_worktree(repo, "feat-a", Path(tmp))
            expected_dir = Path(repo) / ".kaizen"
            exclude = Path(repo) / ".git/info/exclude"
            gitignore = Path(repo) / ".gitignore"
            gitignore_before = gitignore.read_text(encoding="utf-8")

            # Seed exclude without a trailing newline to test separator handling.
            exclude.parent.mkdir(parents=True, exist_ok=True)
            exclude.write_text("# local ignores", encoding="utf-8")

            res_main_1 = _run("ensure", "--repo", repo)
            res_main_2 = _run("ensure", "--repo", repo)
            res_wt = _run("ensure", "--repo", str(wt))

            self.assertEqual(res_main_1.returncode, 0, res_main_1.stderr)
            self.assertEqual(res_main_2.returncode, 0, res_main_2.stderr)
            self.assertEqual(res_wt.returncode, 0, res_wt.stderr)
            self.assertEqual(Path(res_main_1.stdout.strip()).resolve(), expected_dir.resolve())
            self.assertEqual(Path(res_wt.stdout.strip()).resolve(), expected_dir.resolve())
            self.assertTrue(expected_dir.is_dir())
            self.assertFalse((wt / ".kaizen").exists())

            exclude_text = exclude.read_text(encoding="utf-8")
            self.assertEqual(exclude_text, "# local ignores\n/.kaizen/\n")
            self.assertEqual(gitignore.read_text(encoding="utf-8"), gitignore_before)

    def test_create_should_write_timestamped_file_with_status_and_avoid_collisions(self) -> None:
        with git_fixture.repo({"README.md": "hi\n"}) as repo, tempfile.TemporaryDirectory() as tmp:
            wt = _add_worktree(repo, "wt-branch", Path(tmp))
            kaizen_dir = Path(repo) / ".kaizen"

            first = _run("create", "alpha-run", "--repo", repo, "--now", "2026-12-29-1430")
            second = _run("create", "alpha-run", "--repo", str(wt), "--now", "2026-12-29-1430")

            self.assertEqual(first.returncode, 0, first.stderr)
            self.assertEqual(second.returncode, 0, second.stderr)
            first_path = Path(first.stdout.strip())
            second_path = Path(second.stdout.strip())

            self.assertEqual(first_path.name, "2026-12-29-1430-alpha-run.md")
            self.assertEqual(second_path.name, "2026-12-29-1430-alpha-run-2.md")
            self.assertEqual(first_path.parent.resolve(), kaizen_dir.resolve())
            self.assertEqual(second_path.parent.resolve(), kaizen_dir.resolve())
            self.assertFalse((wt / ".kaizen").exists())

            first_text = first_path.read_text(encoding="utf-8")
            self.assertIn("date: 2026-12-29T14:30\n", first_text)
            self.assertIn("status: not-done\n", first_text)
            self.assertIn("pr:\n", first_text)
            self.assertIn("# Kaizen — alpha-run\n", first_text)
            self.assertIn("## 1. What went wrong?\n", first_text)
            self.assertIn("## 5. What can go?\n", first_text)

            second_text = second_path.read_text(encoding="utf-8")
            self.assertIn("branch: wt-branch\n", second_text)
            self.assertIn("status: not-done\n", second_text)

    def test_create_should_reject_empty_or_traversal_slug_and_bad_now(self) -> None:
        with git_fixture.repo({"README.md": "hi\n"}) as repo:
            for bad_slug in ("", "../x", "a/b", "a..b"):
                res = _run("create", bad_slug, "--repo", repo, "--now", "2026-12-29-1430")
                self.assertEqual(res.returncode, 1, f"slug={bad_slug!r} stderr={res.stderr!r}")

            for bad_now in ("2026-12-29", "2026-1-2-0304", "2026-13-01-0000", "not-a-date"):
                res = _run("create", "valid", "--repo", repo, "--now", bad_now)
                self.assertEqual(res.returncode, 1, f"now={bad_now!r} stderr={res.stderr!r}")

            self.assertFalse((Path(repo) / ".kaizen").exists())

    def test_list_should_return_empty_when_absent_and_filter_by_status_newest_first(self) -> None:
        with git_fixture.repo({"README.md": "hi\n"}) as repo:
            absent = _run("list", "--repo", repo)
            self.assertEqual(absent.returncode, 0, absent.stderr)
            self.assertEqual(absent.stdout, "")

            old = Path(
                _run(
                    "create", "old", "--branch", "b1", "--repo", repo, "--now", "2026-12-28-0900"
                ).stdout.strip()
            )
            mid = Path(
                _run(
                    "create", "mid", "--branch", "b2", "--repo", repo, "--now", "2026-12-29-1000"
                ).stdout.strip()
            )
            new = Path(
                _run(
                    "create", "new", "--branch", "b3", "--repo", repo, "--now", "2026-12-29-1200"
                ).stdout.strip()
            )

            done_res = _run("mark-done", str(mid))
            self.assertEqual(done_res.returncode, 0, done_res.stderr)

            all_res = _run("list", "--status", "all", "--repo", repo)
            self.assertEqual(all_res.returncode, 0, all_res.stderr)
            all_lines = all_res.stdout.splitlines()
            self.assertEqual(
                all_lines,
                [
                    f"2026-12-29T12:00\tnot-done\tb3\t{new}",
                    f"2026-12-29T10:00\tdone\tb2\t{mid}",
                    f"2026-12-28T09:00\tnot-done\tb1\t{old}",
                ],
            )

            pending_res = _run("list", "--status", "not-done", "--repo", repo)
            self.assertEqual(
                pending_res.stdout.splitlines(),
                [
                    f"2026-12-29T12:00\tnot-done\tb3\t{new}",
                    f"2026-12-28T09:00\tnot-done\tb1\t{old}",
                ],
            )

            only_done_res = _run("list", "--status", "done", "--repo", repo)
            self.assertEqual(
                only_done_res.stdout.splitlines(),
                [f"2026-12-29T10:00\tdone\tb2\t{mid}"],
            )

    def test_mark_done_should_update_frontmatter_only_and_leave_body_intact(self) -> None:
        with git_fixture.repo({"README.md": "hi\n"}) as repo:
            record = Path(repo) / "sample.md"
            body = (
                "\n# Body\n"
                "Quoted example:\n"
                "---\n"
                "status: not-done\n"
                "pr: old\n"
                "---\n"
                "Keep trailing spaces   \n"
            )
            record.write_text(
                f"---\ndate: 2026-12-29T15:00\nbranch: main\nstatus: not-done\npr:\n---{body}",
                encoding="utf-8",
            )

            res = _run("mark-done", str(record), "--pr", "#1005")
            self.assertEqual(res.returncode, 0, res.stderr)
            updated = record.read_text(encoding="utf-8")
            self.assertEqual(
                updated,
                f'---\ndate: 2026-12-29T15:00\nbranch: main\nstatus: done\npr: "#1005"\n---{body}',
            )

            for bad_pr in ("#1005\ninjected: true", "#1005\r\ninjected: true"):
                bad_pr_res = _run("mark-done", str(record), "--pr", bad_pr)
                self.assertEqual(bad_pr_res.returncode, 1)
                self.assertIn("single line", bad_pr_res.stderr)
                self.assertEqual(record.read_text(encoding="utf-8"), updated)

            no_frontmatter = Path(repo) / "plain.md"
            no_frontmatter.write_text("# No frontmatter\nstatus: not-done\n", encoding="utf-8")
            bad = _run("mark-done", str(no_frontmatter))
            self.assertEqual(bad.returncode, 1)
            self.assertIn("frontmatter", bad.stderr)

    def test_list_should_warn_on_unreadable_file_and_unquote_frontmatter(self) -> None:
        with git_fixture.repo({"README.md": "hi\n"}) as repo:
            valid = Path(
                _run(
                    "create",
                    "good",
                    "--branch",
                    "feat/x",
                    "--repo",
                    repo,
                    "--now",
                    "2026-12-29-1600",
                ).stdout.strip()
            )
            valid.write_text(
                '---\ndate: "2026-12-29T16:00"\nbranch: "feat/x"\nstatus: "done"\npr: "#1005"\n---\n',
                encoding="utf-8",
            )
            bad_file = Path(repo) / ".kaizen" / "bad.md"
            bad_file.write_bytes(b"\xff\xfe\x00invalid")

            res = _run("list", "--status", "done", "--repo", repo)
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("bad.md", res.stderr)
            self.assertEqual(
                res.stdout.splitlines(),
                [f"2026-12-29T16:00\tdone\tfeat/x\t{valid}"],
            )


if __name__ == "__main__":
    unittest.main()
