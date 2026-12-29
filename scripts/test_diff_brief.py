"""Unit tests for review-sisu's diff_brief.py: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import override
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / ".agents/skills/review-sisu/scripts/diff_brief.py"
spec = importlib.util.spec_from_file_location("diff_brief", SCRIPT)
# pyrefly: ignore[bad-argument-type]  the script is in the repository, so the spec is found
diff_brief = importlib.util.module_from_spec(spec)
# pyrefly: ignore[missing-attribute]  as above, and a file spec has a loader
spec.loader.exec_module(diff_brief)
# A pre-commit hook runs these tests with GIT_DIR and its kin set to the outer repository.
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}


class Repo(unittest.TestCase):
    """A repository of three commits, base, mid and head, and a side commit off base."""

    @override
    def setUp(self) -> None:
        self.repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.repo)
        self.git = ["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*self.git[:3], "init", "-q"], check=True, env=ENV)
        for message in ("base", "mid", "head"):
            subprocess.run(
                [*self.git, "commit", "-q", "--allow-empty", "-m", message], check=True, env=ENV
            )
        self.head, self.mid, self.base = (self.sha(r) for r in ("HEAD", "HEAD~1", "HEAD~2"))
        self.side = subprocess.run(
            [*self.git, "commit-tree", "HEAD~2^{tree}", "-p", self.base, "-m", "side"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()

    def sha(self, ref: str) -> str:
        return subprocess.run(
            [*self.git[:3], "rev-parse", ref], capture_output=True, text=True, check=True, env=ENV
        ).stdout.strip()

    def rebase(self, text: str) -> str:
        """A side commit off base that writes `f`, and its copy on HEAD, as a rebase leaves it."""
        tree = subprocess.run(
            [*self.git[:3], "mktree"],
            input=f"100644 blob {self.blob(text)}\tf\n",
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        side = subprocess.run(
            [*self.git, "commit-tree", tree, "-p", self.base, "-m", "side"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        subprocess.run([*self.git, "cherry-pick", side], capture_output=True, check=True, env=ENV)
        return side

    def blob(self, text: str) -> str:
        return subprocess.run(
            [*self.git[:3], "hash-object", "-w", "--stdin"],
            input=text,
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()


class LogMismatch(Repo):
    """log_mismatch on logs of the range base..HEAD."""

    def mismatch(self, text: str) -> str | None:
        log = Path(self.repo) / "mutation.log"
        log.write_text(text)
        with mock.patch.dict(os.environ, ENV, clear=True):
            return diff_brief.log_mismatch(log, self.repo, self.base, "HEAD")

    def summary(self, sha: str) -> str:
        return f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {sha})\n"

    def test_a_summary_on_the_head_should_pass(self) -> None:
        self.assertIsNone(
            self.mismatch(
                f"mutants\nmutation-test: FAIL: 0 caught, 0 unviable, 2 missed, 0 timeouts (HEAD {self.head})\n"
            )
        )

    def test_a_summary_on_an_earlier_commit_of_the_range_should_pass(self) -> None:
        self.assertIsNone(self.mismatch(self.summary(self.mid)))

    def test_a_summary_before_a_merge_of_main_should_pass(self) -> None:
        main = subprocess.run(
            [*self.git, "commit-tree", "HEAD~2^{tree}", "-p", self.base, "-m", "main"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()
        subprocess.run([*self.git, "merge", "-q", "--no-edit", main], check=True, env=ENV)
        self.base = main
        self.assertIsNone(self.mismatch(self.summary(self.mid)))

    def test_a_summary_on_the_base_should_fail(self) -> None:
        why = self.mismatch(self.summary(self.base))
        assert why is not None
        self.assertIn(f"measured {self.base[:8]}, which is not in", why)

    def test_a_summary_off_the_range_should_fail(self) -> None:
        why = self.mismatch(self.summary(self.side))
        assert why is not None
        self.assertIn(f"measured {self.side[:8]}, which is not in", why)

    def test_a_summary_on_uncommitted_changes_should_fail(self) -> None:
        why = self.mismatch(
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head} with uncommitted changes)\n"
        )
        assert why is not None
        self.assertIn("no summary line", why)

    def test_a_log_without_a_summary_should_fail(self) -> None:
        why = self.mismatch("coverage\nmutants still running\n")
        assert why is not None
        self.assertIn("no summary line", why)

    def test_a_summary_on_a_commit_that_a_rebase_copied_into_the_range_should_pass(self) -> None:
        self.assertIsNone(self.mismatch(self.summary(self.rebase("x\n"))))

    def test_a_summary_on_a_commit_whose_patch_differs_from_the_range_should_fail(self) -> None:
        side = self.rebase("x\n")
        (Path(self.repo) / "f").write_text("y\n")
        subprocess.run(
            [*self.git, "commit", "-q", "--amend", "-a", "-m", "changed"], check=True, env=ENV
        )
        why = self.mismatch(self.summary(side))
        assert why is not None
        self.assertIn(f"measured {side[:8]}, which is not in", why)


class CoverageMismatch(Repo):
    """head_mismatch on outputs of `make coverage` for the range base..HEAD."""

    def mismatch(self, text: str) -> str | None:
        path = Path(self.repo) / "coverage.txt"
        path.write_text(text)
        with mock.patch.dict(os.environ, ENV, clear=True):
            return diff_brief.head_mismatch(path, self.repo, "HEAD", "coverage")

    def test_coverage_on_the_head_should_pass(self) -> None:
        self.assertIsNone(self.mismatch(f"coverage: measured (HEAD {self.head})\nCoverage: 90%\n"))

    def test_coverage_on_an_earlier_commit_of_the_range_should_fail(self) -> None:
        why = self.mismatch(f"coverage: measured (HEAD {self.mid})\nCoverage: 90%\n")
        assert why is not None
        self.assertIn(f"measured {self.mid[:8]}, not the head {self.head[:8]}", why)

    def test_coverage_on_uncommitted_changes_should_fail(self) -> None:
        why = self.mismatch(
            f"coverage: measured (HEAD {self.head} with uncommitted changes)\nCoverage: 90%\n"
        )
        assert why is not None
        self.assertIn("measured uncommitted changes", why)

    def test_coverage_without_a_coverage_line_should_fail(self) -> None:
        why = self.mismatch("Coverage: 90%\n")
        assert why is not None
        self.assertIn("no coverage line", why)


class Brief(Repo):
    """The brief that main() writes; the test repository has no origin/main, so the script's own template is used."""

    def brief(self, *args: str) -> str:
        self.run_dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.run_dir)
        out = self.run_dir / "brief.md"
        with (
            mock.patch.dict(os.environ, ENV, clear=True),
            mock.patch.object(
                sys, "argv", ["diff_brief.py", self.repo, *args[:1], str(out), *args[1:]]
            ),
            mock.patch("sys.stderr"),
            mock.patch("sys.stdout"),
        ):
            diff_brief.main()
        return out.read_text()

    def test_a_diff_brief_should_name_its_range_by_full_shas(self) -> None:
        text = self.brief("HEAD~2..HEAD")
        self.assertIn(f"Target: {self.base}..{self.head}.", text)
        self.assertNotIn("# Check, for a plan", text)
        self.assertNotIn("# Re-review", text)

    def test_a_mutation_log_on_an_earlier_commit_should_list_the_later_commits(self) -> None:
        log = Path(self.repo) / "mutation.log"
        log.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.mid})\n"
        )
        text = self.brief("HEAD~2..HEAD", "--mutation-log", str(log))
        self.assertIn(
            f"measured at {self.mid[:8]}. Commits after it, not mutated: {self.head[:8]}", text
        )

    def test_a_mutation_log_before_a_rebase_should_name_the_rebased_commit(self) -> None:
        side = self.rebase("x\n")
        twin = self.sha("HEAD")
        log = Path(self.repo) / "mutation.log"
        log.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {side})\n"
        )
        text = self.brief("HEAD~3..HEAD", "--mutation-log", str(log))
        self.assertIn(f"measured at {side[:8]}, which a rebase made {twin[:8]}\n", text)

    def test_each_of_two_mutation_logs_should_get_a_focus_line_with_its_own_note(self) -> None:
        first, second = Path(self.repo) / "mutation-1.log", Path(self.repo) / "mutation-2.log"
        first.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.mid})\n"
        )
        second.write_text(
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head})\n"
        )
        text = self.brief(
            "HEAD~2..HEAD", "--mutation-log", str(first), "--mutation-log", str(second)
        )
        self.assertIn(
            f"Mutation-test log: {first}, measured at {self.mid[:8]}. Commits after it, not mutated: "
            f"{self.head[:8]}\n",
            text,
        )
        self.assertIn(f"Mutation-test log: {second}\n", text)

    def test_a_second_mutation_log_that_names_a_commit_outside_the_range_should_fail(self) -> None:
        good, bad = Path(self.repo) / "good.log", Path(self.repo) / "bad.log"
        good.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head})\n"
        )
        bad.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {'0' * 40})\n"
        )
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--mutation-log", str(good), "--mutation-log", str(bad))
        self.assertIn(str(bad), str(stop.exception))

    def test_a_missing_second_mutation_log_should_fail_before_writing(self) -> None:
        good = Path(self.repo) / "good.log"
        good.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head})\n"
        )
        with self.assertRaises(SystemExit):
            self.brief(
                "HEAD~2..HEAD", "--mutation-log", str(good), "--mutation-log", str(good) + ".none"
            )
        self.assertEqual(list(self.run_dir.iterdir()), [])

    def test_a_coverage_result_should_be_named_in_focus(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(f"coverage: measured (HEAD {self.head})\nuncovered: none\n")
        self.assertIn(
            f"Coverage result: {coverage}", self.brief("HEAD~2..HEAD", "--coverage", str(coverage))
        )

    def test_coverage_on_earlier_commit_should_pass_when_later_commits_are_non_rust(self) -> None:
        cov_sha = self.sha("HEAD")
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(f"coverage: measured (HEAD {cov_sha})\nuncovered: none\n")
        self.commit_file("fuzz/known_gaps.txt", "gap\n")
        gaps_sha = self.sha("HEAD")
        self.commit_file("docs/development.md", "doc\n")
        docs_sha = self.sha("HEAD")
        text = self.brief("HEAD~4..HEAD", "--coverage", str(coverage))
        self.assertIn(
            f"Coverage result: {coverage.resolve()}, measured at {cov_sha[:8]}. "
            f"Commits after it, non-Rust: {gaps_sha[:8]} {docs_sha[:8]}",
            text,
        )

    def test_coverage_on_the_base_should_fail(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(f"coverage: measured (HEAD {self.base})\nuncovered: none\n")
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--coverage", str(coverage))
        self.assertIn(
            f"measured {self.base[:8]}, not the head {self.head[:8]}", str(stop.exception)
        )

    def test_coverage_on_earlier_commit_should_fail_when_later_commit_touches_coverage_input(
        self,
    ) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        for path in (
            "crates/sisuc/src/x.rs",
            "crates/sisuc/src/lang.sisu",
            "docs/diagnostics/E0001.md",
            "docs/reference/arrays.md",
            "docs/register.md",
            "bench/x/main.sisu",
            "scripts/coverage.sh",
            "scripts/coverage_report.py",
        ):
            with self.subTest(path=path):
                cov_sha = self.sha("HEAD")
                coverage.write_text(f"coverage: measured (HEAD {cov_sha})\nuncovered: none\n")
                self.commit_file(path, "changed\n")
                with self.assertRaises(SystemExit) as stop:
                    self.brief("HEAD~2..HEAD", "--coverage", str(coverage))
                msg = str(stop.exception)
                self.assertIn("coverage-relevant", msg)
                self.assertIn("run make coverage again at the head", msg)

    def test_focus_signals_should_flag_added_scaling_known_rows(self) -> None:
        self.commit_file(
            "scripts/scaling.py",
            "KNOWN: list[tuple[str, str, int | str]] = [\n"
            '    ("old", "mir", 1),\n'
            '    ("moved", "check", 2),\n'
            "]\n",
        )
        # Reordering rows emits no noise.
        self.commit_file(
            "scripts/scaling.py",
            "KNOWN: list[tuple[str, str, int | str]] = [\n"
            '    ("moved", "check", 2),\n'
            '    ("old", "mir", 1),\n'
            "    # comment only\n"
            "]\n",
        )
        self.assertNotIn("Added `KNOWN` rows", self.brief("HEAD~1..HEAD"))
        with self.subTest(case="type annotation and inline comment"):
            self.commit_file(
                "scripts/scaling.py",
                "KNOWN: list[tuple[str, str, int | float | str]] = [\n"
                '    ("moved", "check", 2),  # kept comment\n'
                '    ("old", "mir", 1),\n'
                "]\n",
            )
            self.assertNotIn("Added `KNOWN` rows", self.brief("HEAD~1..HEAD"))
        self.commit_file(
            "scripts/scaling.py",
            "KNOWN: list[tuple[str, str, int | float | str]] = [\n"
            '    ("moved", "check", 2),  # kept comment\n'
            '    ("old", "mir", 1),\n'
            '    ("new shape", "check", 999),\n'
            "]\n",
        )
        focus = self.brief("HEAD~1..HEAD").split("# Focus", 1)[1]
        self.assertIn("Added `KNOWN` rows in `scripts/scaling.py`", focus)
        self.assertIn("('new shape', 'check', 999)", focus)
        self.assertNotIn("old", focus)
        self.assertNotIn("Added `KNOWN` rows", self.brief("HEAD~1..HEAD", "--axis", "spec"))

    def test_focus_signals_should_flag_added_ignored_unify_calls_in_check(self) -> None:
        self.commit_file(
            "crates/sisuc/src/check/u.rs",
            "fn f() {\n"
            "    // let _ = self.unify(c, d);\n"
            '    let s = "let _ = self.unify(e, f);";\n'
            '    let doc = r#"\n'
            "#[cfg(test)]\n"
            "mod tests {\n"
            '"#;\n'
            "    let _ = self.unify(a, b);\n"
            "    let _ = self.unify_use(a, b, span);\n"
            "}\n"
            "#[cfg(test)]\n"
            "// unit tests\n"
            "mod tests {\n"
            "    fn t() {\n"
            "        let _ = self.unify(g, h);\n"
            "    }\n"
            "}\n",
        )
        focus = self.brief("HEAD~1..HEAD").split("# Focus", 1)[1]
        self.assertIn("Added ignored `.unify` calls in `crates/sisuc/src/check/`", focus)
        self.assertIn("crates/sisuc/src/check/u.rs:8: let _ = self.unify(a, b);", focus)
        self.assertIn("crates/sisuc/src/check/u.rs:9: let _ = self.unify_use(a, b, span);", focus)
        self.assertNotIn("self.unify(c, d)", focus)
        self.assertNotIn("self.unify(e, f)", focus)
        self.assertNotIn("self.unify(g, h)", focus)
        self.assertNotIn(
            "Added ignored `.unify` calls", self.brief("HEAD~1..HEAD", "--axis", "spec")
        )
        # Moving or re-indenting the identical line emits no noise.
        self.commit_file(
            "crates/sisuc/src/check/u.rs",
            "fn f() {\n"
            "    if true {\n"
            "        let _ = self.unify(a, b);\n"
            "        let _ = self.unify_use(a, b, span);\n"
            "    }\n"
            "}\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    fn t() {\n"
            "        let _ = self.unify(g, h);\n"
            "    }\n"
            "}\n",
        )
        self.assertNotIn("Added ignored `.unify` calls", self.brief("HEAD~1..HEAD"))

    def test_bulk_test_fixture_deletion_should_require_focus_explanation(self) -> None:
        names = [f"f{i}.sisu" for i in range(6)]
        for name in names:
            path = f"crates/sisuc/tests/run/{name}"
            file = Path(self.repo) / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(f"fn main() {{ println({name!r}) }}\n")
        subprocess.run([*self.git, "add", "."], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", "add fixtures"], check=True, env=ENV)
        base_sha = self.sha("HEAD")

        # Pure renames of 6 fixtures pass without a focus note even with diff.renames=false.
        subprocess.run([*self.git, "config", "diff.renames", "false"], check=True, env=ENV)
        for name in names:
            subprocess.run(
                [
                    *self.git,
                    "mv",
                    f"crates/sisuc/tests/run/{name}",
                    f"crates/sisuc/tests/run/moved_{name}",
                ],
                check=True,
                env=ENV,
            )
        subprocess.run([*self.git, "commit", "-q", "-m", "rename fixtures"], check=True, env=ENV)
        self.brief(f"{base_sha}..HEAD")

        # Delete 5 fixtures: allowed without a focus note.
        for name in names[:5]:
            (Path(self.repo) / f"crates/sisuc/tests/run/moved_{name}").unlink()
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", "delete 5"], check=True, env=ENV)
        rename_sha = self.sha("HEAD~1")
        self.brief(f"{rename_sha}..HEAD")

        # Delete the 6th fixture: fails without explanation, names count and focus file.
        (Path(self.repo) / f"crates/sisuc/tests/run/moved_{names[5]}").unlink()
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", "delete 6th"], check=True, env=ENV)
        with self.assertRaises(SystemExit) as stop1:
            self.brief(f"{rename_sha}..HEAD")
        self.assertIn("6 test fixture files deleted", str(stop1.exception))
        self.assertIn('name each deleted file or write "bulk test deletion"', str(stop1.exception))
        self.assertIn("RUN/focus.md", str(stop1.exception))

        # Round 2 names RUN/focus-2.md.
        prior = Path(self.repo) / "opus.md"
        prior.write_text("Verdict: changes needed\n")
        with self.assertRaises(SystemExit) as stop2:
            self.brief(
                f"{rename_sha}..HEAD",
                "--round",
                "2",
                "--prior",
                str(prior),
                "--rulings",
                str(prior),
            )
        self.assertIn("RUN/focus-2.md", str(stop2.exception))

        # Passing --axis spec skips the gate.
        self.brief(f"{rename_sha}..HEAD", "--axis", "spec")

        # Passing with "bulk test deletion" (case-insensitive) succeeds.
        focus = Path(self.repo) / "focus.md"
        focus.write_text("Bulk test deletion: obsolete cases.\n")
        self.brief(f"{rename_sha}..HEAD", "--focus", str(focus))

        # Passing with every deleted fixture's basename succeeds.
        focus.write_text("Deleted: " + ", ".join(f"moved_{n}" for n in names) + ".\n")
        self.brief(f"{rename_sha}..HEAD", "--focus", str(focus))

    def test_replacing_small_fixtures_should_trip_gate_and_require_exact_basename(self) -> None:
        # Deleting 6 small fixtures while adding 6 different small fixtures still trips the gate.
        small = ["a.sisu", "b.sisu", "c.sisu", "d.sisu", "e.sisu", "f.sisu"]
        for i, name in enumerate(small):
            p = Path(self.repo) / f"crates/sisuc/tests/run/{name}"
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(f"fn main() {{ println({i}) }}\n")
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", "add small"], check=True, env=ENV)
        small_sha = self.sha("HEAD")
        for i, name in enumerate(small):
            (Path(self.repo) / f"crates/sisuc/tests/run/{name}").unlink()
            p = Path(self.repo) / f"crates/sisuc/tests/run/new_{name}"
            p.write_text(f"fn main() {{ println({i + 100}) }}\n")
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", "replace small"], check=True, env=ENV)
        with self.assertRaises(SystemExit) as stop3:
            self.brief(f"{small_sha}..HEAD")
        self.assertIn("6 test fixture files deleted", str(stop3.exception))

        # Substring match `extra.sisu` must NOT satisfy deleted `a.sisu`.
        focus = Path(self.repo) / "focus.md"
        focus.write_text("Deleted: extra.sisu, b.sisu, c.sisu, d.sisu, e.sisu, f.sisu.\n")
        with self.assertRaises(SystemExit) as stop4:
            self.brief(f"{small_sha}..HEAD", "--focus", str(focus))
        self.assertIn("6 test fixture files deleted", str(stop4.exception))
        focus.write_text("Deleted: " + ", ".join(small) + ".\n")
        self.brief(f"{small_sha}..HEAD", "--focus", str(focus))
        focus.write_text(
            "Deleted: " + ", ".join(f"crates/sisuc/tests/run/{name}" for name in small) + ".\n"
        )
        self.brief(f"{small_sha}..HEAD", "--focus", str(focus))

    def test_coverage_with_none_sections_should_pass(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(
            f"coverage: measured (HEAD {self.head})\n"
            "Coverage: lines 90.0%, regions 90.0%, branches 90.0%, changed lines 100.0% (2 of 2).\n\n"
            "Uncovered regions touching changed code:\n(none)\n\n"
            "Other uncovered regions in changed files (advisory):\n"
            "crates/sisuc/src/a.rs:99:1-99:10: fn adv()\n\n"
            "Missed branches on changed lines:\n(none)\n"
        )
        self.assertIn(
            f"Coverage result: {coverage}", self.brief("HEAD~2..HEAD", "--coverage", str(coverage))
        )

    def test_uncovered_changed_region_should_fail_without_focus_justification(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(
            "Uncovered regions touching changed code:\n"
            "crates/sisuc/src/noise.rs:5:1-5:5: build noise before coverage line\n\n"
            f"coverage: measured (HEAD {self.head})\n"
            "Uncovered regions touching changed code:\n"
            "crates/sisuc/src/a.rs:12:5-12:18: return None\n\n"
            "Missed branches on changed lines:\n(none)\n"
        )
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--coverage", str(coverage))
        msg = str(stop.exception)
        self.assertIn("crates/sisuc/src/a.rs:12", msg)
        self.assertNotIn("noise.rs:5", msg)
        self.assertIn("RUN/focus.md", msg)

    def test_missed_changed_branch_should_fail_without_focus_justification(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(
            f"coverage: measured (HEAD {self.head})\n"
            "Uncovered regions touching changed code:\n(none)\n\n"
            "Missed branches on changed lines:\n"
            "crates/sisuc/src/b.rs:27: missed 1 of 2: if flag {\n"
        )
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--coverage", str(coverage))
        self.assertIn("crates/sisuc/src/b.rs:27", str(stop.exception))

    def test_justified_coverage_gaps_in_focus_should_pass(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(
            f"coverage: measured (HEAD {self.head})\n"
            "Uncovered regions touching changed code:\n"
            "crates/sisuc/src/a.rs:12:5-12:18: return None\n\n"
            "Missed branches on changed lines:\n"
            "crates/sisuc/src/b.rs:27: missed 1 of 2: if flag {\n"
        )
        focus = Path(self.repo) / "focus.md"
        focus.write_text(
            "- `crates/sisuc/src/a.rs:12`: defensive fallback.\n"
            "- `crates/sisuc/src/b.rs:27`: false side requires OOM.\n"
        )
        text = self.brief("HEAD~2..HEAD", "--coverage", str(coverage), "--focus", str(focus))
        self.assertIn(f"Coverage result: {coverage}", text)

    def test_coverage_focus_justification_should_require_line_boundary_match(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(
            f"coverage: measured (HEAD {self.head})\n"
            "Uncovered regions touching changed code:\n"
            "crates/sisuc/src/a.rs:1:1-1:9: fn f()\n"
        )
        focus = Path(self.repo) / "focus.md"
        focus.write_text("crates/sisuc/src/a.rs:10: unrelated.\n")
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--coverage", str(coverage), "--focus", str(focus))
        self.assertIn("crates/sisuc/src/a.rs:1", str(stop.exception))

    def test_round_two_coverage_failure_should_name_focus_two(self) -> None:
        coverage = Path(self.repo) / "coverage.txt"
        coverage.write_text(
            f"coverage: measured (HEAD {self.head})\n"
            "Uncovered regions touching changed code:\n"
            "crates/sisuc/src/a.rs:12:5-12:18: return None\n"
        )
        prior = Path(self.repo) / "opus.md"
        prior.write_text("Verdict: changes needed\n")
        with self.assertRaises(SystemExit) as stop:
            self.brief(
                "HEAD~1..HEAD",
                "--coverage",
                str(coverage),
                "--round",
                "2",
                "--prior",
                str(prior),
                "--rulings",
                str(prior),
            )
        self.assertIn("RUN/focus-2.md", str(stop.exception))

    def commit_file(self, path: str, text: str) -> None:
        """Commit `text` at `path` on HEAD."""
        file = Path(self.repo) / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        subprocess.run([*self.git, "add", path], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", path], check=True, env=ENV)

    def test_a_memory_safety_log_on_the_head_should_be_named_in_focus_with_its_result(
        self,
    ) -> None:
        log = Path(self.repo) / "memory.txt"
        log.write_text(f"Summary: 3 tests\nmemory-safety: FAIL (HEAD {self.head})\n")
        text = self.brief("HEAD~2..HEAD", "--memory-safety-log", str(log))
        self.assertIn(f"Memory-safety log: {log}: FAIL\n", text)

    def test_a_memory_safety_log_of_the_base_should_fail_before_writing_in_round_one(
        self,
    ) -> None:
        log = Path(self.repo) / "memory.txt"
        log.write_text(f"memory-safety: PASS (HEAD {self.base})\n")
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--memory-safety-log", str(log))
        self.assertIn("run make memory-safety again", str(stop.exception))
        self.assertEqual(list(self.run_dir.iterdir()), [])

    def test_a_memory_safety_log_of_an_earlier_commit_should_list_the_commits_after_it(
        self,
    ) -> None:
        log = Path(self.repo) / "memory.txt"
        log.write_text(f"memory-safety: PASS (HEAD {self.mid})\n")
        text = self.brief("HEAD~2..HEAD", "--memory-safety-log", str(log))
        self.assertIn(
            f"{log.resolve()}: PASS, measured at {self.mid[:8]}. Commits after it: {self.head[:8]}",
            text,
        )
        self.assertNotIn("Memory tests: not run", text)

    def test_a_later_round_should_take_the_memory_safety_log_of_an_earlier_round(self) -> None:
        log, prior = Path(self.repo) / "memory.txt", Path(self.repo) / "opus.md"
        log.write_text(f"memory-safety: PASS (HEAD {self.base})\n")
        prior.write_text("Verdict: changes needed\n")
        text = self.brief(
            "HEAD~1..HEAD",
            "--memory-safety-log",
            str(log),
            *("--round", "2", "--prior", str(prior), "--rulings", str(prior)),
        )
        self.assertIn(f"{log.resolve()}: PASS, measured at {self.base[:8]}.", text)

    def test_commits_after_the_log_that_change_codegen_should_say_the_tests_did_not_run(
        self,
    ) -> None:
        log = Path(self.repo) / "memory.txt"
        log.write_text(f"memory-safety: PASS (HEAD {self.head})\n")
        self.commit_file("crates/sisuc/src/codegen/a.rs", "fn a() {}\n")
        text = self.brief("HEAD~3..HEAD", "--memory-safety-log", str(log))
        self.assertIn("Memory tests: not run on the commits after the log.", text)

    def test_a_memory_safety_log_should_need_its_own_line_when_it_holds_a_coverage_line(
        self,
    ) -> None:
        log = Path(self.repo) / "memory.txt"
        log.write_text(f"coverage: measured (HEAD {self.head})\n")
        with self.assertRaises(SystemExit) as stop:
            self.brief("HEAD~2..HEAD", "--memory-safety-log", str(log))
        self.assertIn("no memory-safety line", str(stop.exception))

    def test_a_diff_of_crates_without_a_memory_safety_log_should_say_the_tests_did_not_run(
        self,
    ) -> None:
        self.commit_file("crates/sisuc/src/codegen/a.rs", "fn a() {}\n")
        self.assertIn("Memory tests: not run.", self.brief("HEAD~3..HEAD"))

    def test_a_diff_of_each_memory_path_should_say_the_memory_tests_did_not_run(self) -> None:
        for path in (
            "crates/runtime/src/a.rs",
            "crates/runtime-system/src/lib.rs",
            "crates/sisuc/src/codegen/a.rs",
            "crates/sisuc/src/mir/a.rs",
            "crates/sisuc/src/link.rs",
            "crates/sisuc/src/prelude.sisu",
            "crates/sisuc/tests/cases.rs",
            "crates/sisuc/tests/support/mod.rs",
            "crates/sisuc/tests/run/a.sisu",
            "site/programs/run/a.sisu",
            ".config/nextest.toml",
            "scripts/build-runtime.sh",
        ):
            with self.subTest(path=path):
                self.commit_file(path, "a\n")
                self.assertIn("Memory tests: not run.", self.brief("HEAD~1..HEAD"))

    def test_each_root_of_the_memory_cases_should_be_a_memory_path(self) -> None:
        crate = Path(__file__).resolve().parents[1] / "crates/sisuc"
        cases = (crate / "tests/cases.rs").read_text()
        roots = re.findall(r'test = (?:site_)?memory, root = "([^"]+)"', cases)
        self.assertEqual(len(roots), 2)
        for root in roots:
            path = (crate / root).resolve().relative_to(crate.parents[1]).as_posix()
            self.assertTrue(
                any(path == p or path.startswith(f"{p}/") for p in diff_brief.MEMORY_PATHS), path
            )

    def test_a_diff_of_the_checker_should_get_no_memory_test_line(self) -> None:
        self.commit_file("crates/sisuc/src/check/a.rs", "fn a() {}\n")
        self.assertNotIn("Memory tests", self.brief("HEAD~3..HEAD"))

    def test_a_diff_of_crates_with_a_memory_safety_log_should_not_say_the_tests_did_not_run(
        self,
    ) -> None:
        self.commit_file("crates/sisuc/src/codegen/a.rs", "fn a() {}\n")
        head = subprocess.run(
            [*self.git, "rev-parse", "HEAD"], capture_output=True, text=True, check=True, env=ENV
        ).stdout.strip()
        log = Path(self.repo) / "memory.txt"
        log.write_text(f"memory-safety: PASS (HEAD {head})\n")
        text = self.brief("HEAD~3..HEAD", "--memory-safety-log", str(log))
        self.assertIn(f"Memory-safety log: {log.resolve()}: PASS", text)
        self.assertNotIn("Memory tests", text)

    def test_a_diff_outside_crates_should_get_no_memory_test_line(self) -> None:
        self.commit_file("docs/a.md", "a\n")
        self.assertNotIn("Memory tests", self.brief("HEAD~3..HEAD"))

    def test_a_brief_should_name_origin_mains_rules_when_the_diff_changes_them(self) -> None:
        self.commit_file("CODING_STANDARDS.md", "main rules\n")
        subprocess.run(
            [*self.git, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True, env=ENV
        )
        self.commit_file("CODING_STANDARDS.md", "branch rules\n")
        text = self.brief("HEAD~1..HEAD")
        copy = self.run_dir / "CODING_STANDARDS.md"
        self.assertEqual(copy.read_text(), "main rules\n")
        self.assertIn(f"- `{copy}`: `CODING_STANDARDS.md` as `origin/main` has", text)
        self.assertIn("The diff changes `CODING_STANDARDS.md`. Judge the diff by the copy", text)

    def test_a_brief_without_origin_main_should_name_the_checkouts_rules(self) -> None:
        text = self.brief("HEAD~2..HEAD")
        self.assertIn(f"- `{Path(self.repo).resolve() / 'CODING_STANDARDS.md'}`:", text)
        self.assertNotIn("The diff changes `CODING_STANDARDS.md`.", text)
        self.assertFalse((self.run_dir / "CODING_STANDARDS.md").exists())
        self.assertIn("because origin/main has none", text)

    def test_a_diff_of_the_checkouts_rules_should_not_claim_origin_mains_copy(self) -> None:
        self.commit_file("CODING_STANDARDS.md", "branch rules\n")
        text = self.brief("HEAD~1..HEAD")
        self.assertIn("The diff changes `CODING_STANDARDS.md`. Review the changed rules", text)
        self.assertNotIn("Judge the diff by the copy", text)

    def test_a_later_diff_round_should_keep_rust_skill_only_for_soundness_and_abi_seams(
        self,
    ) -> None:
        prior = Path(self.repo) / "opus.md"
        prior.write_text("Verdict: changes needed\n")
        with mock.patch.object(diff_brief, "find_skill", return_value=prior):
            for label, path, text in (
                ("Cargo manifest", "Cargo.toml", "[workspace]\n"),
                ("custom Error", "crates/sisuc/src/e_r2.rs", "pub enum FixError { Bad }\n"),
                ("pub in lib.rs", "crates/c_r2/src/lib.rs", "pub fn exported() {}\n"),
            ):
                with self.subTest(dropped=label):
                    self.commit_file(path, text)
                    first = self.brief("HEAD~1..HEAD")
                    later = self.brief(
                        "HEAD~1..HEAD",
                        "--round",
                        "2",
                        "--prior",
                        str(prior),
                        "--rulings",
                        str(prior),
                    )
                    self.assertIn("judge the Rust idiom", first)
                    self.assertNotIn("judge the Rust idiom", later)

            self.commit_file(
                "crates/c_r2_mix/src/lib.rs",
                "pub fn exported() -> i32 { 1 }\nfn kept_unsafe() { unsafe {} }\n",
            )
            self.commit_file(
                "crates/c_r2_mix/src/lib.rs",
                "pub fn exported() -> i32 { 2 }\nfn kept_unsafe() { unsafe {} }\n",
            )
            # Kills the `_api_risky` mutant when `lib.rs` also holds an untouched `unsafe`.
            self.assertNotIn(
                "judge the Rust idiom",
                self.brief(
                    "HEAD~1..HEAD",
                    "--round",
                    "2",
                    "--prior",
                    str(prior),
                    "--rulings",
                    str(prior),
                ),
            )

            for label, path, text in (
                ("unsafe block", "crates/sisuc/src/u_r2.rs", "fn f() { unsafe {} }\n"),
                ("extern C", "crates/sisuc/src/abi_r2.rs", 'extern "C" fn f() {}\n'),
                ("runtime crate", "crates/runtime/src/r2.rs", "pub fn r() {}\n"),
            ):
                with self.subTest(kept=label):
                    self.commit_file(path, text)
                    later = self.brief(
                        "HEAD~1..HEAD",
                        "--round",
                        "2",
                        "--prior",
                        str(prior),
                        "--rulings",
                        str(prior),
                    )
                    self.assertIn("judge the Rust idiom", later)

    def test_a_spec_axis_diff_brief_should_keep_only_spec_checks_and_drop_code_signals(
        self,
    ) -> None:
        prior = Path(self.repo) / "skill.md"
        prior.write_text("skill\n")
        self.commit_file("scripts/test_z.py", "def test_a(): pass\ndef test_b(): pass\n")
        self.commit_file("scripts/test_z.py", "def test_a(): pass\n")
        self.commit_file(
            "crates/sisuc/src/codegen/m.rs",
            "fn a(x: i32) { unsafe {} match x { _ => {} } }\n",
        )
        with mock.patch.object(diff_brief, "find_skill", return_value=prior):
            all_text = self.brief("HEAD~2..HEAD")
            spec_text = self.brief("HEAD~2..HEAD", "--axis", "spec")
        self.assertIn("Removed from the tests", all_text)
        self.assertIn("Added wildcard match arms", all_text)
        self.assertIn("Memory tests: not run.", all_text)
        self.assertIn("# Check, for a spec-axis review", spec_text)
        self.assertNotIn("# Check, for every kind", spec_text)
        self.assertNotIn("# Diagnostics", spec_text)
        self.assertNotIn("# Check, for a diff", spec_text)
        self.assertNotIn("judge the Rust idiom", spec_text)
        self.assertNotIn("authoring gate", spec_text)
        self.assertNotIn("Removed from the tests", spec_text)
        self.assertNotIn("Added wildcard match arms", spec_text)
        self.assertNotIn("Memory tests: not run.", spec_text)

    def test_spec_axis_on_a_plan_should_fail(self) -> None:
        plan = Path(self.repo) / "plan.md"
        plan.write_text("# Plan\n")
        with self.assertRaises(SystemExit) as stop:
            self.brief(str(plan), "--kind", "plan", "--axis", "spec")
        self.assertIn("--axis spec is for a diff", str(stop.exception))

    def test_a_default_diff_brief_should_drop_spec_axis(self) -> None:
        self.assertNotIn("# Check, for a spec-axis review", self.brief("HEAD~2..HEAD"))

    def test_a_diff_brief_should_surface_only_comment_and_docstring_shortcuts(self) -> None:
        self.commit_file(
            "crates/sisuc/src/sc.rs",
            "//! shortcut: module doc limit, upgrade on M10\n"
            "// shortcut: old limit, upgrade on M10\n"
            "// shortcut: kept limit, upgrade on M11\n"
            "/// shortcut: item doc limit, upgrade on M11\n"
            'const LIT: &str = "shortcut: ignored string";\nfn a() {}\n',
        )
        self.commit_file(
            "crates/sisuc/src/sc.rs",
            "//! shortcut: module doc limit, upgrade on M12\n"
            "// shortcut: new limit, upgrade on M12\n"
            "// shortcut: kept limit, upgrade on M11\n"
            "/// shortcut: item doc limit, upgrade on M12\n"
            'const LIT: &str = "shortcut: updated ignored string";\nfn a() {}\n',
        )
        self.commit_file(
            "scripts/sc.py",
            '"""Doc.\n\n    shortcut: python docstring limit, upgrade later\n"""\n'
            'if "shortcut:" in "shortcut: code ignored":\n    pass\n',
        )
        self.commit_file("install.sh", "# shortcut: shell limit, upgrade later\necho ok\n")
        focus = self.brief("HEAD~3..HEAD").split("# Focus", 1)[1]
        self.assertIn("Changed `shortcut:` comments", focus)
        self.assertIn("+ crates/sisuc/src/sc.rs:1: //! shortcut: module doc limit", focus)
        self.assertIn("+ crates/sisuc/src/sc.rs:2: // shortcut: new limit", focus)
        self.assertIn("- crates/sisuc/src/sc.rs:2: // shortcut: old limit", focus)
        self.assertIn("+ crates/sisuc/src/sc.rs:4: /// shortcut: item doc limit", focus)
        self.assertIn("+ scripts/sc.py:3: shortcut: python docstring limit", focus)
        self.assertIn("+ install.sh:1: # shortcut: shell limit", focus)
        self.assertNotIn("ignored", focus)
        self.assertIn("Existing `shortcut:` comments in changed files", focus)
        self.assertIn("- crates/sisuc/src/sc.rs:3: // shortcut: kept limit", focus)
        existing_section = focus.split("Existing `shortcut:` comments", 1)[1]
        self.assertNotIn("new limit", existing_section)

    def test_a_diff_brief_should_surface_added_ir_wildcards_and_ignore_closures_and_tests(
        self,
    ) -> None:
        self.commit_file(
            "crates/sisuc/src/check/w.rs",
            'fn f(x: i32, xs: Vec<i32>) {\n    // _ => ignored\n    let s = "_ => ignored";\n'
            "    let _ = xs.iter().map(|_| 1).count();\n    let g = |_, y: i32| y;\n"
            "    match x { foo_bar => 1, _ => 2 }\n"
            "    match x { _ if x == 0 => 1, 0 => 2 }\n"
            "    match x { _if => 1 }\n"
            "}\n",
        )
        self.commit_file(
            "crates/sisuc/src/check/tests.rs",
            "fn t(x: i32) { match x { _ => 1 } }\n",
        )
        self.commit_file(
            "crates/sisuc/src/check/tests/w.rs",
            "fn t(x: i32) { match x { _ => 1 } }\n",
        )
        focus = self.brief("HEAD~3..HEAD").split("# Focus", 1)[1]
        self.assertIn("Added wildcard match arms in compiler source", focus)
        self.assertIn("crates/sisuc/src/check/w.rs:6:", focus)
        self.assertIn("crates/sisuc/src/check/w.rs:7:", focus)
        self.assertNotIn("_if =>", focus)
        self.assertNotIn("ignored", focus)
        self.assertNotIn("|_|", focus)
        self.assertNotIn("|_, y", focus)
        self.assertNotIn("tests.rs", focus)
        self.assertNotIn("tests/w.rs", focus)
        # Re-indenting an existing wildcard arm must not report it as newly added.
        self.commit_file(
            "crates/sisuc/src/check/w.rs",
            "fn f(x: i32, xs: Vec<i32>) {\n    if true {\n        // _ => ignored\n"
            '        let s = "_ => ignored";\n'
            "        let _ = xs.iter().map(|_| 1).count();\n        let g = |_, y: i32| y;\n"
            "        match x { foo_bar => 1, _ => 2 }\n"
            "        match x { _ if x == 0 => 1, 0 => 2 }\n"
            "        match x { _if => 1 }\n"
            "    }\n}\n",
        )
        self.assertNotIn("Added wildcard match arms", self.brief("HEAD~1..HEAD"))
        # Removing one `_ => 2` must not hide two added `_ => 2` lines.
        self.commit_file(
            "crates/sisuc/src/check/w2.rs",
            "fn a(x: i32) {\n    match x { _ => 2 }\n}\n"
            "fn mid() -> i32 { 1 }\n"
            "fn b(x: i32) -> i32 { x }\n"
            "fn c(x: i32) -> i32 { x }\n",
        )
        self.commit_file(
            "crates/sisuc/src/check/w2.rs",
            "fn a(x: i32) {\n    match x { 0 => 2 }\n}\n"
            "fn mid() -> i32 { 1 }\n"
            "fn b(x: i32) -> i32 {\n    match x { _ => 2 }\n}\n"
            "fn c(x: i32) -> i32 {\n    match x { _ => 2 }\n}\n",
        )
        focus2 = self.brief("HEAD~1..HEAD").split("# Focus", 1)[1]
        self.assertIn("crates/sisuc/src/check/w2.rs:9: match x { _ => 2 }", focus2)

    def test_iter_diff_hunks_should_ignore_header_like_lines_inside_hunk_bodies(self) -> None:
        raw_diff = (
            "diff --git a/real.rs b/real.rs\n"
            "--- a/real.rs\n"
            "+++ b/real.rs\n"
            "@@ -1,2 +1,2 @@\n"
            "--- a/fake.rs\n"
            "+++ b/fake.rs\n"
            "@@ -10,1 +10,1 @@\n"
            "-old\n"
            "+new\n"
        )
        hunks = diff_brief._iter_diff_hunks(raw_diff)
        self.assertEqual(len(hunks), 2)
        self.assertEqual(hunks[0][0], ("real.rs", 1, 2, "real.rs", 1, 2))
        self.assertEqual(hunks[0][1], [("-", 1, "-- a/fake.rs"), ("+", 1, "++ b/fake.rs")])
        self.assertEqual(hunks[1][0], ("real.rs", 10, 1, "real.rs", 10, 1))

    def test_a_diff_brief_should_surface_touched_state_structs(self) -> None:
        self.commit_file(
            "crates/sisuc/src/check/state.rs",
            "struct Body {\n    a: i32,\n}\nfn helper() -> i32 { 1 }\n",
        )
        self.commit_file(
            "crates/sisuc/src/check/state.rs",
            "struct Body {\n    a: i32,\n}\nfn helper() -> i32 { 2 }\n",
        )
        self.assertNotIn("Tracked state structs touched", self.brief("HEAD~1..HEAD"))
        self.commit_file(
            "crates/sisuc/src/check/state.rs",
            "struct Body {\n    a: i32,\n    b: bool,\n}\nfn helper() -> i32 { 2 }\n",
        )
        focus = self.brief("HEAD~1..HEAD").split("# Focus", 1)[1]
        self.assertIn("Tracked state structs touched", focus)
        self.assertIn("- crates/sisuc/src/check/state.rs: struct Body", focus)

    def test_a_dated_spec_should_list_adrs_added_after_its_date(self) -> None:
        (Path(self.repo) / "docs/adr").mkdir(parents=True)
        (Path(self.repo) / "docs/adr/0001-old.md").write_text("# Old\n")
        subprocess.run([*self.git, "add", "."], check=True, env=ENV)
        subprocess.run(
            [*self.git, "commit", "-q", "-m", "old adr"],
            check=True,
            env={
                **ENV,
                "GIT_COMMITTER_DATE": "2026-10-10T12:00:00Z",
                "GIT_AUTHOR_DATE": "2026-10-10T12:00:00Z",
            },
        )
        (Path(self.repo) / "docs/adr/0002-new.md").write_text("# New\n")
        subprocess.run([*self.git, "add", "."], check=True, env=ENV)
        subprocess.run(
            [*self.git, "commit", "-q", "-m", "new adr"],
            check=True,
            env={
                **ENV,
                "GIT_COMMITTER_DATE": "2026-10-20T12:00:00Z",
                "GIT_AUTHOR_DATE": "2026-10-20T12:00:00Z",
            },
        )
        for name, content in (
            ("2026-10-15-feature.md", "# Feature\n"),
            ("feature-plain.md", "# Feature\n\nDate: 2026-10-15\n"),
            ("feature-bold.md", "# Feature\n\n**Date:** 2026-10-15\n"),
        ):
            with self.subTest(spec=name):
                spec = Path(self.repo) / name
                spec.write_text(content)
                focus = self.brief(str(spec), "--kind", "spec").split("# Focus", 1)[1]
                self.assertIn("ADRs added after 2026-10-15", focus)
                self.assertIn("- docs/adr/0002-new.md", focus)
                self.assertNotIn("0001-old.md", focus)

    def test_a_first_round_diff_should_only_load_rust_skill_when_risky_code_changes(self) -> None:
        prior = Path(self.repo) / "opus.md"
        prior.write_text("Verdict: changes needed\n")
        with mock.patch.object(diff_brief, "find_skill", return_value=prior):
            for label, path, text in (
                ("plain python", "scripts/tool.py", "def f(): pass\n"),
                ("plain rust", "crates/sisuc/src/a.rs", "fn a() {}\n"),
                (
                    "rust comment mentioning unsafe fix",
                    "crates/sisuc/src/b.rs",
                    '// Offers an unsafe fix.\nconst MSG: &str = "unsafe fix";\n',
                ),
                (
                    "trailing unsafe comment",
                    "crates/sisuc/src/c.rs",
                    "fn c() {} // the unsafe fix\n",
                ),
                (
                    "comment and string with Error",
                    "crates/sisuc/src/e_str.rs",
                    'const S: &str = "enum FakeError";\nfn f() {} // impl Error for Fake\n',
                ),
                (
                    "comment and string with extern C",
                    "crates/sisuc/src/f_str.rs",
                    'const S: &str = "extern \\"C\\"";\nfn f() {} // extern "C"\n',
                ),
                (
                    "pub(crate) item in lib.rs",
                    "crates/sisuc/src/lib.rs",
                    "pub(crate) fn internal() {}\n",
                ),
                (
                    "commented pub item in lib.rs",
                    "crates/sisuc/src/lib.rs",
                    "pub(crate) fn internal() {}\n// pub fn commented() {}\n",
                ),
                (
                    "pub fn outside lib.rs",
                    "crates/sisuc/src/other.rs",
                    "pub fn internal() {}\n",
                ),
            ):
                with self.subTest(label=label):
                    self.commit_file(path, text)
                    self.assertNotIn("judge the Rust idiom", self.brief("HEAD~1..HEAD"))

            for label, path, text in (
                ("unsafe block", "crates/sisuc/src/u.rs", "fn u() { unsafe {} }\n"),
                ("extern C", "crates/sisuc/src/f.rs", 'extern "C" fn f() {}\n'),
                (
                    "extern C-unwind",
                    "crates/sisuc/src/f_unwind.rs",
                    'extern "C-unwind" fn f() {}\n',
                ),
                ("runtime crate", "crates/runtime/src/r.rs", "pub fn r() {}\n"),
                ("non-ASCII runtime path", "crates/runtime/src/ä.rs", "pub fn a() {}\n"),
                ("Cargo manifest", "crates/sisuc/Cargo.toml", "[package]\n"),
                ("pub item in crate lib.rs", "crates/c1/src/lib.rs", "pub fn api() {}\n"),
                (
                    "block-commented pub in lib.rs",
                    "crates/c2/src/lib.rs",
                    "/* note */ pub fn api2() {}\n",
                ),
                (
                    "attribute-prefixed pub in lib.rs",
                    "crates/c3/src/lib.rs",
                    '#[cfg(feature = "fuzz")] pub fn f() {}\n',
                ),
                ("custom error enum", "crates/sisuc/src/e.rs", "pub enum ParseError { Bad }\n"),
                ("impl Error", "crates/sisuc/src/e2.rs", "impl Error for MyErr {}\n"),
                ("derive Error", "crates/sisuc/src/e3.rs", "#[derive(Debug, Error)]\nstruct X;\n"),
            ):
                with self.subTest(label=label):
                    self.commit_file(path, text)
                    self.assertIn("judge the Rust idiom", self.brief("HEAD~1..HEAD"))

    def test_an_edit_inside_an_existing_unsafe_block_should_load_the_rust_skill(self) -> None:
        prior = Path(self.repo) / "opus.md"
        prior.write_text("Verdict: changes needed\n")
        template = (
            "fn safe_before() {{\n"
            "    // the unsafe fix\n"
            "    let s = {safe};\n"
            "}}\n"
            "fn has_unsafe() {{\n"
            "    unsafe {{\n"
            '        let _ = ("}}", r#"}}"#, \'}}\', /* }} */);\n'
            "        let b = {inner};\n"
            "    }}\n"
            "}}\n"
        )
        self.commit_file("crates/sisuc/src/u_existing.rs", template.format(safe=1, inner=2))
        with mock.patch.object(diff_brief, "find_skill", return_value=prior):
            self.commit_file("crates/sisuc/src/u_existing.rs", template.format(safe=2, inner=2))
            self.assertNotIn("judge the Rust idiom", self.brief("HEAD~1..HEAD"))
            self.commit_file("crates/sisuc/src/u_existing.rs", template.format(safe=2, inner=3))
            self.assertIn("judge the Rust idiom", self.brief("HEAD~1..HEAD"))

    def test_file_unsafe_lines_and_space_path_should_handle_absent_and_existing_files(self) -> None:
        self.commit_file(
            "crates/sisuc/src/a b.rs",
            "fn safe() {\n    let s = 1;\n}\nfn has_unsafe() {\n    unsafe {\n        let x = 1;\n    }\n}\n",
        )
        with mock.patch.dict(os.environ, ENV, clear=True):
            self.assertEqual(
                diff_brief.file_unsafe_lines(self.repo, "HEAD", "crates/sisuc/src/absent.rs", {}),
                set(),
            )
            self.commit_file(
                "crates/sisuc/src/a b.rs",
                "fn safe() {\n    let s = 2;\n}\nfn has_unsafe() {\n    unsafe {\n        let x = 1;\n    }\n}\n",
            )
            self.assertFalse(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/a b.rs"]
                )
            )
            self.commit_file(
                "crates/sisuc/src/a b.rs",
                "fn safe() {\n    let s = 2;\n}\nfn has_unsafe() {\n    unsafe {\n        let x = 2;\n    }\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/a b.rs"]
                )
            )

    def test_unsafe_scope_detection_should_handle_deletions_signatures_and_error_bodies(
        self,
    ) -> None:
        with mock.patch.dict(os.environ, ENV, clear=True):
            self.commit_file(
                "crates/sisuc/src/del.rs",
                "fn f() {\n    unsafe {\n        let a = 1;\n        let b = 2;\n    }\n    let after = 3;\n}\n",
            )
            self.commit_file(
                "crates/sisuc/src/del.rs",
                "fn f() {\n    unsafe {\n        let a = 1;\n        let b = 2;\n    }\n}\n",
            )
            self.assertFalse(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/del.rs"]
                )
            )
            self.commit_file(
                "crates/sisuc/src/del.rs",
                "fn f() {\n    unsafe {\n        let a = 1;\n    }\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/del.rs"]
                )
            )

            self.commit_file(
                "crates/sisuc/src/sig.rs",
                "type Cb = Option<unsafe fn()>;\nfn safe_fn() {\n    let x = 1;\n}\n"
                "unsafe fn has_const_ret() -> [u8; { 1 + 1 }] {\n    let y = 1;\n    [0; 2]\n}\n"
                "unsafe fn plain_unsafe_fn() {\n    let z = 1;\n}\n",
            )
            self.commit_file(
                "crates/sisuc/src/sig.rs",
                "type Cb = Option<unsafe fn()>;\nfn safe_fn() {\n    let x = 2;\n}\n"
                "unsafe fn has_const_ret() -> [u8; { 1 + 1 }] {\n    let y = 1;\n    [0; 2]\n}\n"
                "unsafe fn plain_unsafe_fn() {\n    let z = 1;\n}\n",
            )
            self.assertFalse(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/sig.rs"]
                )
            )
            self.commit_file(
                "crates/sisuc/src/sig.rs",
                "type Cb = Option<unsafe fn()>;\nfn safe_fn() {\n    let x = 2;\n}\n"
                "unsafe fn has_const_ret() -> [u8; { 1 + 1 }] {\n    let y = 2;\n    [0; 2]\n}\n"
                "unsafe fn plain_unsafe_fn() {\n    let z = 1;\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/sig.rs"]
                )
            )
            self.commit_file(
                "crates/sisuc/src/sig.rs",
                "type Cb = Option<unsafe fn()>;\nfn safe_fn() {\n    let x = 2;\n}\n"
                "unsafe fn has_const_ret() -> [u8; { 1 + 1 }] {\n    let y = 2;\n    [0; 2]\n}\n"
                "unsafe fn plain_unsafe_fn() {\n    let z = 2;\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/sig.rs"]
                )
            )

            self.commit_file(
                "crates/sisuc/src/err.rs",
                "pub enum CheckError {\n    A,\n}\n"
                "impl std::error::Error for CheckError {\n    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {\n        None\n    }\n}\n"
                "fn helper() {\n    let h = 1;\n}\n",
            )
            self.commit_file(
                "crates/sisuc/src/err.rs",
                "pub enum CheckError {\n    A,\n    B(String),\n}\n"
                "impl std::error::Error for CheckError {\n    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {\n        None\n    }\n}\n"
                "fn helper() {\n    let h = 1;\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/err.rs"]
                )
            )
            self.commit_file(
                "crates/sisuc/src/err.rs",
                "pub enum CheckError {\n    A,\n    B(String),\n}\n"
                "impl std::error::Error for CheckError {\n    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {\n        None\n    }\n}\n"
                "fn helper() {\n    let h = 2;\n}\n",
            )
            self.assertFalse(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/err.rs"]
                )
            )
            self.commit_file(
                "crates/sisuc/src/err.rs",
                "pub enum CheckError {\n    A,\n    B(String),\n}\n"
                "impl std::error::Error for CheckError {\n    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {\n        todo!()\n    }\n}\n"
                "fn helper() {\n    let h = 2;\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/err.rs"]
                )
            )

    def test_whole_file_rust_scanner_should_cover_full_items_and_ignore_multiline_literals(
        self,
    ) -> None:
        with mock.patch.dict(os.environ, ENV, clear=True):
            self.commit_file(
                "crates/sisuc/src/lib.rs",
                "pub enum E {\n    A = 1,\n}\n",
            )
            self.commit_file(
                "crates/sisuc/src/lib.rs",
                "pub enum E {\n    A = 2,\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/lib.rs"]
                )
            )

            self.commit_file(
                "crates/sisuc/src/abi.rs",
                'extern "C" fn f(x: i32) -> i32 {\n    x + 1\n}\n',
            )
            self.commit_file(
                "crates/sisuc/src/abi.rs",
                'extern "C" fn f(x: i32) -> i32 {\n    x + 2\n}\n',
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/abi.rs"]
                )
            )

            self.commit_file(
                "crates/sisuc/src/usig.rs",
                "unsafe fn f(\n    a: [u8; 1],\n) -> i32 {\n    0\n}\n",
            )
            self.commit_file(
                "crates/sisuc/src/usig.rs",
                "unsafe fn f(\n    a: [u8; 2],\n) -> i32 {\n    0\n}\n",
            )
            self.assertTrue(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/usig.rs"]
                )
            )

            self.commit_file(
                "crates/sisuc/src/raw.rs",
                'const DOC: &str = r#"\n1 unsafe fix\n"#;\n',
            )
            self.commit_file(
                "crates/sisuc/src/raw.rs",
                'const DOC: &str = r#"\n2 unsafe fix\n"#;\n',
            )
            self.assertFalse(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/raw.rs"]
                )
            )

            self.commit_file(
                "crates/sisuc/src/blk.rs",
                "/*\n1 unsafe\n*/\nfn f() {}\n",
            )
            self.commit_file(
                "crates/sisuc/src/blk.rs",
                "/*\n2 unsafe\n*/\nfn f() {}\n",
            )
            self.assertFalse(
                diff_brief.needs_rust_best_practices(
                    self.repo, "HEAD~1", "HEAD", ["crates/sisuc/src/blk.rs"]
                )
            )

            deep = "fn d() {\n" + "unsafe {\n" * 400 + "let x = 1;\n" + "}\n" * 400 + "}\n"
            lines = diff_brief.unsafe_lines(deep)
            self.assertIn(2, lines)
            self.assertIn(402, lines)
            self.assertNotIn(1, lines)

    def test_rename_out_of_runtime_or_into_lib_rs_should_still_trigger_rust_skill(self) -> None:
        prior = Path(self.repo) / "opus.md"
        prior.write_text("Verdict: changes needed\n")
        self.commit_file("crates/runtime/src/t.rs", "fn helper() {}\n")
        subprocess.run(
            [*self.git, "mv", "crates/runtime/src/t.rs", "moved.rs"], check=True, env=ENV
        )
        subprocess.run([*self.git, "commit", "-q", "-m", "move runtime"], check=True, env=ENV)
        with mock.patch.object(diff_brief, "find_skill", return_value=prior):
            self.assertIn("judge the Rust idiom", self.brief("HEAD~1..HEAD"))

        self.commit_file("crates/moved/src/tmp.rs", "pub fn api() {}\n")
        subprocess.run(
            [*self.git, "mv", "crates/moved/src/tmp.rs", "crates/moved/src/lib.rs"],
            check=True,
            env=ENV,
        )
        subprocess.run([*self.git, "commit", "-q", "-m", "move to lib"], check=True, env=ENV)
        with mock.patch.object(diff_brief, "find_skill", return_value=prior):
            self.assertIn("judge the Rust idiom", self.brief("HEAD~1..HEAD"))

    def test_a_build_note_should_appear_in_focus(self) -> None:
        self.commit_file("scripts/tool.py", "x = 1\n")
        note = "Prepare built no sisu binary: no compiler files changed."
        text = self.brief("HEAD~1..HEAD", "--build-note", note)
        self.assertIn(note, text.split("# Focus", 1)[1])
        plan = Path(self.repo) / "plan.md"
        plan.write_text("# Plan\n")
        with self.assertRaises(SystemExit):
            self.brief(str(plan), "--kind", "plan", "--build-note", note)

    def test_a_diff_brief_should_use_absolute_script_paths_and_repo_flag(self) -> None:
        text = self.brief("HEAD~2..HEAD")
        repo_abs = Path(self.repo).resolve()
        self.assertIn(f"python3 {repo_abs}/scripts/diag_diff.py", text)
        self.assertIn(f"python3 {repo_abs}/scripts/golden_diff.py -C {repo_abs}", text)

    def test_a_diff_brief_should_filter_irrelevant_standards_sections(self) -> None:
        standards = (
            "# Coding standards\n\nIntro.\n\n"
            "## Reviewing\n\nReview rule.\n\n"
            "## Tests\n\nTest rule.\n\n"
            "## Specs and plans\n\n```gherkin\n## inside fence\n```\n\n"
            "## Staging work across tasks\n\nStage rule.\n\n"
            "## Code\n\nCode rule.\n\n"
            "## Python\n\nPython rule.\n\n"
            "## Performance\n\nPerf rule.\n\n"
            "## Diagnostics\n\nDiag rule.\n\n"
            "## Writing\n\nWriting rule.\n\n"
            "## Files the compiler writes\n\nCompiler file rule.\n"
        )
        self.commit_file("CODING_STANDARDS.md", standards)
        subprocess.run(
            [*self.git, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True, env=ENV
        )
        repo_abs = Path(self.repo).resolve()
        placeholder = (
            f"Omitted for this diff; run `git -C {repo_abs} show origin/main:CODING_STANDARDS.md` "
            "for the full text."
        )

        self.commit_file("scripts/a.py", "x = 1\n")
        self.brief("HEAD~1..HEAD")
        py_copy = (self.run_dir / "CODING_STANDARDS.md").read_text()
        for kept in (
            "Review rule.",
            "Test rule.",
            "## inside fence",
            "Code rule.",
            "Python rule.",
            "Writing rule.",
        ):
            self.assertIn(kept, py_copy)
        for omitted in ("Stage rule.", "Perf rule.", "Diag rule.", "Compiler file rule."):
            self.assertNotIn(omitted, py_copy)
        self.assertEqual(py_copy.count(placeholder), 4)

        self.commit_file("docs/guide.md", "doc\n")
        self.brief("HEAD~1..HEAD")
        doc_copy = (self.run_dir / "CODING_STANDARDS.md").read_text()
        self.assertNotIn("Python rule.", doc_copy)
        self.assertEqual(doc_copy.count(placeholder), 5)

        self.commit_file("crates/sisuc/src/a.rs", "fn a() {}\n")
        self.brief("HEAD~1..HEAD")
        rs_copy = (self.run_dir / "CODING_STANDARDS.md").read_text()
        for kept in ("Stage rule.", "Perf rule.", "Diag rule.", "Compiler file rule."):
            self.assertIn(kept, rs_copy)
        self.assertNotIn("Python rule.", rs_copy)
        self.assertEqual(rs_copy.count(placeholder), 1)

        for path in ("AGENTS.md", ".agents/skills/review-sisu/brief.md", "CODING_STANDARDS.md"):
            with self.subTest(path=path):
                self.commit_file(path, "updated\n")
                self.brief("HEAD~1..HEAD")
                self.assertEqual((self.run_dir / "CODING_STANDARDS.md").read_text(), standards)

        plan = Path(self.repo) / "plan.md"
        plan.write_text("# Plan\n")
        self.brief(str(plan), "--kind", "plan")
        self.assertEqual((self.run_dir / "CODING_STANDARDS.md").read_text(), standards)

    def test_find_skill_should_search_all_harness_roots_in_order(self) -> None:
        fake_home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, fake_home)
        installed_dir = fake_home / "plugin-cache/beautiful-rust"
        paths = [
            installed_dir / "skills/rust-best-practices/SKILL.md",
            fake_home / ".gemini/config/plugins/beautiful-rust/skills/rust-best-practices/SKILL.md",
            fake_home / ".gemini/config/skills/rust-best-practices/SKILL.md",
            fake_home / ".claude/skills/rust-best-practices/SKILL.md",
            fake_home / ".agents/skills/rust-best-practices/SKILL.md",
        ]
        plugins_json = fake_home / ".claude/plugins/installed_plugins.json"
        plugins_json.parent.mkdir(parents=True)
        plugins_json.write_text(
            json.dumps(
                {
                    "plugins": {
                        "beautiful-rust@beautiful-rust": [{"installPath": str(installed_dir)}]
                    }
                }
            )
        )
        with mock.patch.object(Path, "home", return_value=fake_home):
            self.assertIsNone(
                diff_brief.find_skill("rust-best-practices", "beautiful-rust@beautiful-rust")
            )
            for path in paths:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("skill\n")
                self.assertEqual(
                    diff_brief.find_skill("rust-best-practices", "beautiful-rust@beautiful-rust"),
                    path,
                )

    def test_plugin_skill_should_return_none_for_malformed_installed_plugins_shapes(self) -> None:
        fake_home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, fake_home)
        plugins_json = fake_home / ".claude/plugins/installed_plugins.json"
        plugins_json.parent.mkdir(parents=True)
        for raw_payload in (
            '{"plugins": []}',
            '{"plugins": {"k": null}}',
            '{"plugins": {"beautiful-rust@beautiful-rust": null}}',
            '{"plugins": {"beautiful-rust@beautiful-rust": ["bad"]}}',
            '{"plugins": {"beautiful-rust@beautiful-rust": [{"installPath": 123}]}}',
            "[]",
        ):
            with self.subTest(payload=raw_payload):
                plugins_json.write_text(raw_payload)
                with mock.patch.object(Path, "home", return_value=fake_home):
                    self.assertIsNone(
                        diff_brief.plugin_skill(
                            "rust-best-practices", "beautiful-rust@beautiful-rust"
                        )
                    )

    def test_a_missing_plan_should_fail_before_writing(self) -> None:
        with self.assertRaises(SystemExit):
            self.brief(str(Path(self.repo) / "no-plan.md"), "--kind", "plan")
        self.assertEqual(list(self.run_dir.iterdir()), [])

    def test_a_second_plan_round_should_name_the_previous_version(self) -> None:
        plan, prior = Path(self.repo) / "plan.md", Path(self.repo) / "sol.md"
        plan.write_text("# Plan v1\n")
        prior.write_text("Verdict: changes needed\n")
        run_dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, run_dir)
        args: list[str]
        for args in ([], ["--round", "2", "--prior", str(prior), "--rulings", str(prior)]):
            out = run_dir / ("brief-2.md" if args else "brief.md")
            with (
                mock.patch.dict(os.environ, ENV, clear=True),
                mock.patch.object(
                    sys,
                    "argv",
                    ["diff_brief.py", self.repo, str(plan), str(out), "--kind", "plan", *args],
                ),
                mock.patch("sys.stderr"),
                mock.patch("sys.stdout"),
            ):
                diff_brief.main()
            plan.write_text("# Plan v2\n")
        text = (run_dir / "brief-2.md").read_text()
        self.assertIn(f"- The previous version: {run_dir / 'target-1.md'}.", text)
        self.assertIn(f"The first brief, {run_dir / 'brief.md'}, names", " ".join(text.split()))
        self.assertEqual((run_dir / "target-2.md").read_text(), "# Plan v2\n")

    def test_a_second_plan_round_without_a_first_snapshot_should_drop_the_previous_version(
        self,
    ) -> None:
        plan = Path(self.repo) / "plan.md"
        plan.write_text("# Plan\n")
        text = self.brief(
            str(plan),
            "--kind",
            "plan",
            "--round",
            "2",
            "--prior",
            str(plan),
            "--rulings",
            str(plan),
        )
        self.assertNotIn("The previous version", text)

    def test_a_plan_brief_should_read_a_snapshot_and_drop_the_diff_lines(self) -> None:
        plan = Path(self.repo) / "plan.md"
        plan.write_text("# Plan\n")
        text = self.brief(str(plan), "--kind", "plan")
        snapshot = self.run_dir / "target-1.md"
        self.assertEqual(snapshot.read_text(), "# Plan\n")
        self.assertIn(f"Target: {snapshot}.", text)
        self.assertIn("# Check, for a plan", text)
        self.assertNotIn("# Check, for a diff", text)
        self.assertNotIn("For a diff,", text.split("# Values")[0])

    def test_a_second_round_should_keep_the_re_review_section(self) -> None:
        prior = Path(self.repo) / "sol.md"
        prior.write_text("Verdict: changes needed\n")
        text = self.brief(
            "HEAD~1..HEAD", "--round", "2", "--prior", str(prior), "--rulings", str(prior)
        )
        section = text.split("# Re-review", 1)[1].split("\n# ", 1)[0]
        self.assertIn("This is round 2.", section)
        self.assertNotIn("The previous version", section)

    def test_an_earlier_rounds_mutation_log_should_pass_in_a_later_round(self) -> None:
        prior = Path(self.repo) / "sol.md"
        prior.write_text("Verdict: changes needed\n")
        log = Path(self.repo) / "mutation.log"
        log.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.base})\n"
        )
        text = self.brief(
            "HEAD~1..HEAD",
            "--round",
            "2",
            "--prior",
            str(prior),
            "--rulings",
            str(prior),
            "--mutation-log",
            str(log),
        )
        self.assertIn(
            f"Mutation-test log: {log}, measured at {self.base[:8]}, before this round", text
        )

    def test_a_first_round_mutation_log_on_the_base_should_fail(self) -> None:
        log = Path(self.repo) / "mutation.log"
        log.write_text(
            f"mutation-test: PASS: 1 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.base})\n"
        )
        with self.assertRaises(SystemExit):
            self.brief("HEAD~1..HEAD", "--mutation-log", str(log))

    def test_a_second_round_without_rulings_should_fail(self) -> None:
        with self.assertRaises(SystemExit):
            self.brief("HEAD~1..HEAD", "--round", "2")


class RemovedTests(unittest.TestCase):
    """removed_tests and the Focus lists of a diff brief, on a repository whose head edits its tests."""

    @override
    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.git = ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*self.git[:3], "init", "-q"], check=True, env=ENV)
        self.write(
            {
                "src/tests.rs": 'fn kept() {}\n// old note\n(1, "row one"),\n(2, "row two"),\n}\n',
                "tests/gone.sisu": "fn main() {}\n",
                "tests/a.err": "error[E0032]\n",
                "src/lib.rs": "fn dropped() {}\n",
            }
        )
        self.base = self.commit("base")
        # Row two goes, row one moves below the brace, the note changes; none of the rest is in a test.
        self.write(
            {
                "src/tests.rs": 'fn kept() {}\n// new note\n}\n(1, "row one"),\n',
                "tests/a.err": "error[E0050]\n",
                "src/lib.rs": "",
            }
        )
        (self.repo / "tests/gone.sisu").unlink()
        self.head = self.commit("head")

    def write(self, files: dict[str, str]) -> None:
        for name, text in files.items():
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / name).write_text(text)

    def commit(self, message: str) -> str:
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", message], check=True, env=ENV)
        return subprocess.run(
            [*self.git[:3], "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=ENV,
        ).stdout.strip()

    def test_removed_tests_should_list_a_dropped_row_and_a_deleted_file_only(self) -> None:
        with mock.patch.dict(os.environ, ENV, clear=True):
            removed = diff_brief.removed_tests(self.repo, self.base, self.head)
        self.assertEqual(removed, ['src/tests.rs:4: (2, "row two"),', "tests/gone.sisu: deleted"])

    def test_removed_tests_should_read_a_byte_that_is_not_utf_8(self) -> None:
        # E0072.sisu and wc.in hold such bytes; the diff decoded strictly and stopped the brief.
        (self.repo / "tests/raw.in").write_bytes(b"\xff kept\n\xfe gone\n")
        base = self.commit("raw")
        (self.repo / "tests/raw.in").write_bytes(b"\xff kept\n")
        head = self.commit("raw edit")
        with mock.patch.dict(os.environ, ENV, clear=True):
            removed = diff_brief.removed_tests(self.repo, base, head)
        self.assertEqual(removed, ["tests/raw.in:2: \ufffd gone"])

    def test_removed_tests_should_keep_their_line_numbers_under_git_diff_opts(self) -> None:
        self.write({"tests/opts.in": "a\nb\nc\n"})
        base = self.commit("opts")
        self.write({"tests/opts.in": "a\nc\n"})
        head = self.commit("opts edit")
        with mock.patch.dict(os.environ, {**ENV, "GIT_DIFF_OPTS": "--unified=3"}, clear=True):
            removed = diff_brief.removed_tests(self.repo, base, head)
        self.assertEqual(removed, ["tests/opts.in:2: b"])

    def test_removed_tests_should_name_a_path_that_is_not_ascii_as_written(self) -> None:
        # git quotes such a path as "tests/\303\244.in" unless core.quotepath is off.
        self.write({"tests/ä.in": "kept\ngone\n", "crates/sisuc/tests/ä.rs": "fn t() {}\n"})
        base = self.commit("a umlaut")
        self.write({"tests/ä.in": "kept\n"})
        (self.repo / "crates/sisuc/tests/ä.rs").unlink()
        head = self.commit("a umlaut edit")
        with mock.patch.dict(os.environ, ENV, clear=True):
            removed = diff_brief.removed_tests(self.repo, base, head)
        self.assertEqual(removed, ["tests/ä.in:2: gone", "crates/sisuc/tests/ä.rs: deleted"])

    def test_removed_tests_should_strip_trailing_tab_on_paths_with_spaces(self) -> None:
        # git adds a trailing tab on `--- a/...` and `+++ b/...` headers when a path has a space.
        self.write({"scripts/test_with space.py": "# old comment\ndef test_a(): pass\n"})
        base = self.commit("space path")
        self.write({"scripts/test_with space.py": "def test_b(): pass\n"})
        head = self.commit("space path edit")
        with mock.patch.dict(os.environ, ENV, clear=True):
            removed = diff_brief.removed_tests(self.repo, base, head)
        self.assertEqual(removed, ["scripts/test_with space.py:2: def test_a(): pass"])

    def test_removed_tests_should_keep_base_path_on_rename_with_edits(self) -> None:
        kept = "\n".join(f"fn keep_{i}() {{}}" for i in range(6))
        self.write({"crates/sisuc/tests/old.rs": f"{kept}\nfn dropped() {{}}\n"})
        base = self.commit("before rename")
        (self.repo / "crates/sisuc/tests/old.rs").unlink()
        self.write({"crates/sisuc/tests/new.rs": f"{kept}\n"})
        head = self.commit("after rename")
        with mock.patch.dict(os.environ, ENV, clear=True):
            removed = diff_brief.removed_tests(self.repo, base, head)
        self.assertEqual(removed, ["crates/sisuc/tests/old.rs:7: fn dropped() {}"])

    def test_a_diff_brief_should_list_removed_tests_and_prebuilt_sisu(self) -> None:
        run_dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, run_dir)
        build = run_dir / "bin" / self.head / "sisu"
        build.parent.mkdir(parents=True)
        build.write_text("")
        out = run_dir / "brief.md"
        with (
            mock.patch.dict(os.environ, ENV, clear=True),
            mock.patch.object(
                sys, "argv", ["diff_brief.py", str(self.repo), "HEAD~1..HEAD", str(out)]
            ),
            mock.patch("sys.stderr"),
            mock.patch("sys.stdout"),
        ):
            diff_brief.main()
        focus = out.read_text().split("# Focus", 1)[1]
        self.assertIn('- src/tests.rs:4: (2, "row two"),\n- tests/gone.sisu: deleted', focus)
        self.assertIn(f"- {self.head[:8]} head: {build}", focus)

    def test_a_diff_brief_should_skip_a_build_folder_that_is_not_a_sha(self) -> None:
        run_dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, run_dir)
        for name in (self.head, "fix1"):
            build = run_dir / "bin" / name / "sisu"
            build.parent.mkdir(parents=True)
            build.write_text("")
        out = run_dir / "brief.md"
        with (
            mock.patch.dict(os.environ, ENV, clear=True),
            mock.patch.object(
                sys, "argv", ["diff_brief.py", str(self.repo), "HEAD~1..HEAD", str(out)]
            ),
            mock.patch("sys.stderr"),
            mock.patch("sys.stdout"),
        ):
            diff_brief.main()
        focus = out.read_text().split("# Focus", 1)[1]
        self.assertIn(f"- {self.head[:8]} head: {run_dir / 'bin' / self.head / 'sisu'}", focus)
        self.assertNotIn("fix1", focus)


class GitFailures(Repo):
    """A git command that fails stops the script, unless the failure is an answer."""

    @override
    def setUp(self) -> None:
        super().setUp()
        env = mock.patch.dict(os.environ, ENV, clear=True)
        env.start()
        self.addCleanup(env.stop)

    def test_a_failed_git_should_stop_with_its_error(self) -> None:
        with self.assertRaises(SystemExit) as stop:
            diff_brief.git(self.repo, "rev-list", "no-such-ref")
        self.assertIn("diff_brief: git rev-list no-such-ref: fatal:", str(stop.exception))

    def test_a_failed_diff_should_not_read_as_no_removed_tests(self) -> None:
        with self.assertRaises(SystemExit):
            diff_brief.removed_tests(self.repo, "no-such-ref", self.head)

    def test_a_patch_id_of_an_unknown_commit_should_stop_with_its_error(self) -> None:
        with self.assertRaises(SystemExit) as stop:
            diff_brief.patch_id(self.repo, "0" * 40)
        self.assertIn(f"diff_brief: git show {'0' * 40}:", str(stop.exception))

    def test_a_patch_id_of_an_empty_commit_should_be_empty(self) -> None:
        self.assertEqual(diff_brief.patch_id(self.repo, self.head), "")

    def test_a_ref_that_is_not_a_commit_should_read_as_no_commit(self) -> None:
        self.assertEqual(diff_brief.commit(self.repo, "no-such-ref"), "")
        self.assertEqual(diff_brief.commit(self.repo, "0" * 40), "")

    def test_a_commit_lookup_without_a_repository_should_stop_with_its_error(self) -> None:
        with (
            mock.patch.dict(os.environ, {"GIT_DIR": "/no-such-git-dir"}),
            self.assertRaises(SystemExit) as stop,
        ):
            diff_brief.commit(self.repo, "HEAD")
        self.assertIn("not a git repository", str(stop.exception))

    def test_is_ancestor_should_answer_for_two_commits(self) -> None:
        self.assertTrue(diff_brief.is_ancestor(self.repo, self.base, self.head))
        self.assertFalse(diff_brief.is_ancestor(self.repo, self.head, self.base))

    def test_is_ancestor_of_an_unknown_commit_should_stop_with_its_error(self) -> None:
        with self.assertRaises(SystemExit) as stop:
            diff_brief.is_ancestor(self.repo, "0" * 40, self.head)
        self.assertIn("diff_brief: git merge-base --is-ancestor", str(stop.exception))

    def test_a_log_on_an_unknown_commit_should_be_outside_the_range(self) -> None:
        log = Path(self.repo) / "mutation.log"
        log.write_text(f"mutation-test: PASS: 1 caught (HEAD {'0' * 40})\n")
        for earlier in (False, True):
            with self.subTest(earlier=earlier):
                why = diff_brief.log_mismatch(log, self.repo, self.base, "HEAD", earlier=earlier)
                assert why is not None
                self.assertIn(f"measured {'0' * 8}, which is not in", why)


if __name__ == "__main__":
    unittest.main()
