"""Unit tests for review-sisu's review_round.py.

Each test runs the script on a small repository whose origin/main holds fake build and brief
scripts. The fakes write their arguments to files in the run directory.
"""

import json
import os
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import override

SCRIPT = Path(__file__).resolve().parents[1] / ".agents/skills/review-sisu/scripts/review_round.py"
TEXT_LIMITS = Path(__file__).resolve().parent / "text_limits.py"
# A pre-commit hook runs these tests with GIT_DIR and its kin set to the outer repository.
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
FAKE_BUILD = 'echo "$@" > "$2/build-args"\n'
REPORT = "Model: m\nVerdict: approve\n"
LONG = " ".join(["a"] * 26) + "."
ROW = "| `Body` holds, in {} fields, all the state. | `check::Body` | Closure checking |\n"
FAKE_BRIEF = """import sys
from pathlib import Path
out = Path(sys.argv[3])
out.write_text(" ".join(sys.argv[1:]))
"""


class ReviewRound(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.repo = self.root / "repo"
        self.run_dir = self.root / "run"
        self.run_dir.mkdir()
        scripts = self.repo / ".agents/skills/review-sisu/scripts"
        scripts.mkdir(parents=True)
        (scripts / "build_sisu.sh").write_text(FAKE_BUILD)
        (scripts / "diff_brief.py").write_text(FAKE_BRIEF)
        (self.repo / "scripts").mkdir()
        shutil.copy(TEXT_LIMITS, self.repo / "scripts")
        self.git("init", "-q", "-b", "main")
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "first")
        self.git("remote", "add", "origin", str(self.repo))

    def git(self, *args: str) -> None:
        subprocess.run(["git", "-C", self.repo, *args], check=True, env=ENV)

    def commit(self, message: str) -> None:
        (self.repo / message).write_text(message)
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", message)

    def register(self, fields: int) -> None:
        """Commit a register whose `check::Body` row has FIELDS fields."""
        (self.repo / "docs").mkdir(exist_ok=True)
        (self.repo / "docs/register.md").write_text(ROW.format(fields))
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "register")

    def moved_main(self) -> None:
        """Make branch feat from the first commit, then move main past it."""
        self.git("switch", "-q", "-c", "feat")
        self.commit("feature")
        self.git("switch", "-q", "main")
        self.commit("later")
        self.git("switch", "-q", "feat")

    def script(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["python3", SCRIPT, args[0], self.repo, self.run_dir, *args[1:]],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )

    def commit_file(self, path: str, text: str = "x\n") -> None:
        """Commit `text` at `path` on HEAD."""
        file = self.repo / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", path)

    def test_a_first_round_of_a_diff_should_build_both_ends_and_record_the_checkout(self) -> None:
        self.commit_file("crates/sisuc/src/a.rs", "fn a() {}\n")
        (self.run_dir / "focus.md").write_text("focus")
        result = self.script("prepare", "main~1..main", "--doc", "spec.md")
        self.assertEqual(result.returncode, 0, result.stderr)
        built = (self.run_dir / "build-args").read_text().split()
        self.assertEqual(built[2:], ["main~1", "main"])
        brief = (self.run_dir / "brief.md").read_text()
        self.assertIn(f"--focus {self.run_dir / 'focus.md'}", brief)
        self.assertIn("--doc spec.md", brief)
        self.assertNotIn("--rulings", brief)
        self.assertTrue((self.run_dir / "tree-1.txt").exists())

    def test_a_later_round_should_take_the_rulings_and_the_reports(self) -> None:
        for name in ("rulings-1.md", "sol.md", "opus.md", "focus-2.md"):
            (self.run_dir / name).write_text(name)
        result = self.script("prepare", "main..main", "--round", "2")
        self.assertEqual(result.returncode, 0, result.stderr)
        brief = (self.run_dir / "brief-2.md").read_text()
        self.assertIn(f"--rulings {self.run_dir / 'rulings-1.md'}", brief)
        self.assertIn(f"--prior {self.run_dir / 'sol.md'}", brief)
        self.assertIn(f"--prior {self.run_dir / 'opus.md'}", brief)
        self.assertIn(f"--focus {self.run_dir / 'focus-2.md'}", brief)

    def test_a_later_round_should_take_the_report_of_every_reviewer_and_no_other_file(
        self,
    ) -> None:
        names = ("rulings-1.md", "fable.md", "sol.md", "opus.md", "brief.md", "focus.md")
        for name in (
            *names,
            "target-1.md",
            "focus-2.md",
            "retro.md",
            "CODING_STANDARDS.md",
        ):
            (self.run_dir / name).write_text(name)
        result = self.script("prepare", "main..main", "--round", "2")
        self.assertEqual(result.returncode, 0, result.stderr)
        words = (self.run_dir / "brief-2.md").read_text().split()
        prior = [words[i + 1] for i, word in enumerate(words) if word == "--prior"]
        reports = [str(self.run_dir / name) for name in ("fable.md", "opus.md", "sol.md")]
        self.assertEqual(prior, reports)

    def test_a_later_round_without_rulings_should_fail(self) -> None:
        result = self.script("prepare", "main..main", "--round", "2")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("rulings-1.md", result.stderr)
        self.assertFalse((self.run_dir / "brief-2.md").exists())

    def test_a_spec_should_not_build(self) -> None:
        spec = self.root / "spec.md"
        spec.write_text("spec")
        result = self.script("prepare", str(spec), "--kind", "spec")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())

    def test_an_option_before_the_target_should_fail(self) -> None:
        result = self.script("prepare", "--doc", "spec.md", "main..main")
        self.assertEqual(result.returncode, 2)
        self.assertIn("TARGET", result.stderr)
        self.assertFalse((self.run_dir / "brief.md").exists())

    def test_a_diff_from_main_should_stop_when_main_moved(self) -> None:
        self.moved_main()
        result = self.script("prepare", "main~1..feat")
        self.assertEqual(result.returncode, 1)
        self.assertIn("main moved", result.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())

    def test_old_main_should_let_the_diff_of_one_task_through(self) -> None:
        self.moved_main()
        result = self.script("prepare", "main~1..feat", "--old-main")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("--old-main", (self.run_dir / "brief.md").read_text())

    def test_a_diff_that_starts_on_the_branch_should_not_check_main(self) -> None:
        self.moved_main()
        self.commit("second")
        result = self.script("prepare", "feat~1..feat")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_head_that_names_no_commit_should_fail_with_the_error_of_git(self) -> None:
        result = self.script("prepare", "main..nope")
        self.assertEqual(result.returncode, 1)
        self.assertIn("nope", result.stderr)
        self.assertNotIn("main moved", result.stderr)

    def test_a_pr_body_should_go_to_the_brief_as_a_doc(self) -> None:
        body = self.root / "body.md"
        body.write_text("Title: Fix it\n\n## Summary\n\nA short sentence.\n")
        result = self.script("prepare", "main..main", "--pr-body", str(body))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"--doc {body}", (self.run_dir / "brief.md").read_text())

    def test_a_pr_body_over_a_text_limit_should_stop_before_the_build(self) -> None:
        body = self.root / "body.md"
        body.write_text(f"Short.\n\n{LONG}\n")
        result = self.script("prepare", "main..main", "--pr-body", str(body))
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"{body}:3: a sentence has 26 words", result.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())

    def test_pr_body_should_reject_origin_main_with_sha_and_allow_branch_sha(self) -> None:
        self.commit("branch-commit")
        branch_sha = subprocess.run(
            ["git", "-C", self.repo, "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        body = self.root / "body.md"
        for label, line in (
            ("backticks and parens", "Base is `origin/main` (`1a2b3c4`).\n"),
            ("parens", "Base is origin/main (1a2b3c4).\n"),
            ("at sign", "Base is origin/main @ 1a2b3c4.\n"),
            ("space", "Base is origin/main 1a2b3c4.\n"),
        ):
            with self.subTest(rejected=label):
                body.write_text(f"Title: Fix\n\n{line}")
                result = self.script("prepare", "main~1..main", "--pr-body", str(body))
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn(f"{body}:3:", result.stderr)
                self.assertIn(".agents/skills/review-sisu/edge-cases.md", result.stderr)
                self.assertFalse((self.run_dir / "build-args").exists())

        for label, line in (
            ("plain origin/main", "Compare with origin/main.\n"),
            (
                "same-line branch sha",
                f"Compare with origin/main; branch commit {branch_sha} fixes it.\n",
            ),
            ("range with branch sha", f"Target is origin/main..{branch_sha}.\n"),
            ("english hex word", "The branch against origin/main defaced nothing.\n"),
        ):
            with self.subTest(allowed=label):
                body.write_text(f"Title: Fix\n\n{line}")
                result = self.script("prepare", "main~1..main", "--pr-body", str(body))
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_pr_body_should_reject_base_origin_main_sha_without_crashing_on_unknown_sha(
        self,
    ) -> None:
        main_sha = subprocess.run(
            ["git", "-C", self.repo, "rev-parse", "--short=7", "main"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        self.git("switch", "-q", "-c", "feat")
        self.commit("branch-only")
        branch_sha = subprocess.run(
            ["git", "-C", self.repo, "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        body = self.root / "body.md"
        body.write_text(f"Title: Fix\n\nRun `make coverage BASE={main_sha}`.\n")
        rejected = self.script("prepare", "main..feat", "--pr-body", str(body))
        self.assertEqual(rejected.returncode, 1, rejected.stderr)
        self.assertIn(f"{body}:3:", rejected.stderr)
        self.assertIn(f"BASE={main_sha}", rejected.stderr)
        self.assertIn(".agents/skills/review-sisu/edge-cases.md", rejected.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())

        for label, value in (
            ("symbolic origin/main", "origin/main"),
            ("branch sha", branch_sha),
            ("unknown sha", "deadbeef"),
        ):
            with self.subTest(allowed=label):
                body.write_text(f"Title: Fix\n\nRun `make coverage BASE={value}`.\n")
                result = self.script("prepare", "main..feat", "--pr-body", str(body))
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_pr_body_that_is_not_markdown_should_still_check_limits(self) -> None:
        body = self.root / "body.txt"
        body.write_text(f"{LONG}\n")
        rejected = self.script("prepare", "main..main", "--pr-body", str(body))
        self.assertEqual(rejected.returncode, 1, rejected.stderr)
        self.assertIn(f"{body}:1: a sentence has 26 words", rejected.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())
        body.write_text("Title: Fix\n\nA short sentence.\n")
        passed = self.script("prepare", "main..main", "--pr-body", str(body))
        self.assertEqual(passed.returncode, 0, passed.stderr)

    def test_a_grown_field_count_should_stop_until_the_focus_or_the_body_names_the_row(
        self,
    ) -> None:
        self.register(54)
        self.register(55)
        result = self.script("prepare", "main~1..main")
        self.assertEqual(result.returncode, 1)
        self.assertIn("`check::Body` row of docs/register.md from 54 to 55", result.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())
        body = self.root / "body.md"
        body.write_text("It grows the `check::Body` row from 54 to 55 fields.\n")
        result = self.script("prepare", "main~1..main", "--pr-body", str(body))
        self.assertEqual(result.returncode, 0, result.stderr)
        body.unlink()
        (self.run_dir / "focus.md").write_text("The diff grows the `check::Body` row.\n")
        result = self.script("prepare", "main~1..main")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_smaller_or_a_new_field_count_should_not_stop(self) -> None:
        self.register(55)
        self.register(54)
        result = self.script("prepare", "main~2..main~1", "--old-main")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.script("prepare", "main~1..main").returncode, 0)

    def test_a_grown_typed_field_count_should_stop_until_named(self) -> None:
        row = (
            "| Context lives in {} `bool` fields of `Gen`. "
            "| `generate::coverage` (`CONVERSIONS`); `generate::Gen` | Number types |\n"
        )
        reordered = (
            "| Context lives in {} `bool` fields of `Gen`. "
            "| `generate::Gen`; `generate::coverage` (`CONVERSIONS`) | Number types |\n"
        )
        (self.repo / "docs").mkdir(exist_ok=True)
        (self.repo / "docs/register.md").write_text(row.format(11))
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "reg1")
        (self.repo / "docs/register.md").write_text(reordered.format(12))
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "reg2")
        # Naming only an unrelated sibling module in the Where cell must still stop.
        (self.run_dir / "focus.md").write_text("We did not touch `generate::coverage`.\n")
        result = self.script("prepare", "main~1..main")
        self.assertEqual(result.returncode, 1)
        self.assertIn("`generate::Gen` row of docs/register.md from 11 to 12", result.stderr)
        (self.run_dir / "focus.md").write_text("The diff grows `generate::Gen`.\n")
        result = self.script("prepare", "main~1..main")
        self.assertEqual(result.returncode, 0, result.stderr)
        # A row starting with one struct name and counting fields of another picks the counted one.
        multi = "| `Checker` stores slices of `Foo` in {} fields of `Body`. | `check::Checker`; `check::Body` | M9 |\n"
        (self.repo / "docs/register.md").write_text(multi.format(12))
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "reg3")
        (self.repo / "docs/register.md").write_text(multi.format(13))
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "reg4")
        (self.run_dir / "focus.md").write_text("The diff touches `check::Checker`.\n")
        result = self.script("prepare", "main~1..main")
        self.assertEqual(result.returncode, 1)
        self.assertIn("`check::Body` row of docs/register.md from 12 to 13", result.stderr)

    def test_a_spec_axis_prepare_should_skip_build_and_not_pollute_later_rounds(self) -> None:
        self.commit_file("crates/sisuc/src/a.rs", "fn a() {}\n")
        result = self.script("prepare", "main~1..main", "--axis", "spec", "--doc", "spec.md")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.run_dir / "build-args").exists())
        spec_brief = (self.run_dir / "spec-brief.md").read_text()
        self.assertIn("--axis spec", spec_brief)
        self.assertIn("--doc spec.md", spec_brief)
        for name in ("rulings-1.md", "opus.md"):
            (self.run_dir / name).write_text(name)
        later = self.script("prepare", "main~1..main", "--round", "2")
        self.assertEqual(later.returncode, 0, later.stderr)
        brief2 = (self.run_dir / "brief-2.md").read_text()
        self.assertNotIn("spec-brief.md", brief2)
        self.assertIn(f"--prior {self.run_dir / 'opus.md'}", brief2)

    def test_verify_without_a_record_should_say_to_prepare(self) -> None:
        result = self.script("verify", "--report", "opus")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("run prepare first", result.stderr)

    def test_record_should_let_verify_check_a_checkout_without_prepare(self) -> None:
        self.script("record")
        (self.run_dir / "cross-check-report.md").write_text(REPORT)
        result = self.script("verify", "--report", "cross-check-report")
        self.assertEqual(result.returncode, 0, result.stdout)
        (self.repo / "new").write_text("x")
        result = self.script("verify", "--report", "cross-check-report")
        self.assertEqual(result.returncode, 1, result.stdout)

    def test_verify_should_pass_on_an_unchanged_checkout_with_each_report(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "opus.md").write_text(REPORT)
        (self.run_dir / "sol.md").write_text(REPORT)
        result = self.script("verify", "--report", "opus", "--report", "sol")
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_verify_should_fail_when_a_reviewer_wrote_in_the_checkout(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "opus.md").write_text("report")
        (self.repo / "stray").write_text("x")
        result = self.script("verify", "--report", "opus")
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed the checkout", result.stdout)

    def test_verify_should_name_the_commits_when_only_head_moved(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "opus.md").write_text("report")
        self.commit("a fix")
        result = self.script("verify", "--report", "opus")
        self.assertEqual(result.returncode, 1)
        self.assertIn("only HEAD moved", result.stdout)
        self.assertIn("t a fix", result.stdout)
        self.assertNotIn("a reviewer changed", result.stdout)

    def test_verify_should_fail_on_an_empty_report(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "opus.md").write_text("")
        result = self.script("verify", "--report", "opus")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"no report: {self.run_dir / 'opus.md'}", result.stdout)

    def test_verify_should_fail_and_name_a_missing_report(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "sol.md").write_text(REPORT)
        result = self.script("verify", "--report", "sol", "--report", "opus")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"no report: {self.run_dir / 'opus.md'}", result.stdout)
        self.assertNotIn("sol.md", result.stdout)

    def test_verify_of_a_later_round_should_ask_for_the_numbered_report(self) -> None:
        for name in ("rulings-1.md", "opus.md"):
            (self.run_dir / name).write_text(name)
        self.script("prepare", "main..main", "--round", "2")
        result = self.script("verify", "--round", "2", "--report", "opus")
        self.assertEqual(result.returncode, 1)
        self.assertIn("opus-2.md", result.stdout)

    def test_verify_should_stop_on_the_path_of_another_round(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "opus.md").write_text(REPORT)
        (self.run_dir / "opus-2.md").write_text(REPORT)
        result = self.script("verify", "--report", str(self.run_dir / "opus-2.md"))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("is not the report of round 1", result.stderr)

    def test_verify_should_fail_on_a_report_without_a_model_line(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "opus.md").write_text("Verdict: approve\n")
        result = self.script("verify", "--report", "opus")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"no Model line: {self.run_dir / 'opus.md'}", result.stdout)

    def test_verify_with_no_report_named_should_fail(self) -> None:
        self.script("prepare", "main..main")
        result = self.script("verify")
        self.assertEqual(result.returncode, 2)
        self.assertIn("--report", result.stderr)

    def test_prepare_should_write_agy_settings_for_worktree_skills_and_builds(self) -> None:
        worktree = self.root / "wt"
        self.git("worktree", "add", "-q", "-b", "wt-branch", str(worktree), "main")
        self.addCleanup(
            subprocess.run,
            ["git", "-C", self.repo, "worktree", "remove", "--force", str(worktree)],
            check=False,
            env=ENV,
        )
        # Fake brief outputs two skill paths (one repeated) and fake build creates SHA-1 and
        # SHA-256 bins plus one 41-hex directory that agy-settings must ignore.
        sha_a = "a" * 40
        sha_b = "b" * 64
        bad_sha = "a" * 41
        scripts = self.repo / ".agents/skills/review-sisu/scripts"
        (scripts / "build_sisu.sh").write_text(
            f'mkdir -p "$2/bin/{sha_b}" "$2/bin/{sha_a}" "$2/bin/{bad_sha}"\n'
            f'touch "$2/bin/{sha_b}/sisu" "$2/bin/{sha_a}/sisu" "$2/bin/{bad_sha}/sisu"\n'
        )
        (scripts / "diff_brief.py").write_text(
            "import sys\nfrom pathlib import Path\n"
            "Path(sys.argv[3]).write_text("
            '"Read `/opt/s1/SKILL.md`, `/opt/s2/SKILL.md`, and `/opt/s1/SKILL.md`.")\n'
        )
        (self.repo / "crates/sisuc/src").mkdir(parents=True, exist_ok=True)
        (self.repo / "crates/sisuc/src/a.rs").write_text("fn a() {}\n")
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "skills")
        result = subprocess.run(
            ["python3", SCRIPT, "prepare", worktree, self.run_dir, "main~1..main"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        settings = json.loads((self.run_dir / "agy-settings.json").read_text(encoding="utf-8"))
        allow = settings["permissions"]["allow"]
        main_abs = self.repo.resolve()
        wt_abs = worktree.resolve()
        run_abs = self.run_dir.resolve()
        self.assertEqual(
            settings["permissions"]["deny"], [f"write_file({main_abs})", f"write_file({wt_abs})"]
        )
        self.assertIn(f"read_file({main_abs})", allow)
        self.assertIn(f"read_file({wt_abs})", allow)
        self.assertIn(f"read_file({run_abs})", allow)
        self.assertIn("read_file(/opt/s1)", allow)
        self.assertIn("read_file(/opt/s2)", allow)
        self.assertEqual(allow.count("read_file(/opt/s1)"), 1)
        self.assertIn(f"write_file({run_abs})", allow)
        for cmd in (
            "command(rtk git -C)",
            "command(rtk rg)",
            "command(rtk ls)",
            "command(rtk read)",
        ):
            self.assertIn(cmd, allow)
        self.assertNotIn("command(rtk bypass)", allow)
        bin_rules = [entry for entry in allow if entry.startswith(f"command({run_abs / 'bin'}")]
        self.assertEqual(
            bin_rules,
            [
                f"command({run_abs / 'bin' / sha_a / 'sisu'})",
                f"command({run_abs / 'bin' / sha_b / 'sisu'})",
            ],
        )
        # Round 2 still allows skill directories named only in round 1's brief.
        (self.run_dir / "rulings-1.md").write_text("")
        (scripts / "diff_brief.py").write_text(
            'import sys\nfrom pathlib import Path\nPath(sys.argv[3]).write_text("`/opt/s2/SKILL.md`")\n'
        )
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "round2")
        result = subprocess.run(
            ["python3", SCRIPT, "prepare", worktree, self.run_dir, "main..main", "--round", "2"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        allow_r2 = json.loads((self.run_dir / "agy-settings.json").read_text(encoding="utf-8"))[
            "permissions"
        ]["allow"]
        self.assertEqual(
            [entry for entry in allow_r2 if entry.startswith("read_file(/opt/")],
            ["read_file(/opt/s1)", "read_file(/opt/s2)"],
        )
        # Running prepare on the main checkout itself must not duplicate main_abs.
        result = self.script("prepare", "main..main", "--round", "2")
        self.assertEqual(result.returncode, 0, result.stderr)
        main_settings = json.loads(
            (self.run_dir / "agy-settings.json").read_text(encoding="utf-8")
        )["permissions"]
        self.assertEqual(main_settings["allow"].count(f"read_file({main_abs})"), 1)
        self.assertEqual(main_settings["deny"], [f"write_file({main_abs})"])

    def test_prepare_should_allow_reading_run_dir_and_existing_user_skill_roots(self) -> None:
        fake_home = self.root / "home"
        agents_skills = fake_home / ".agents/skills"
        claude_skills = fake_home / ".claude/skills"
        gemini_skills = fake_home / ".gemini/config/skills"
        absent_plugins = fake_home / ".gemini/config/plugins"
        agents_skills.mkdir(parents=True)
        claude_skills.mkdir(parents=True)
        gemini_skills.mkdir(parents=True)
        scripts = self.repo / ".agents/skills/review-sisu/scripts"
        (scripts / "diff_brief.py").write_text(
            "import sys\nfrom pathlib import Path\n"
            f'Path(sys.argv[3]).write_text("`{agents_skills.resolve()}/SKILL.md`")\n'
        )
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "home-skills")
        result = subprocess.run(
            ["python3", SCRIPT, "prepare", self.repo, self.run_dir, "main..main"],
            capture_output=True,
            text=True,
            check=False,
            env={**ENV, "HOME": str(fake_home)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        allow = json.loads((self.run_dir / "agy-settings.json").read_text(encoding="utf-8"))[
            "permissions"
        ]["allow"]
        self.assertIn(f"read_file({self.run_dir.resolve()})", allow)
        self.assertIn(f"read_file({agents_skills.resolve()})", allow)
        self.assertIn(f"read_file({claude_skills.resolve()})", allow)
        self.assertIn(f"read_file({gemini_skills.resolve()})", allow)
        self.assertEqual(allow.count(f"read_file({agents_skills.resolve()})"), 1)
        self.assertNotIn(f"read_file({absent_plugins.resolve()})", allow)

    def setup_tier_build_scripts(self) -> None:
        """Install a fake build_sisu.sh that records built refs and creates fake binaries."""
        scripts = self.repo / ".agents/skills/review-sisu/scripts"
        (scripts / "build_sisu.sh").write_text(
            "repo=$1 run=$2; shift 2\n"
            'echo "$*" > "$run/built-refs"\n'
            'for ref in "$@"; do\n'
            '  sha=$(git -C "$repo" rev-parse "$ref")\n'
            '  mkdir -p "$run/bin/$sha"\n'
            '  touch "$run/bin/$sha/sisu"\n'
            "done\n"
        )
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "tier-build")

    def test_prepare_should_select_the_build_tier_and_note_for_each_path(self) -> None:
        self.setup_tier_build_scripts()
        none_note = "Prepare built no sisu binary:"
        head_note = "The compiler sources did not change, so use the head sisu as the base too."
        cases: list[tuple[str, str, list[str], str | None]] = [
            ("none-scripts", "scripts/tool.py", [], none_note),
            ("none-workflow", ".github/workflows/ci.yml", [], none_note),
            ("none-steering", "AGENTS.md", [], none_note),
            ("head-docs", "docs/guide.md", ["main"], head_note),
            ("both-docs-diagnostics", "docs/diagnostics/E0012.md", ["main~1", "main"], None),
            ("head-site", "site/index.html", ["main"], head_note),
            ("head-sisu", "examples/a.sisu", ["main"], head_note),
            ("head-selfhost", "selfhost/lexer.sisu", ["main"], head_note),
            ("both-crates", "crates/sisuc/src/lib.rs", ["main~1", "main"], None),
            ("both-nested-cargo-toml", "fuzz/Cargo.toml", ["main~1", "main"], None),
            ("both-non-ascii-crate", "crates/runtime/src/ä.rs", ["main~1", "main"], None),
            ("both-cargo-toml", "Cargo.toml", ["main~1", "main"], None),
            ("both-cargo-lock", "Cargo.lock", ["main~1", "main"], None),
            ("both-build-rs", "build.rs", ["main~1", "main"], None),
            ("both-rust-toolchain", "rust-toolchain.toml", ["main~1", "main"], None),
            ("both-cargo-config", ".cargo/config.toml", ["main~1", "main"], None),
        ]
        for label, path, want_refs, want_note in cases:
            with self.subTest(label=label):
                run = self.root / f"run-{label}"
                run.mkdir()
                self.commit_file(path)
                result = subprocess.run(
                    ["python3", SCRIPT, "prepare", self.repo, run, "main~1..main"],
                    capture_output=True,
                    text=True,
                    check=False,
                    env=ENV,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                built_refs = run / "built-refs"
                if want_refs:
                    self.assertEqual(built_refs.read_text().split(), want_refs)
                else:
                    self.assertFalse(built_refs.exists())
                brief = (run / "brief.md").read_text()
                if want_note is None:
                    self.assertNotIn("--build-note", brief)
                else:
                    self.assertIn("--build-note", brief)
                    self.assertIn(want_note, brief)

    def test_prepare_should_build_both_when_runtime_file_moves_out_with_r100(self) -> None:
        self.setup_tier_build_scripts()
        self.commit_file("crates/runtime/src/t.rs", "pub fn t() {}\n")
        self.git("mv", "crates/runtime/src/t.rs", "moved.rs")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "rename")
        result = self.script("prepare", "main~1..main")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.run_dir / "built-refs").read_text().split(), ["main~1", "main"])

    def test_prepare_should_write_round_two_head_build_note_when_round_two_touches_docs(
        self,
    ) -> None:
        self.setup_tier_build_scripts()
        self.commit_file("crates/sisuc/src/a.rs", "fn a() {}\n")
        r1 = self.script("prepare", "main~1..main")
        self.assertEqual(r1.returncode, 0, r1.stderr)
        self.assertNotIn("--build-note", (self.run_dir / "brief.md").read_text())
        (self.run_dir / "rulings-1.md").write_text("opus 1: Accept: x.\n")
        (self.run_dir / "opus.md").write_text(REPORT)
        self.commit_file("docs/guide.md", "doc\n")
        r2 = self.script("prepare", "main~1..main", "--round", "2")
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertEqual((self.run_dir / "built-refs").read_text().split(), ["main"])
        brief_r2 = (self.run_dir / "brief-2.md").read_text()
        self.assertIn(
            "The compiler sources did not change in this round, so the head sisu matches this "
            "round's base.",
            brief_r2,
        )
        self.assertNotIn("use the head sisu as the base too", brief_r2)

    def test_prepare_should_write_valid_agy_settings_for_each_build_tier(self) -> None:
        self.setup_tier_build_scripts()
        cases = [
            ("none", "scripts/tool.py", 0),
            ("head", "docs/guide.md", 1),
            ("both", "crates/sisuc/src/lib.rs", 2),
        ]
        for label, path, want_bins in cases:
            with self.subTest(label=label):
                run = self.root / f"run-agy-{label}"
                run.mkdir()
                self.commit_file(path)
                result = subprocess.run(
                    ["python3", SCRIPT, "prepare", self.repo, run, "main~1..main"],
                    capture_output=True,
                    text=True,
                    check=False,
                    env=ENV,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                allow = json.loads((run / "agy-settings.json").read_text(encoding="utf-8"))[
                    "permissions"
                ]["allow"]
                bin_rules = [
                    entry
                    for entry in allow
                    if entry.startswith("command(") and entry.endswith("/sisu)")
                ]
                self.assertEqual(len(bin_rules), want_bins)
                self.assertIn("command(python3)", allow)
                self.assertTrue(all(entry and entry != "command()" for entry in allow))

    def test_verify_should_strip_the_current_round_suffix_from_a_report_stem(self) -> None:
        self.script("prepare", "main..main")
        (self.run_dir / "neon.md").write_text(REPORT)
        self.assertEqual(self.script("verify", "--report", "neon-1").returncode, 1)
        (self.run_dir / "rulings-1.md").write_text("rulings")
        self.script("prepare", "main..main", "--round", "2")
        (self.run_dir / "neon-2.md").write_text(REPORT)
        result = self.script("verify", "--round", "2", "--report", "neon-2")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class Rulings(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.run_dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.run_dir)
        finding = "### {n}. A title\nSeverity: nit\n"
        (self.run_dir / "sol.md").write_text(REPORT + finding.format(n=1) + finding.format(n=2))
        (self.run_dir / "opus.md").write_text(REPORT + finding.format(n=1))

    def rulings(self, lines: str) -> subprocess.CompletedProcess[str]:
        (self.run_dir / "rulings-1.md").write_text(lines)
        return subprocess.run(
            ["python3", SCRIPT, "rulings", self.run_dir, "--report", "sol", "--report", "opus"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )

    def test_rulings_should_take_the_path_of_a_report_as_its_stem(self) -> None:
        (self.run_dir / "rulings-2.md").write_text("sol 1: Accept: x.\nsol 2: Reject: y.\n")
        (self.run_dir / "sol-2.md").write_bytes((self.run_dir / "sol.md").read_bytes())
        result = subprocess.run(
            [
                "python3",
                SCRIPT,
                "rulings",
                self.run_dir,
                "--round",
                "2",
                "--report",
                str(self.run_dir / "sol-2.md"),
            ],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("sol: 2 findings: 1 Accept, 1 Reject", result.stdout)

    def test_rulings_should_stop_on_the_path_of_another_round(self) -> None:
        result = subprocess.run(
            [
                "python3",
                SCRIPT,
                "rulings",
                self.run_dir,
                "--report",
                str(self.run_dir / "sol-2.md"),
            ],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("is not the report of round 1", result.stderr)

    def test_rulings_should_stop_on_a_report_path_outside_the_run(self) -> None:
        result = subprocess.run(
            ["python3", SCRIPT, "rulings", self.run_dir, "--report", "/elsewhere/sol.md"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("is not the report of round 1", result.stderr)

    def test_rulings_should_count_each_ruling_of_each_reviewer(self) -> None:
        result = self.rulings(
            "sol 1: Accept: same as opus 1.\nsol 2: Defer to #12: later.\nopus 1: Accept: x.\n"
        )
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("sol: 2 findings: 1 Accept, 1 Defer", result.stdout)
        self.assertIn("opus: 1 findings: 1 Accept", result.stdout)

    def test_rulings_should_fail_and_name_a_finding_without_a_ruling(self) -> None:
        result = self.rulings("sol 1: Reject: the code at a.rs:3 does it.\nopus 1: Accept: x.\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no ruling: sol 2", result.stdout)
        self.assertNotIn("no ruling: sol 1", result.stdout)

    def test_rulings_should_fail_on_a_word_other_than_accept_reject_or_defer(self) -> None:
        result = self.rulings("sol 1: Accept: x.\nsol 2: Pending: later.\nopus 1: Accept: x.\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("not Accept, Reject or Defer: sol 2: Pending", result.stdout)

    def test_rulings_should_name_the_wanted_form_of_a_ruling_with_a_note(self) -> None:
        result = self.rulings(
            "sol 1: Accept (option a): x.\nsol 2: Accept: y.\nopus 1: Accept: x.\n"
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("sol 1: Accept (option a)", result.stdout)
        self.assertIn('write "sol 1: Accept: <reason>"', result.stdout)

    def test_rulings_should_fail_on_two_words_that_only_start_with_a_ruling(self) -> None:
        result = self.rulings(
            "sol 1: Accept: x.\nsol 2: Accept/Reject: later.\nopus 1: Accept: x.\n"
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("not Accept, Reject or Defer: sol 2: Accept/Reject", result.stdout)

    def test_rulings_should_fail_on_a_deferral_with_no_destination(self) -> None:
        result = self.rulings("sol 1: Accept: x.\nsol 2: Defer to : later.\nopus 1: Accept: x.\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("not Accept, Reject or Defer: sol 2: Defer to ", result.stdout)

    def test_rulings_without_a_rulings_file_should_name_each_finding_without_a_ruling(self) -> None:
        result = subprocess.run(
            ["python3", SCRIPT, "rulings", self.run_dir, "--report", "opus"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("no ruling: opus 1", result.stdout)
        self.assertNotIn("Traceback", result.stderr)

    def test_rulings_should_read_the_report_and_the_rulings_of_the_given_round(self) -> None:
        (self.run_dir / "opus-2.md").write_text(REPORT + "### 1. A\n### 2. B\n")
        (self.run_dir / "rulings-2.md").write_text("opus 1: Accept: x.\nopus 2: Reject: y.\n")
        result = subprocess.run(
            ["python3", SCRIPT, "rulings", self.run_dir, "--report", "opus", "--round", "2"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("opus: 2 findings: 1 Accept, 1 Reject", result.stdout)

    def test_rulings_should_take_the_file_stem_of_the_round_as_the_stem(self) -> None:
        (self.run_dir / "opus-3.md").write_text(REPORT + "### 1. A\n### 2. B\n")
        (self.run_dir / "rulings-3.md").write_text("opus-3 1: Accept: x.\nopus 2: Reject: y.\n")
        for report_arg in ("opus", "opus-3"):
            with self.subTest(report=report_arg):
                result = subprocess.run(
                    [
                        "python3",
                        SCRIPT,
                        "rulings",
                        self.run_dir,
                        "--report",
                        report_arg,
                        "--round",
                        "3",
                    ],
                    capture_output=True,
                    text=True,
                    check=False,
                    env=ENV,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("opus: 2 findings: 1 Accept, 1 Reject", result.stdout)

    def test_rulings_should_require_matching_retro_entry_for_accepted_blocking_finding(
        self,
    ) -> None:
        (self.run_dir / "opus.md").write_text(
            REPORT
            + "### 1. Blocking issue\nSeverity: blocking\n"
            + "### 2. Small nit\nSeverity: nit\n"
        )
        (self.run_dir / "rulings-1.md").write_text("opus 1: Accept: x.\nopus 2: Accept: y.\n")
        cmd = ["python3", SCRIPT, "rulings", self.run_dir, "--report", "opus"]

        missing = subprocess.run(cmd, capture_output=True, text=True, check=False, env=ENV)
        self.assertEqual(missing.returncode, 1)
        self.assertIn("no retro.md entry for accepted blocking finding: opus 1", missing.stdout)

        for label, content in (
            ("blank class", "opus 1:  : add a check\n"),
            ("blank check", "opus 1: design:   \n"),
            ("missing check", "opus 1: design:\n"),
            ("next-line bleed", "opus 1: design:\nopus 2: missing test: add a test\n"),
            ("colon class", "opus 1: : add a check\n"),
        ):
            with self.subTest(bad=label):
                (self.run_dir / "retro.md").write_text(content)
                bad = subprocess.run(cmd, capture_output=True, text=True, check=False, env=ENV)
                self.assertEqual(bad.returncode, 1)
                self.assertIn("no retro.md entry for accepted blocking finding: opus 1", bad.stdout)

        (self.run_dir / "retro.md").write_text("opus 1: design: add a check\n")
        ok = subprocess.run(cmd, capture_output=True, text=True, check=False, env=ENV)
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

        (self.run_dir / "retro.md").unlink()
        (self.run_dir / "rulings-1.md").write_text("opus 1: Reject: x.\nopus 2: Accept: y.\n")
        nit_ok = subprocess.run(cmd, capture_output=True, text=True, check=False, env=ENV)
        self.assertEqual(nit_ok.returncode, 0, nit_ok.stdout + nit_ok.stderr)

    def test_rulings_round_two_should_require_round_two_stem_in_retro(self) -> None:
        (self.run_dir / "opus-2.md").write_text(
            REPORT + "### 1. Blocking round 2\nSeverity: blocking\n"
        )
        (self.run_dir / "rulings-2.md").write_text("opus 1: Accept: x.\n")
        cmd = [
            "python3",
            SCRIPT,
            "rulings",
            self.run_dir,
            "--round",
            "2",
            "--report",
            "opus",
        ]
        (self.run_dir / "retro.md").write_text("opus 1: design: brief\n")
        wrong_round = subprocess.run(cmd, capture_output=True, text=True, check=False, env=ENV)
        self.assertEqual(wrong_round.returncode, 1)
        self.assertIn(
            "no retro.md entry for accepted blocking finding: opus-2 1", wrong_round.stdout
        )
        (self.run_dir / "retro.md").write_text("opus-2 1: design: brief\n")
        ok = subprocess.run(cmd, capture_output=True, text=True, check=False, env=ENV)
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)


class Stats(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)

    def run_dir(self, name: str, files: dict[str, str]) -> Path:
        path = self.root / name
        path.mkdir()
        for file, text in files.items():
            (path / file).write_text(text)
        return path

    def stats(self) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["python3", SCRIPT, "stats", *sorted(self.root.iterdir())],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )

    def two_rounds(self, files: dict[str, str]) -> None:
        """Make a run of two rounds, with one blocking finding and one nit in round 1."""
        report = REPORT + "### 1. A\nSeverity: blocking\n### 2. B\nSeverity: nit\n"
        rulings = "sol 1: Accept (same as opus 1): x.\nsol 2: Defer to #12: later.\n"
        later = {"brief.md": "", "brief-2.md": "", "sol.md": report, "rulings-1.md": rulings}
        self.run_dir("two-rounds", later | files)

    def test_stats_should_count_rounds_and_rulings_by_round_and_severity(self) -> None:
        self.two_rounds({"rulings-final.md": "sol 1: Reject: not a round.\n"})
        one = self.run_dir("one-round", {"brief.md": ""})
        (one / "scratch").mkdir()
        (one / "scratch/brief.md").write_text("")
        self.run_dir("not-a-review", {"notes.md": ""})
        result = self.stats()
        self.assertEqual(result.returncode, 0, result.stderr)
        for line in (
            "runs: 2; last brief: 1: 1, 2: 1",
            "runs with no rulings file: 1",
            "round 1, blocking: 1: Accept: 1",
            "round 1, nit: 1: Defer: 1",
            "reviewer sol: 2: Accept: 1, Defer: 1",
        ):
            self.assertIn(line, result.stdout.splitlines())

    def test_stats_should_count_the_origin_of_each_later_blocking_finding(self) -> None:
        finding = "### {n}. C\nSeverity: blocking\n{origin}"
        empty = "Origin:\nWhere: x\n"
        origins = ("Origin: fix\n", "Origin: `missed`\n", "Origin: Missed\n", empty, "")
        origins += ("Origin: unfixed\n",)
        report = REPORT + "".join(finding.format(n=n, origin=o) for n, o in enumerate(origins))
        rulings = "".join(f"opus {n}: Accept: x.\n" for n in range(len(origins)))
        self.two_rounds({"opus-2.md": report, "rulings-2.md": rulings})
        result = self.stats()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("later rounds, blocking: 6: Accept: 6", result.stdout.splitlines())
        line = "origin of blocking findings after round 1: missed: 2, none: 2, fix: 1, unfixed: 1"
        self.assertIn(line, result.stdout.splitlines())

    def test_stats_should_count_retro_classes_without_case(self) -> None:
        retro = "sol 1: Incomplete fix: a neighbour row.\nopus-2 1: incomplete fix: x.\nno class\n"
        self.two_rounds({"retro.md": retro})
        result = self.stats()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("retro classes: incomplete fix: 2", result.stdout.splitlines())

    def test_stats_should_stop_on_a_run_that_is_not_a_directory(self) -> None:
        result = subprocess.run(
            ["python3", SCRIPT, "stats", self.root / "nope"],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("is not a directory", result.stderr)

    def test_stats_should_stop_when_no_run_has_a_brief(self) -> None:
        self.run_dir("not-a-review", {"notes.md": ""})
        result = self.stats()
        self.assertEqual(result.returncode, 1)
        self.assertIn("no RUN has a brief", result.stderr)

    def test_stats_should_expand_a_parent_directory_of_kept_runs(self) -> None:
        self.two_rounds({})
        self.run_dir("one-round", {"brief.md": ""})
        self.run_dir("not-a-review", {"notes.md": ""})
        result = subprocess.run(
            ["python3", SCRIPT, "stats", self.root],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("runs: 2; last brief: 1: 1, 2: 1", result.stdout.splitlines())


class SaveReport(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.agents = self.root / "projects/p/session/subagents"
        self.agents.mkdir(parents=True)

    def transcript(self, *blocks: object) -> None:
        entries = [{"type": "assistant", "message": {"content": [b]}} for b in blocks]
        entries.append({"type": "user", "message": {"content": [{"type": "text"}]}})
        lines = [json.dumps(entry, ensure_ascii=False) for entry in entries]
        (self.agents / "agent-abc.jsonl").write_text("\n".join(lines) + "\n\n", encoding="utf-8")

    def save(self, *args: str, stem: str = "opus") -> subprocess.CompletedProcess[str]:
        transcripts = ["--transcripts", str(self.root / "projects")]
        return subprocess.run(
            ["python3", SCRIPT, "save-report", self.root, stem, *args, *transcripts],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )

    def test_save_report_should_copy_the_handback_word_for_word(self) -> None:
        handback = {
            "type": "tool_use",
            "name": "SubagentHandback",
            "input": {"message": "Verdict: x"},
        }
        self.transcript({"type": "text", "text": "thinking aloud"}, handback)
        result = self.save("--agent", "abc", "--round", "2")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual((self.root / "opus-2.md").read_text(), "Verdict: x\n")

    def test_save_report_should_take_the_path_of_the_report_as_its_stem(self) -> None:
        self.transcript({"type": "text", "text": "Verdict: x"})
        result = self.save("--agent", "abc", "--round", "2", stem=str(self.root / "opus-2.md"))
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual((self.root / "opus-2.md").read_text(), "Verdict: x\n")

    def test_save_report_should_write_the_reply_to_the_out_file(self) -> None:
        self.transcript({"type": "text", "text": "Verdict: x"})
        out = self.root / "g1-task-1-tests-review.md"
        transcripts = ["--transcripts", str(self.root / "projects")]
        result = subprocess.run(
            ["python3", SCRIPT, "save-report", "--agent", "abc", "--out", out, *transcripts],
            capture_output=True,
            text=True,
            check=False,
            env=ENV,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(out.read_text(), "Verdict: x\n")
        self.assertFalse((self.root / "opus.md").exists())

    def test_save_report_should_stop_on_a_stem_and_an_out_file(self) -> None:
        self.transcript({"type": "text", "text": "Verdict: x"})
        result = self.save("--agent", "abc", "--out", str(self.root / "x.md"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("not both", result.stderr)

    def test_save_report_should_stop_on_the_path_of_another_round(self) -> None:
        self.transcript({"type": "text", "text": "Verdict: x"})
        result = self.save("--agent", "abc", stem=str(self.root / "opus-2.md"))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("is not the report of round 1", result.stderr)
        self.assertEqual(list(self.root.glob("*.md")), [])

    def test_save_report_should_keep_a_line_separator_in_the_reply(self) -> None:
        reply = "Verdict: x\u2028two\u0085three\n"
        handback = {"type": "tool_use", "name": "SubagentHandback", "input": {"message": reply}}
        self.transcript(handback)
        result = self.save("--agent", "abc")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "opus.md").read_text(encoding="utf-8"), reply)

    def test_save_report_should_fail_when_the_agent_stopped_during_its_work(self) -> None:
        self.transcript(
            {"type": "text", "text": "thinking aloud"}, {"type": "tool_use", "name": "Read"}
        )
        result = self.save("--agent", "abc")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no final reply", result.stdout)
        self.assertFalse((self.root / "opus.md").exists())

    def test_save_report_should_fail_on_a_line_that_is_not_json(self) -> None:
        self.transcript({"type": "text", "text": "Verdict: y"})
        with (self.agents / "agent-abc.jsonl").open("a", encoding="utf-8") as f:
            f.write('{"type": "assistant", "mess')
        result = self.save("--agent", "abc")
        self.assertEqual(result.returncode, 1)
        self.assertIn("not JSON", result.stderr)
        self.assertFalse((self.root / "opus.md").exists())

    def test_save_report_should_fail_on_a_blank_reply(self) -> None:
        self.transcript({"type": "tool_use", "name": "SubagentHandback", "input": {"message": " "}})
        result = self.save("--agent", "abc")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no final reply", result.stdout)

    def test_save_report_should_fail_when_two_transcripts_have_the_id(self) -> None:
        self.transcript({"type": "text", "text": "Verdict: y"})
        other = self.root / "projects/q/session/subagents"
        other.mkdir(parents=True)
        shutil.copy(self.agents / "agent-abc.jsonl", other)
        result = self.save("--agent", "abc")
        self.assertEqual(result.returncode, 1)
        self.assertIn("2 transcripts", result.stdout)

    def test_save_report_should_take_the_last_text_when_there_is_no_handback(self) -> None:
        self.transcript({"type": "text", "text": "first"}, {"type": "text", "text": "Verdict: y"})
        result = self.save("--agent", "agent-abc")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual((self.root / "opus.md").read_text(), "Verdict: y\n")

    def test_save_report_should_fail_when_no_transcript_has_the_id(self) -> None:
        result = self.save("--agent", "nope")
        self.assertEqual(result.returncode, 1)
        self.assertIn("0 transcripts", result.stdout)
        self.assertFalse((self.root / "opus.md").exists())


class RunAgy(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.repo = self.root / "repo"
        self.run_dir = self.root / "run"
        self.bin = self.root / "bin"
        self.repo.mkdir()
        self.run_dir.mkdir()
        self.bin.mkdir()
        (self.run_dir / "brief.md").write_text("brief", encoding="utf-8")
        (self.run_dir / "agy-settings.json").write_text("{}", encoding="utf-8")
        self.seen = self.root / "seen.json"
        agy = self.bin / "agy"
        agy.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "from pathlib import Path\n"
            "Path(os.environ['FAKE_SEEN']).write_text(json.dumps({\n"
            "    'argv': sys.argv[1:],\n"
            "    'cwd': os.getcwd(),\n"
            "    'pager': os.environ.get('PAGER'),\n"
            "}), encoding='utf-8')\n"
            "sys.stdout.write(os.environ.get('FAKE_OUT', ''))\n"
            "sys.stderr.write(os.environ.get('FAKE_ERR', ''))\n"
            "sys.exit(int(os.environ.get('FAKE_CODE', '0')))\n",
            encoding="utf-8",
        )
        agy.chmod(agy.stat().st_mode | stat.S_IXUSR)

    def run_agy(
        self,
        *args: str,
        out: str = "",
        err: str = "",
        code: int = 0,
    ) -> subprocess.CompletedProcess[str]:
        env = dict(
            ENV,
            PATH=f"{self.bin}:{ENV['PATH']}",
            FAKE_SEEN=str(self.seen),
            FAKE_OUT=out,
            FAKE_ERR=err,
            FAKE_CODE=str(code),
        )
        return subprocess.run(
            ["python3", SCRIPT, "run-agy", self.repo, self.run_dir, *args],
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )

    def test_run_agy_should_strip_status_lines_and_write_the_report(self) -> None:
        result = self.run_agy(
            "--model",
            "gemini-4-carbon-medium",
            "--stem",
            "carbon",
            out="Loading workspace...\nStatus: ready\nModel: gemini-4-carbon-medium\nVerdict: approve\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        report = self.run_dir / "carbon.md"
        self.assertEqual(result.stdout.strip(), str(report.resolve()))
        self.assertEqual(
            report.read_text(encoding="utf-8"),
            "Model: gemini-4-carbon-medium\nVerdict: approve\n",
        )
        seen = json.loads(self.seen.read_text(encoding="utf-8"))
        self.assertEqual(seen["cwd"], str(self.run_dir.resolve()))
        self.assertEqual(seen["pager"], "cat")
        argv = seen["argv"]
        self.assertEqual(argv[argv.index("--model") + 1], "gemini-4-carbon-medium")
        self.assertEqual(
            argv[argv.index("--settings") + 1], str((self.run_dir / "agy-settings.json").resolve())
        )
        self.assertEqual(
            argv[argv.index("--log-file") + 1], str((self.run_dir / "carbon-agy.log").resolve())
        )
        self.assertIn("--sandbox", argv)
        prompt = argv[argv.index("-p") + 1]
        self.assertIn(f"Read {(self.run_dir / 'brief.md').resolve()} and follow it.", prompt)
        self.assertIn(f"git -C {self.repo.resolve()}", prompt)
        self.assertTrue((self.run_dir / "outside-scratch").is_dir())

    def test_run_agy_should_use_the_round_brief_and_numbered_paths(self) -> None:
        (self.run_dir / "brief-2.md").write_text("brief 2", encoding="utf-8")
        result = self.run_agy(
            "--model",
            "gemini-4-hydrogen-high",
            "--stem",
            "hydrogen-2",
            "--round",
            "2",
            out="Model: gemini-4-hydrogen-high\nVerdict: approve\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            (self.run_dir / "hydrogen-2.md").read_text(encoding="utf-8"),
            "Model: gemini-4-hydrogen-high\nVerdict: approve\n",
        )
        seen = json.loads(self.seen.read_text(encoding="utf-8"))
        argv = seen["argv"]
        self.assertEqual(
            argv[argv.index("--log-file") + 1],
            str((self.run_dir / "hydrogen-2-agy.log").resolve()),
        )
        self.assertIn(str((self.run_dir / "brief-2.md").resolve()), argv[argv.index("-p") + 1])

    def test_run_agy_should_fail_and_print_cli_log_when_report_has_no_model_line(self) -> None:
        result = self.run_agy(
            "--model",
            "gemini-4-carbon-medium",
            "--stem",
            "carbon",
            out="Status line only\n",
            err="Permission denied: command(cargo)\n",
            code=0,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("with no report", result.stderr)
        self.assertIn("Permission denied: command(cargo)", result.stderr)
        self.assertFalse((self.run_dir / "carbon.md").exists())

    def test_run_agy_should_fail_and_print_cli_log_on_nonzero_exit(self) -> None:
        for label, out in (
            ("empty stdout", ""),
            ("partial report after Model line", "Model: gemini-4-carbon-medium\npartial\n"),
        ):
            with self.subTest(label=label):
                result = self.run_agy(
                    "--model",
                    "gemini-4-carbon-medium",
                    "--stem",
                    "carbon",
                    out=out,
                    err="quota exceeded\n",
                    code=2,
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn("agy exited 2", result.stderr)
                self.assertIn("quota exceeded", result.stderr)
                self.assertFalse((self.run_dir / "carbon.md").exists())

    def test_run_agy_should_use_spec_brief_when_axis_is_spec(self) -> None:
        (self.run_dir / "spec-brief.md").write_text("spec brief", encoding="utf-8")
        result = self.run_agy(
            "--model",
            "gemini-4-carbon-medium",
            "--stem",
            "spec-axis",
            "--axis",
            "spec",
            out="Model: gemini-4-carbon-medium\nVerdict: approve\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        seen = json.loads(self.seen.read_text(encoding="utf-8"))
        argv = seen["argv"]
        self.assertIn(str((self.run_dir / "spec-brief.md").resolve()), argv[argv.index("-p") + 1])

    def test_run_agy_should_fail_before_launch_when_prepare_files_are_missing(self) -> None:
        (self.run_dir / "agy-settings.json").unlink()
        result = self.run_agy("--model", "m", "--stem", "carbon")
        self.assertEqual(result.returncode, 1)
        self.assertIn("run prepare first", result.stderr)
        self.assertFalse(self.seen.exists())


if __name__ == "__main__":
    unittest.main()
