"""Text tests for the Test job and scope filter of the CI workflow.

Run them with `python3 -m unittest discover -s scripts -p 'test_*.py'`. They reuse the
indentation parser of test_nightly_workflow.py and use no YAML library.
"""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import ci_needs_test as cnt
import git_fixture
from test_nightly_workflow import GATE, ROOT, flow_list, job_map, jobs, part, run_lines, steps

CI = ROOT / ".github" / "workflows" / "ci.yml"
SCRIPT = Path(__file__).resolve().parent / "ci_needs_test.py"


class CiTestJobTests(unittest.TestCase):
    def job(self, name: str) -> list[str]:
        found = jobs(self, CI)
        if name not in found:
            self.fail(f"no {name} job in {CI}")
        return found[name]

    def test_changes_job_should_gate_test_on_pull_requests_only(self) -> None:
        changes = self.job("changes")
        keys = job_map(changes)
        self.assertEqual(
            keys.get("outputs", {}).get("run-tests"), "${{ steps.scope.outputs.run-tests }}"
        )
        job_timeout = int(str(keys.get("timeout-minutes", "0")))
        self.assertGreater(job_timeout, 0)
        change_steps = steps(changes)
        self.assertEqual(len(change_steps), 2)
        self.assertEqual(change_steps[0].get("if"), "github.event_name == 'pull_request'")
        self.assertEqual(part(change_steps[0], "with").get("fetch-depth"), "0")
        scope = change_steps[1]
        self.assertEqual(scope.get("id"), "scope")
        scope_env = part(scope, "env")
        self.assertEqual(scope_env.get("EVENT_NAME"), "${{ github.event_name }}")
        self.assertEqual(scope_env.get("BASE_REF"), "${{ github.base_ref }}")
        step_timeout = int(str(scope.get("timeout-minutes", "0")))
        self.assertGreater(step_timeout, 0)
        self.assertLess(step_timeout, job_timeout)
        scope_lines = run_lines(scope)
        self.assertIn(
            'run_tests=$(python3 scripts/ci_needs_test.py "origin/$BASE_REF" HEAD)',
            scope_lines,
        )
        script = "\n".join(scope_lines)
        with tempfile.TemporaryDirectory() as tmp:
            for event in ("push", "workflow_dispatch"):
                out_file = Path(tmp, f"{event}.out")
                out_file.write_text("", encoding="utf-8")
                run = subprocess.run(
                    ["bash", "-c", script],
                    capture_output=True,
                    text=True,
                    env={
                        **git_fixture.env(),
                        "EVENT_NAME": event,
                        "BASE_REF": "",
                        "GITHUB_OUTPUT": str(out_file),
                    },
                    check=False,
                )
                self.assertEqual((run.returncode, run.stderr), (0, ""), event)
                self.assertEqual(
                    out_file.read_text(encoding="utf-8").splitlines(),
                    ["run-tests=true"],
                    event,
                )
        with git_fixture.repo(
            {
                "scripts/ci_needs_test.py": SCRIPT.read_text(encoding="utf-8"),
                "crates/sisuc/src/a.rs": "fn a() {}\n",
                "docs/note.md": "a\n",
            }
        ) as repo:
            base = git_fixture.git(repo, "rev-parse", "HEAD").strip()
            git_fixture.git(repo, "update-ref", "refs/remotes/origin/main", base)
            git_fixture.write(repo, "docs/note.md", "b\n")
            git_fixture.git(repo, "add", "docs/note.md")
            git_fixture.git(
                repo,
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "docs",
            )
            with tempfile.TemporaryDirectory() as out_dir:
                docs_out = Path(out_dir, "docs.out")
                docs_out.write_text("", encoding="utf-8")
                docs_run = subprocess.run(
                    ["bash", "-c", script],
                    cwd=repo,
                    capture_output=True,
                    text=True,
                    env={
                        **git_fixture.env(),
                        "EVENT_NAME": "pull_request",
                        "BASE_REF": "main",
                        "GITHUB_OUTPUT": str(docs_out),
                    },
                    check=False,
                )
                self.assertEqual((docs_run.returncode, docs_run.stderr), (0, ""))
                self.assertEqual(
                    docs_out.read_text(encoding="utf-8").splitlines(), ["run-tests=false"]
                )

                git_fixture.git(repo, "mv", "crates/sisuc/src/a.rs", "docs/moved.md")
                git_fixture.git(
                    repo,
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "move rust",
                )
                rust_out = Path(out_dir, "rust.out")
                rust_out.write_text("", encoding="utf-8")
                rust_run = subprocess.run(
                    ["bash", "-c", script],
                    cwd=repo,
                    capture_output=True,
                    text=True,
                    env={
                        **git_fixture.env(),
                        "EVENT_NAME": "pull_request",
                        "BASE_REF": "main",
                        "GITHUB_OUTPUT": str(rust_out),
                    },
                    check=False,
                )
                self.assertEqual((rust_run.returncode, rust_run.stderr), (0, ""))
                self.assertEqual(
                    rust_out.read_text(encoding="utf-8").splitlines(), ["run-tests=true"]
                )
        test_keys = job_map(self.job("test"))
        self.assertEqual(test_keys.get("needs"), "changes")
        self.assertEqual(test_keys.get("if"), "needs.changes.outputs.run-tests == 'true'")

    def test_the_parts_should_cover_each_slice_once(self) -> None:
        job = self.job("test")
        strategy = job_map(job).get("strategy", {})
        parts = flow_list(str(strategy.get("matrix", {}).get("part", "")))
        self.assertEqual(strategy.get("fail-fast"), "false")
        self.assertEqual(parts, [str(n) for n in range(1, len(parts) + 1)])
        self.assertGreater(len(parts), 1)
        partitions = [
            line for step in steps(job) for line in run_lines(step) if "--partition" in line
        ]
        self.assertEqual(len(partitions), 1)
        self.assertIn(f"--partition slice:${{{{ matrix.part }}}}/{len(parts)}", partitions[0])

    def test_the_test_check_should_fail_unless_every_part_passes_or_scope_skips_it(self) -> None:
        job = self.job("test-result")
        keys = job_map(job)
        self.assertEqual(keys.get("name"), "Test")
        self.assertEqual(flow_list(str(keys.get("needs", ""))), ["changes", "test"])
        self.assertEqual(keys.get("if"), "always()")
        result_steps = steps(job)
        self.assertEqual(len(result_steps), 1)
        step = result_steps[0]
        env = part(step, "env")
        self.assertEqual(env.get("CHANGES_RESULT"), "${{ needs.changes.result }}")
        self.assertEqual(env.get("RUN_TESTS"), "${{ needs.changes.outputs.run-tests }}")
        self.assertEqual(env.get("TEST_RESULT"), "${{ needs.test.result }}")
        self.assertNotIn("if", step)
        self.assertEqual(
            run_lines(step),
            [
                'test "$CHANGES_RESULT" = success',
                'if [ "$RUN_TESTS" = false ]; then',
                '  test "$TEST_RESULT" = skipped',
                "else",
                '  test "$TEST_RESULT" = success',
                "fi",
            ],
        )
        self.assertIsNone(GATE.search("\n".join(job)))

    def test_whole_list_checks_should_run_in_part_one_only(self) -> None:
        ran = "(success() || failure()) && steps.nextest.outcome"
        expected = {
            "scripts/test_names.py": f"{ran} != 'skipped' && github.event_name == 'pull_request'"
            " && matrix.part == 1",
            "scripts/nextest_filters.py": f"{ran} == 'success' && matrix.part == 1",
        }
        for script, condition in expected.items():
            found = [
                step
                for step in steps(self.job("test"))
                if any(script in line for line in run_lines(step))
            ]
            self.assertEqual(len(found), 1, script)
            self.assertEqual(found[0].get("if"), condition, script)

    def test_the_report_upload_should_run_with_the_report_steps_and_never_fail_the_job(
        self,
    ) -> None:
        job = steps(self.job("test"))
        upload = [s for s in job if str(s.get("uses", "")).startswith("actions/upload-artifact@")]
        slow = [s for s in job if any("scripts/slow_tests.py" in line for line in run_lines(s))]
        self.assertEqual((len(upload), len(slow)), (1, 1))
        self.assertEqual(upload[0].get("if"), slow[0].get("if"))
        self.assertEqual(upload[0].get("continue-on-error"), "true")

    def test_memory_and_platform_jobs_should_narrow_their_test_scope(self) -> None:
        memory_runs = [
            line
            for step in steps(self.job("memory-safety"))
            for line in run_lines(step)
            if "--profile memory" in line
        ]
        self.assertEqual(
            memory_runs,
            ["cargo nextest run -p sisuc --test cases --locked --profile memory"],
        )
        expected_platform = (
            "cargo nextest run --workspace --locked --profile ci"
            " --ignore-default-filter -E 'not binary(form_matrix)'"
        )
        for job_name in ("test-arm64", "test-macos"):
            runs = [
                line
                for step in steps(self.job(job_name))
                for line in run_lines(step)
                if "cargo nextest run" in line
            ]
            self.assertEqual(runs, [expected_platform], job_name)


class CiNeedsTestTests(unittest.TestCase):
    def test_pure_tooling_and_non_tested_doc_paths_should_skip_tests(self) -> None:
        skip_paths = [
            "AGENTS.md",
            "CODING_STANDARDS.md",
            "README.md",
            "Makefile",
            "prek.toml",
            ".agents/skills/review-sisu/SKILL.md",
            ".claude/skills/review-sisu",
            ".github/workflows/nightly-build.yml",
            ".github/actions/download-artifacts/action.yml",
            "docs/development.md",
            "docs/adr/0001-start.md",
            "scripts/watch_pr.py",
            "scripts/test_ci_workflow.py",
        ]
        for path in skip_paths:
            self.assertFalse(cnt.needs_test([path]), path)

    def test_compiler_test_read_doc_and_unknown_paths_should_run_tests(self) -> None:
        must_run = [
            "crates/sisuc/src/lib.rs",
            "crates/architecture/tests/architecture.rs",
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            ".config/nextest.toml",
            "bench/fib/main.sisu",
            "selfhost/lexer.sisu",
            "site/programs/run/hello.sisu",
            "fuzz/known_cascades.txt",
            "docs/register.md",
            "docs/diagnostics/E0001.md",
            "docs/reference/structs.md",
            "docs/test.rs",
            ".github/workflows/ci.yml",
            ".github/actions/install-llvm/action.yml",
            "scripts/build-runtime.sh",
            "scripts/changed_tests.py",
            "scripts/ci_needs_test.py",
            "scripts/install-llvm.sh",
            "scripts/nextest_filters.py",
            "scripts/slow_tests.py",
            "scripts/test_health.py",
            "scripts/test_names.py",
            "scripts/test_names_baseline.txt",
            "unknown/new_file.txt",
        ]
        for path in must_run:
            self.assertTrue(cnt.needs_test(["README.md", path]), path)
        self.assertTrue(cnt.needs_test([]))

    def test_cli_should_classify_git_diffs_including_renames_and_special_paths(self) -> None:
        with git_fixture.repo(
            {
                "README.md": "hi\n",
                "crates/sisuc/src/a.rs": "fn a() {}\n",
                "docs/with space.md": "a\n",
            }
        ) as tmp:
            base = git_fixture.git(tmp, "rev-parse", "HEAD").strip()
            git_fixture.write(tmp, "docs/with space.md", "b\n")
            git_fixture.write(tmp, "docs/café.md", "c\n")
            git_fixture.git(tmp, "add", ".")
            git_fixture.git(
                tmp,
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "docs",
            )
            docs_only = subprocess.run(
                [sys.executable, str(SCRIPT), "-C", tmp, base, "HEAD"],
                capture_output=True,
                text=True,
                env=git_fixture.env(),
                check=False,
            )
            self.assertEqual((docs_only.returncode, docs_only.stdout.strip()), (0, "false"))

            # Moving a Rust file into docs/ must still trigger tests via --no-renames.
            git_fixture.git(tmp, "mv", "crates/sisuc/src/a.rs", "docs/moved.md")
            git_fixture.git(
                tmp,
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "rename",
            )
            renamed = subprocess.run(
                [sys.executable, str(SCRIPT), "-C", tmp, base, "HEAD"],
                capture_output=True,
                text=True,
                env=git_fixture.env(),
                check=False,
            )
            self.assertEqual((renamed.returncode, renamed.stdout.strip()), (0, "true"))


if __name__ == "__main__":
    unittest.main()
