"""Unit tests for open_pr.py: python3 -m unittest discover -s scripts -p 'test_*.py'.

Each test runs the script with a fake `gh` on PATH that keeps its arguments and its stdin.
"""

import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import override

SCRIPT = Path(__file__).resolve().parent / "open_pr.py"
# A pre-commit hook runs these tests with the GIT_ variables of the outer repository.
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
FAKE_GH = f"""#!{sys.executable}
import json, os, sys
with open(os.environ['GH_LOG'], 'w') as f:
    json.dump({{'args': sys.argv[1:], 'stdin': sys.stdin.read()}}, f)
if os.environ.get('GH_FAIL'):
    print('HTTP 422: a pull request already exists', file=sys.stderr)
    sys.exit(1)
print('https://github.com/sisu-lang/sisu/pull/7')
"""


class OpenPr(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        fake = bin_dir / "gh"
        fake.write_text(FAKE_GH)
        fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
        self.repo = self.dir / "repo"
        subprocess.run(["git", "init", "-q", "-b", "feat/x", str(self.repo)], check=True, env=ENV)
        self.body = self.dir / "body.md"
        self.body.write_text("Use `struct` and $HOME as they are.\n")
        self.log = self.dir / "log"
        self.env = dict(ENV, PATH=f"{bin_dir}:{ENV['PATH']}", GH_LOG=str(self.log))

    def open_pr(
        self, *extra: str, cwd: Path | None = None, **env: str
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["python3", SCRIPT, "--title", "Add `x`", "--body-file", str(self.body), *extra],
            cwd=cwd or self.repo,
            capture_output=True,
            text=True,
            check=False,
            env=dict(self.env, **env),
        )

    def test_a_body_with_backticks_should_reach_the_request_as_it_is(self) -> None:
        result = self.open_pr()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(result.stdout.strip(), "https://github.com/sisu-lang/sisu/pull/7")
        call = json.loads(self.log.read_text())
        self.assertEqual(call["args"][:3], ["api", "repos/sisu-lang/sisu/pulls", "--input"])
        self.assertEqual(
            json.loads(call["stdin"]),
            {
                "title": "Add `x`",
                "head": "feat/x",
                "base": "main",
                "body": "Use `struct` and $HOME as they are.\n",
            },
        )

    def test_a_head_option_should_replace_the_checked_out_branch(self) -> None:
        self.open_pr("--head", "fix/y")
        self.assertEqual(json.loads(json.loads(self.log.read_text())["stdin"])["head"], "fix/y")

    def test_a_refused_request_should_fail_with_the_reason_of_gh(self) -> None:
        result = self.open_pr(GH_FAIL="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("open_pr: FAIL: HTTP 422: a pull request already exists", result.stdout)

    def test_a_missing_body_file_should_fail_with_its_reason(self) -> None:
        self.body.unlink()
        result = self.open_pr()
        self.assertEqual(result.returncode, 1)
        self.assertIn("open_pr: FAIL:", result.stdout)
        self.assertIn("body.md", result.stdout)
        self.assertFalse(self.log.exists())

    def test_a_body_that_is_not_utf_8_should_fail_with_its_reason(self) -> None:
        self.body.write_bytes(b"\xff\xfe")
        result = self.open_pr()
        self.assertEqual(result.returncode, 1)
        self.assertIn("open_pr: FAIL:", result.stdout)
        self.assertIn("utf-8", result.stdout)
        self.assertFalse(self.log.exists())

    def test_a_detached_head_should_fail_and_name_the_checkout(self) -> None:
        git = ["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "one"], check=True, env=ENV)
        subprocess.run([*git, "switch", "-q", "--detach"], check=True, env=ENV)
        result = self.open_pr()
        self.assertEqual(result.returncode, 1)
        self.assertIn("open_pr: FAIL: cannot read the branch of", result.stdout)
        self.assertFalse(self.log.exists())

    def test_a_body_over_text_limits_should_fail_before_calling_gh(self) -> None:
        self.body.write_text(" ".join(["word"] * 26) + ".\n", encoding="utf-8")
        result = self.open_pr()
        self.assertEqual(result.returncode, 1)
        self.assertIn("the limit is 25", result.stdout)
        self.assertIn("open_pr: FAIL: correct the pull request body", result.stdout)
        self.assertFalse(self.log.exists())

    def test_a_body_with_broken_code_span_should_fail_before_calling_gh(self) -> None:
        self.body.write_text(r"Fix `expected a \`Box\``." + "\n", encoding="utf-8")
        result = self.open_pr()
        self.assertEqual(result.returncode, 1)
        self.assertIn("use double backticks", result.stdout)
        self.assertIn("open_pr: FAIL: correct the pull request body", result.stdout)
        self.assertFalse(self.log.exists())

    def test_a_body_pinning_origin_main_sha_should_fail_before_calling_gh(self) -> None:
        git = ["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "base"], check=True, env=ENV)
        main_sha = subprocess.run(
            [*git, "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        subprocess.run(
            [*git, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True, env=ENV
        )
        for label, line, cwd in (
            ("origin/main sha", f"Base is `origin/main` (`{main_sha}`).\n", self.repo),
            ("base ancestor in cwd", f"Run `make coverage BASE={main_sha}`.\n", self.repo),
            ("base ancestor via root", f"Run `make coverage BASE={main_sha}`.\n", self.dir),
        ):
            with self.subTest(case=label):
                self.body.write_text(line, encoding="utf-8")
                extra = (str(self.repo),) if cwd != self.repo else ()
                result = self.open_pr(*extra, cwd=cwd)
                self.assertEqual(result.returncode, 1)
                self.assertIn(".agents/skills/review-sisu/edge-cases.md", result.stdout)
                self.assertIn("open_pr: FAIL: correct the pull request body", result.stdout)
                self.assertFalse(self.log.exists())

    def test_a_bad_title_should_fail_before_calling_gh(self) -> None:
        """GIVEN a title breaking limits or glossary rules WHEN opening a PR THEN gh is skipped."""
        for title, needle in (
            ("Fix MIR lowering", "glossary term 'MIR'"),
            ("Fix refcount drop", "glossary term 'refcount'"),
            ("Leverage cache in parser", "non-STE phrase 'Leverage'"),
            (r"Fix `expected a \`Box\``", "use double backticks"),
        ):
            with self.subTest(title=title):
                result = subprocess.run(
                    ["python3", SCRIPT, "--title", title, "--body-file", str(self.body)],
                    cwd=self.repo,
                    capture_output=True,
                    text=True,
                    check=False,
                    env=self.env,
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn(needle, result.stdout)
                self.assertIn("open_pr: FAIL: correct the pull request title", result.stdout)
                self.assertFalse(self.log.exists())

    def test_a_valid_title_with_mir_or_backticks_should_succeed(self) -> None:
        """GIVEN a title with lowercase mir or backticked MIR WHEN opening a PR THEN it passes."""
        for title in ("Fix mir lowering", "Fix `MIR` lowering"):
            with self.subTest(title=title):
                if self.log.exists():
                    self.log.unlink()
                result = subprocess.run(
                    ["python3", SCRIPT, "--title", title, "--body-file", str(self.body)],
                    cwd=self.repo,
                    capture_output=True,
                    text=True,
                    check=False,
                    env=self.env,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertTrue(self.log.exists())

    def test_a_non_md_body_file_should_report_its_real_path(self) -> None:
        txt = self.dir / "body.txt"
        txt.write_text(" ".join(["word"] * 26) + ".\n", encoding="utf-8")
        result = subprocess.run(
            ["python3", SCRIPT, "--title", "Add `x`", "--body-file", str(txt)],
            cwd=self.repo,
            capture_output=True,
            text=True,
            check=False,
            env=self.env,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"{txt}:1:", result.stdout)
        self.assertNotIn(f"{txt}.md:", result.stdout)
        self.assertFalse(self.log.exists())


if __name__ == "__main__":
    unittest.main()
