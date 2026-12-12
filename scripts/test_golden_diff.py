"""Unit tests for golden_diff.py: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import contextlib
import io
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import override
from unittest import mock

import golden_diff as gd


def commit(repo: str, files: dict[str, str]) -> str:
    for name, text in files.items():
        file = Path(repo, name)
        file.parent.mkdir(parents=True, exist_ok=True)
        with file.open("w", encoding="utf-8", newline="") as f:
            f.write(text)
    subprocess.run(["git", "-C", repo, "add", "."], check=True)
    subprocess.run(
        ["git", "-C", repo, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "x"],
        check=True,
    )
    return subprocess.run(
        ["git", "-C", repo, "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()


class GoldenDiff(unittest.TestCase):
    @override
    def setUp(self) -> None:
        # A pre-commit hook sets GIT_DIR and GIT_INDEX_FILE, which would aim every git call
        # here at the repository being committed to.
        clean = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        patch = mock.patch.dict(os.environ, clean, clear=True)
        patch.start()
        self.addCleanup(patch.stop)

    def run_in(
        self,
        files_before: dict[str, str],
        files_after: dict[str, str],
        subs: list[tuple[str, str]],
    ) -> tuple[int, list[str]]:
        with tempfile.TemporaryDirectory() as repo:
            subprocess.run(["git", "init", "-q", repo], check=True)
            base = commit(repo, files_before)
            head = commit(repo, files_after)
            out = io.StringIO()
            cwd = Path.cwd()
            os.chdir(repo)
            try:
                with contextlib.redirect_stdout(out):
                    status = gd.main(f"{base}..{head}", subs)
            finally:
                os.chdir(cwd)
        return status, out.getvalue().rstrip("\n").split("\n")

    def test_passes_when_every_change_is_a_substitution(self) -> None:
        status, lines = self.run_in(
            {"crates/c/tests/a.err": "old: x\nsame\n", "crates/c/tests/b.sisu": "1"},
            {"crates/c/tests/a.err": "new: x\nsame\n", "crates/c/tests/b.sisu": "2"},
            [("old: ", "new: ")],
        )
        self.assertEqual(status, 0)
        self.assertEqual(lines, ["golden_diff: 1 files, 1 changed lines, 0 problems"])

    def test_fails_on_any_other_change_to_a_case(self) -> None:
        status, lines = self.run_in(
            {"crates/c/tests/a.err": "old: x\n", "crates/c/tests/b.out": "1\n", "docs/d.json": "1"},
            {
                "crates/c/tests/a.err": "new: y\n",
                "crates/c/tests/b.out": "1\n2\n",
                "docs/d.json": "2",
            },
            [("old: ", "new: ")],
        )
        self.assertEqual(status, 1)
        self.assertEqual(
            lines,
            [
                "crates/c/tests/a.err: 'old: x' became 'new: y'",
                "crates/c/tests/b.out: 2 lines became 3",
                "golden_diff: 2 files, 1 changed lines, 2 problems",
            ],
        )

    def test_golden_diff_should_compare_bytes_that_are_not_utf_8(self) -> None:
        with tempfile.TemporaryDirectory() as repo:
            subprocess.run(["git", "init", "-q", repo], check=True)
            path = Path(repo, "crates/c/tests/b.out")
            path.parent.mkdir(parents=True)
            for text in (b"\xff old\n", b"\xfe new\n"):
                with path.open("wb") as f:
                    f.write(text)
                commit(repo, {})
            out = io.StringIO()
            cwd = Path.cwd()
            os.chdir(repo)
            try:
                with contextlib.redirect_stdout(out):
                    status = gd.main("HEAD~1..HEAD", [("old", "new")])
            finally:
                os.chdir(cwd)
        self.assertEqual(status, 1)
        self.assertEqual(
            out.getvalue().splitlines()[-1], "golden_diff: 1 files, 1 changed lines, 1 problems"
        )

    def test_golden_diff_should_run_with_repo_flag_from_another_cwd(self) -> None:
        script = Path(__file__).resolve().parent / "golden_diff.py"
        with (
            tempfile.TemporaryDirectory() as repo,
            tempfile.TemporaryDirectory() as other_cwd,
        ):
            subprocess.run(["git", "init", "-q", repo], check=True)
            base = commit(repo, {"crates/c/tests/a.err": "old -O2\n"})
            head = commit(repo, {"crates/c/tests/a.err": "new -O3\n"})
            # Passing -O2 and -O3 verifies REMAINDER does not treat replacement flags as options.
            ok = subprocess.run(
                [
                    "python3",
                    str(script),
                    "-C",
                    repo,
                    f"{base}..{head}",
                    "-O2",
                    "-O3",
                    "old",
                    "new",
                ],
                cwd=other_cwd,
                capture_output=True,
                text=True,
                check=False,
            )
            bad = subprocess.run(
                ["python3", str(script), "--repo", repo, f"{base}..{head}", "only", "one"],
                cwd=other_cwd,
                capture_output=True,
                text=True,
                check=False,
            )
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertEqual(
            ok.stdout.splitlines(), ["golden_diff: 1 files, 1 changed lines, 0 problems"]
        )
        self.assertEqual(bad.returncode, 1)
        self.assertIn("1 problems", bad.stdout)

    def test_golden_diff_should_keep_literal_double_dash_substitution(self) -> None:
        script = Path(__file__).resolve().parent / "golden_diff.py"
        with (
            tempfile.TemporaryDirectory() as repo,
            tempfile.TemporaryDirectory() as other_cwd,
        ):
            subprocess.run(["git", "init", "-q", repo], check=True)
            base = commit(repo, {"crates/c/tests/a.err": "flag -- here\n"})
            head = commit(repo, {"crates/c/tests/a.err": "flag - here\n"})
            with_repo = subprocess.run(
                ["python3", str(script), "-C", repo, f"{base}..{head}", "--", "-"],
                cwd=other_cwd,
                capture_output=True,
                text=True,
                check=False,
            )
            in_repo = subprocess.run(
                ["python3", str(script), f"{base}..{head}", "--", "-"],
                cwd=repo,
                capture_output=True,
                text=True,
                check=False,
            )
        self.assertEqual(with_repo.returncode, 0, with_repo.stderr)
        self.assertEqual(
            with_repo.stdout.splitlines(), ["golden_diff: 1 files, 1 changed lines, 0 problems"]
        )
        self.assertEqual(in_repo.returncode, 0, in_repo.stderr)
        self.assertEqual(
            in_repo.stdout.splitlines(), ["golden_diff: 1 files, 1 changed lines, 0 problems"]
        )

    def test_golden_diff_should_handle_spaces_quotes_line_separators_and_non_ascii_paths(
        self,
    ) -> None:
        ok_status, ok_lines = self.run_in(
            {
                "crates/c/tests/a b.err": "old: x\n",
                "crates/c/tests/café.out": "old: y\n",
            },
            {
                "crates/c/tests/a b.err": "new: x\n",
                "crates/c/tests/café.out": "new: y\n",
            },
            [("old: ", "new: ")],
        )
        self.assertEqual(ok_status, 0)
        self.assertEqual(ok_lines, ["golden_diff: 2 files, 2 changed lines, 0 problems"])

        sep_path = "crates/c/tests/a\u2028b.err"
        quote_path = 'crates/c/tests/a"b.err'
        cr_path = "crates/c/tests/a\rb.err"
        lf_path = "crates/c/tests/a\nb.err"
        crlf_path = "crates/c/tests/crlf.out"
        bad_status, bad_lines = self.run_in(
            {
                sep_path: "old\n",
                quote_path: "old\n",
                cr_path: "old\n",
                lf_path: "same\n",
                crlf_path: "old\r\n",
            },
            {
                sep_path: "unrelated\n",
                quote_path: "unrelated\n",
                cr_path: "unrelated\n",
                lf_path: "same\n",
                crlf_path: "new\n",
            },
            [("old", "new")],
        )
        self.assertEqual(bad_status, 1)
        self.assertIn(f"{sep_path}: 'old' became 'unrelated'", bad_lines)
        self.assertIn(f"{quote_path}: 'old' became 'unrelated'", bad_lines)
        self.assertIn(f"{cr_path}: 'old' became 'unrelated'", bad_lines)
        self.assertIn(f"{crlf_path}: 'old\\r' became 'new'", bad_lines)
        self.assertEqual(bad_lines[-1], "golden_diff: 4 files, 4 changed lines, 4 problems")


if __name__ == "__main__":
    unittest.main()
