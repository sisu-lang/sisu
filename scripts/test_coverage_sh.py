"""Unit tests for coverage.sh: python3 -m unittest discover -s scripts -p 'test_*.py'.

Each test runs the script in a small repository with a fake `cargo` on PATH and a stub
coverage_report.py, so no instrumented run happens.
"""

import os
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import override

SCRIPT = Path(__file__).absolute().parent / "coverage.sh"
# A pre-commit hook runs these tests with GIT_DIR and its kin set to the outer repository.
# The tests set NEXTEST_PROFILE themselves, and RUSTC must come only from the script.
ENV = {
    k: v
    for k, v in os.environ.items()
    if not k.startswith("GIT_")
    and k not in {"NEXTEST_PROFILE", "RUSTC", "FILTER", "NO_CLEAN", "CARGO_TARGET_DIR"}
}
# The fake cargo does nothing, except that `nextest` writes its NEXTEST_PROFILE to PROFILE_LOG
# and runs the action that the test names in FAKE_ACTION: it edits the tracked file or it makes
# a commit.
FAKE_CARGO = """#!/usr/bin/env bash
printf '%s RUSTC=%s\\n' "$*" "${RUSTC-unset}" >>"$CARGO_LOG"
[[ $2 == nextest ]] || exit 0
printf '%s' "${NEXTEST_PROFILE-unset}" >"$PROFILE_LOG"
case ${FAKE_ACTION:-} in
  edit) echo changed >a.txt ;;
  commit) echo changed >a.txt && git -c user.name=t -c user.email=t@t commit -q -am during ;;
  profraw)
    mkdir -p "$SISU_COVERAGE_TARGET_DIR/debug"
    printf 'raw' >"$SISU_COVERAGE_TARGET_DIR/run-1.profraw"
    printf 'raw' >"$SISU_COVERAGE_TARGET_DIR/debug/run-2.profraw"
    printf 'merged' >"$SISU_COVERAGE_TARGET_DIR/sisu.profdata"
    ;;
esac
"""
# The fake rustc of the pinned toolchain: its target-libdir is next to a bin directory.
# The tests remove bin/llvm-cov to model a toolchain without the llvm-tools-preview component.
FAKE_RUSTC = """#!/usr/bin/env bash
if [[ $1 == -V ]]; then
  echo "${FAKE_RUSTC_VERSION:-rustc 1.90.0-nightly (test)}"
elif [[ $1 == --print && $2 == target-libdir ]]; then
  echo "${0%/bin/rustc}/lib"
else
  exit 1
fi
"""
# `rustup which --toolchain <pin> rustc` prints $FAKE_RUSTC when FAKE_NIGHTLY is not `missing`;
# it fails for any other name, so the script must ask for the pin in scripts/coverage-toolchain.
# A real rustup installs a missing toolchain unless RUSTUP_AUTO_INSTALL is 0; the fake fails then.
FAKE_RUSTUP = """#!/usr/bin/env bash
[[ ${FAKE_NIGHTLY:-installed} == missing ]] && exit 1
[[ $3 == "$(<scripts/coverage-toolchain)" ]] || { echo "fake rustup: wrong toolchain $3" >&2; exit 1; }
[[ ${RUSTUP_AUTO_INSTALL-} == 0 ]] || { echo "fake rustup: would install" >&2; exit 1; }
echo "$FAKE_RUSTC_PATH"
"""
STUB_REPORT = "print('Coverage: stub')\n"


class CoverageSh(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.repo)
        scripts = Path(self.repo, "scripts")
        scripts.mkdir()
        shutil.copy(SCRIPT, scripts)
        with (scripts / "coverage_report.py").open("w", encoding="utf-8") as f:
            f.write(STUB_REPORT)
        bin_dir = Path(self.repo, "bin")
        bin_dir.mkdir()
        cargo = bin_dir / "cargo"
        with cargo.open("w", encoding="utf-8") as f:
            f.write(FAKE_CARGO)
        cargo.chmod(cargo.stat().st_mode | stat.S_IXUSR)
        rustup = bin_dir / "rustup"
        with rustup.open("w", encoding="utf-8") as f:
            f.write(FAKE_RUSTUP)
        rustup.chmod(rustup.stat().st_mode | stat.S_IXUSR)
        shutil.copy(SCRIPT.with_name("coverage-toolchain"), scripts)
        self.cargo_log = bin_dir / "cargo.log"
        toolchain = Path(self.repo, "toolchain")
        (toolchain / "bin").mkdir(parents=True)
        (toolchain / "lib").mkdir()
        self.rustc = toolchain / "bin" / "rustc"
        self.rustc.write_text(FAKE_RUSTC, encoding="utf-8")
        self.rustc.chmod(self.rustc.stat().st_mode | stat.S_IXUSR)
        self.llvm_cov = toolchain / "bin" / "llvm-cov"
        self.llvm_cov.write_text("", encoding="utf-8")
        self.llvm_cov.chmod(self.llvm_cov.stat().st_mode | stat.S_IXUSR)
        # Ignored, as the real target/ is, so the write does not change the marker.
        self.profile_log = bin_dir / "profile"
        self.env = dict(
            ENV,
            PATH=f"{bin_dir}:{ENV['PATH']}",
            PROFILE_LOG=str(self.profile_log),
            CARGO_LOG=str(self.cargo_log),
            FAKE_RUSTC_PATH=str(self.rustc),
        )
        self.git = ["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*self.git[:3], "init", "-q"], check=True, env=ENV)
        self.write_tracked("base\n")
        Path(self.repo, ".gitignore").write_text("bin/\ntarget/\n", encoding="utf-8")
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", "base"], check=True, env=ENV)
        self.head = self.rev_parse()

    def write_tracked(self, text: str) -> None:
        with Path(self.repo, "a.txt").open("w", encoding="utf-8") as f:
            f.write(text)

    def rev_parse(self) -> str:
        return subprocess.run(
            [*self.git, "rev-parse", "HEAD"], capture_output=True, text=True, check=True, env=ENV
        ).stdout.strip()

    def measure(self, action: str = "", extra: dict[str, str] | None = None) -> str:
        return self.run_script(action, extra).stdout.splitlines()[0]

    def run_script(
        self, action: str = "", extra: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[str]:
        run = subprocess.run(
            ["bash", "scripts/coverage.sh", "HEAD"],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=dict(self.env, FAKE_ACTION=action, **(extra or {})),
            check=False,
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        # The marker line comes before the report, which CI copies from `Coverage:` on.
        self.assertEqual(run.stdout.splitlines()[1:], ["Coverage: stub"])
        return run

    def test_a_clean_tree_should_give_the_clean_marker(self) -> None:
        self.assertEqual(self.measure(), f"coverage: measured (HEAD {self.head})")

    def test_a_change_before_the_run_should_give_the_dirty_marker(self) -> None:
        self.write_tracked("changed\n")
        self.assertEqual(
            self.measure(), f"coverage: measured (HEAD {self.head} with uncommitted changes)"
        )

    def test_an_untracked_file_should_give_the_dirty_marker(self) -> None:
        Path(self.repo, "new.rs").write_text("", encoding="utf-8")
        self.assertEqual(
            self.measure(), f"coverage: measured (HEAD {self.head} with uncommitted changes)"
        )

    def test_a_change_during_the_run_should_give_the_dirty_marker(self) -> None:
        self.assertEqual(
            self.measure("edit"), f"coverage: measured (HEAD {self.head} with uncommitted changes)"
        )

    def test_a_commit_during_the_run_should_give_the_dirty_marker_with_the_first_head(self) -> None:
        marker = self.measure("commit")
        self.assertNotEqual(self.rev_parse(), self.head)
        self.assertEqual(marker, f"coverage: measured (HEAD {self.head} with uncommitted changes)")

    def test_an_unset_profile_should_run_the_ci_profile(self) -> None:
        self.measure()
        self.assertEqual(self.profile_log.read_text(encoding="utf-8"), "ci")

    def test_a_set_profile_should_run_that_profile(self) -> None:
        self.measure(extra={"NEXTEST_PROFILE": "default"})
        self.assertEqual(self.profile_log.read_text(encoding="utf-8"), "default")

    def test_an_installed_pinned_nightly_should_measure_branches_with_its_rustc(self) -> None:
        self.run_script()
        calls = self.cargo_log.read_text(encoding="utf-8").splitlines()
        for call in calls:
            self.assertTrue(call.endswith(f"RUSTC={self.rustc}"), call)
        measured = [c for c in calls if c.split()[1] in {"nextest", "report"}]
        self.assertEqual(len(measured), 3)  # one nextest run, two reports
        for call in measured:
            self.assertIn(" --branch", call)

    def test_nextest_should_silence_passing_per_test_lines(self) -> None:
        self.run_script()
        nextest = [
            c
            for c in self.cargo_log.read_text(encoding="utf-8").splitlines()
            if c.split()[1] == "nextest"
        ]
        self.assertEqual(len(nextest), 1)
        self.assertIn(" --status-level fail ", nextest[0])

    def assert_lines_only_with_warning(self, run: subprocess.CompletedProcess[str]) -> None:
        pin = Path(self.repo, "scripts", "coverage-toolchain").read_text(encoding="utf-8").strip()
        self.assertEqual(
            run.stderr.strip(),
            f"coverage: no branch coverage: run `rustup toolchain install {pin} "
            "--profile minimal --component llvm-tools-preview` to measure it",
        )
        for call in self.cargo_log.read_text(encoding="utf-8").splitlines():
            self.assertTrue(call.endswith("RUSTC=unset"), call)
            self.assertNotIn("--branch", call)

    def test_a_missing_pinned_nightly_should_warn_and_measure_lines_only(self) -> None:
        self.assert_lines_only_with_warning(self.run_script(extra={"FAKE_NIGHTLY": "missing"}))

    def test_a_pinned_nightly_without_llvm_tools_should_warn_and_measure_lines_only(self) -> None:
        self.llvm_cov.unlink()
        self.assert_lines_only_with_warning(self.run_script())

    def test_filter_and_no_clean_should_skip_measured_stamp(self) -> None:
        base_filter = "not (package(sisu-runtime) & test(=tests::print_panics_when_standard_output_cannot_be_duplicated))"
        run = self.run_script(extra={"FILTER": "package(sisuc)"})
        self.assertEqual(
            run.stdout.splitlines()[0], "coverage: partial (FILTER/NO_CLEAN; not for review)"
        )
        self.assertNotIn("coverage: measured", run.stdout)
        calls = self.cargo_log.read_text(encoding="utf-8").splitlines()
        self.assertTrue(any(c.startswith("llvm-cov clean ") for c in calls))
        nextest = next(c for c in calls if c.split()[1] == "nextest")
        self.assertIn(f"-E (package(sisuc)) & {base_filter}", nextest)

        for value in ("1", "yes"):
            self.cargo_log.unlink()
            run = self.run_script(extra={"NO_CLEAN": value})
            self.assertEqual(
                run.stdout.splitlines()[0], "coverage: partial (FILTER/NO_CLEAN; not for review)"
            )
            self.assertNotIn("coverage: measured", run.stdout)
            calls = self.cargo_log.read_text(encoding="utf-8").splitlines()
            self.assertFalse(any(c.startswith("llvm-cov clean ") for c in calls))
            nextest = next(c for c in calls if c.split()[1] == "nextest")
            self.assertIn(f"-E {base_filter}", nextest)

        self.cargo_log.unlink()
        run = self.run_script(extra={"FILTER": "test(foo)", "NO_CLEAN": "1"})
        self.assertEqual(
            run.stdout.splitlines()[0], "coverage: partial (FILTER/NO_CLEAN; not for review)"
        )
        self.assertNotIn("coverage: measured", run.stdout)
        calls = self.cargo_log.read_text(encoding="utf-8").splitlines()
        self.assertFalse(any(c.startswith("llvm-cov clean ") for c in calls))
        nextest = next(c for c in calls if c.split()[1] == "nextest")
        self.assertIn(f"-E (test(foo)) & {base_filter}", nextest)

    def run_raw(
        self, base: str, extra: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", "scripts/coverage.sh", base],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=dict(self.env, **(extra or {})),
            check=False,
        )

    def commit_file(self, name: str, text: str, message: str) -> str:
        Path(self.repo, name).write_text(text, encoding="utf-8")
        subprocess.run([*self.git, "add", name], check=True, env=ENV)
        subprocess.run([*self.git, "commit", "-q", "-m", message], check=True, env=ENV)
        return self.rev_parse()

    def test_coverage_should_fast_exit_when_no_rust_files_changed(self) -> None:
        # GIVEN a branch whose commits and edits touch only non-Rust files
        new_head = self.commit_file("a.txt", "docs\n", "non-rust")

        # WHEN run against the base commit with a clean tree THEN cargo does not run
        clean = self.run_raw(self.head)
        self.assertEqual(clean.returncode, 0, clean.stderr)
        self.assertFalse(self.cargo_log.exists())
        self.assertEqual(
            clean.stdout.splitlines(),
            [f"coverage: measured (HEAD {new_head})", "changed lines: none"],
        )

        # WHEN a non-Rust file is dirty THEN cargo does not run and marker is dirty
        self.write_tracked("dirty\n")
        dirty = self.run_raw(self.head)
        self.assertEqual(dirty.returncode, 0, dirty.stderr)
        self.assertFalse(self.cargo_log.exists())
        self.assertEqual(
            dirty.stdout.splitlines(),
            [
                f"coverage: measured (HEAD {new_head} with uncommitted changes)",
                "changed lines: none",
            ],
        )

        # WHEN NO_CLEAN is set THEN cargo does not run and marker is partial
        partial = self.run_raw(self.head, extra={"NO_CLEAN": "1"})
        self.assertEqual(partial.returncode, 0, partial.stderr)
        self.assertFalse(self.cargo_log.exists())
        self.assertEqual(
            partial.stdout.splitlines(),
            ["coverage: partial (FILTER/NO_CLEAN; not for review)", "changed lines: none"],
        )

    def test_coverage_should_not_fast_exit_on_head_or_rust_changes(self) -> None:
        # GIVEN a branch with a non-Rust commit on top of self.head
        self.commit_file("a.txt", "docs\n", "non-rust")

        # WHEN BASE is HEAD THEN cargo runs even without .rs changes
        head_run = self.run_script()
        self.assertEqual(head_run.returncode, 0, head_run.stderr)
        self.assertTrue(self.cargo_log.exists())

        # WHEN FILTER is set THEN cargo runs even without .rs changes
        self.cargo_log.unlink()
        filtered = self.run_raw(self.head, extra={"FILTER": "package(sisuc)"})
        self.assertEqual(filtered.returncode, 0, filtered.stderr)
        self.assertTrue(self.cargo_log.exists())

        # WHEN an untracked .rs file exists THEN cargo runs
        self.cargo_log.unlink()
        untracked_rs = Path(self.repo, "new.rs")
        untracked_rs.write_text("fn f() {}\n", encoding="utf-8")
        untracked_run = self.run_raw(self.head)
        self.assertEqual(untracked_run.returncode, 0, untracked_run.stderr)
        self.assertTrue(self.cargo_log.exists())

        # WHEN a tracked .rs file changed since base THEN cargo runs
        untracked_rs.unlink()
        self.commit_file("lib.rs", "pub fn f() {}\n", "add rust")
        self.cargo_log.unlink()
        tracked_run = self.run_raw(self.head)
        self.assertEqual(tracked_run.returncode, 0, tracked_run.stderr)
        self.assertTrue(self.cargo_log.exists())

    def test_coverage_and_build_runtime_should_honor_cargo_target_dir(self) -> None:
        scripts = Path(self.repo, "scripts")
        shutil.copy(SCRIPT.with_name("build-runtime.sh"), scripts)
        report_log = Path(self.repo, "bin", "report.args")
        (scripts / "coverage_report.py").write_text(
            "import pathlib, sys\n"
            f"pathlib.Path({str(report_log)!r}).write_text('\\n'.join(sys.argv[1:]) + '\\n')\n"
            "print('Coverage: stub')\n",
            encoding="utf-8",
        )
        cargo_env_log = Path(self.repo, "bin", "cargo.env")
        cargo = Path(self.repo, "bin", "cargo")
        cargo.write_text(
            "#!/usr/bin/env bash\n"
            "set -euo pipefail\n"
            f"printf '%s|%s\\n' \"$*\" \"${{SISU_COVERAGE_TARGET_DIR-unset}}\" >>'{cargo_env_log}'\n"
            "target=''\n"
            'args=("$@")\n'
            "for ((i = 0; i < ${#args[@]}; i++)); do\n"
            "  [[ ${args[i]} == --target-dir ]] && target=${args[i + 1]}\n"
            "done\n"
            "if [[ -n $target ]]; then\n"
            '  mkdir -p "$target/debug"\n'
            "  printf 'm' >\"$target/debug/libsisu_runtime_mimalloc.a\"\n"
            "  printf 's' >\"$target/debug/libsisu_runtime_system.a\"\n"
            "fi\n",
            encoding="utf-8",
        )
        cargo.chmod(cargo.stat().st_mode | stat.S_IXUSR)

        repo_path = Path(self.repo).resolve()
        abs_target = repo_path / "abs-target"
        for raw_target, resolved in (
            ("rel-target", repo_path / "rel-target"),
            (str(abs_target), abs_target),
        ):
            with self.subTest(target=raw_target):
                if cargo_env_log.exists():
                    cargo_env_log.unlink()
                run = self.run_script(extra={"CARGO_TARGET_DIR": raw_target})
                expected_out = resolved / "llvm-cov"
                expected_cov_target = resolved / "llvm-cov-target"
                self.assertEqual(
                    report_log.read_text(encoding="utf-8").splitlines(),
                    [
                        str(expected_out / "coverage.json"),
                        str(expected_out / "lcov.info"),
                        str(expected_out / "changes.diff"),
                    ],
                )
                logged = cargo_env_log.read_text(encoding="utf-8").splitlines()
                self.assertTrue(
                    all(line.endswith(f"|{expected_cov_target}") for line in logged),
                    logged,
                )
                self.assertEqual(run.returncode, 0, run.stderr)

                # Verify build-runtime.sh builds into $resolved/llvm-cov-runtime and copies out.
                cargo_env_log.unlink()
                (expected_cov_target / "debug").mkdir(parents=True, exist_ok=True)
                br = subprocess.run(
                    ["bash", "scripts/build-runtime.sh"],
                    cwd=self.repo,
                    capture_output=True,
                    text=True,
                    env=dict(
                        self.env,
                        CARGO_TARGET_DIR=raw_target,
                        SISU_COVERAGE_TARGET_DIR=str(expected_cov_target),
                    ),
                    check=False,
                )
                self.assertEqual(br.returncode, 0, br.stderr)
                expected_rt = resolved / "llvm-cov-runtime"
                br_log = cargo_env_log.read_text(encoding="utf-8")
                self.assertIn(f"--target-dir {expected_rt}", br_log)
                self.assertEqual(
                    (expected_cov_target / "debug" / "libsisu_runtime_mimalloc.a").read_text(
                        encoding="utf-8"
                    ),
                    "m",
                )
                self.assertEqual(
                    (expected_cov_target / "debug" / "libsisu_runtime_system.a").read_text(
                        encoding="utf-8"
                    ),
                    "s",
                )

    def test_coverage_should_stamp_and_invalidate_target_dir_only_when_inputs_change(self) -> None:
        target_dir = Path(self.repo, "target/llvm-cov-target")
        stamp_file = target_dir / ".stamp"
        sentinel = target_dir / "keep.txt"

        self.run_script()
        self.assertTrue(stamp_file.is_file())
        stamp1 = stamp_file.read_text(encoding="utf-8").strip()
        self.assertEqual(len(stamp1), 64)

        # Same inputs preserve cached files inside llvm-cov-target.
        sentinel.write_text("cached\n", encoding="utf-8")
        self.run_script()
        self.assertTrue(sentinel.is_file())
        self.assertEqual(stamp_file.read_text(encoding="utf-8").strip(), stamp1)

        # Changing Cargo.lock wipes stale files and refreshes .stamp.
        Path(self.repo, "Cargo.lock").write_text("version = 4\n", encoding="utf-8")
        self.run_script()
        self.assertFalse(sentinel.exists())
        stamp2 = stamp_file.read_text(encoding="utf-8").strip()
        self.assertNotEqual(stamp2, stamp1)

        # Changing scripts/coverage-toolchain wipes stale files and refreshes .stamp.
        sentinel.write_text("cached\n", encoding="utf-8")
        Path(self.repo, "scripts/coverage-toolchain").write_text(
            "nightly-2026-12-27\n", encoding="utf-8"
        )
        self.run_script()
        self.assertFalse(sentinel.exists())
        stamp3 = stamp_file.read_text(encoding="utf-8").strip()
        self.assertNotEqual(stamp3, stamp2)

        # Changing FAKE_RUSTC_VERSION wipes stale files and refreshes .stamp.
        sentinel.write_text("cached\n", encoding="utf-8")
        self.run_script(extra={"FAKE_RUSTC_VERSION": "rustc 1.91.0-nightly (new)"})
        self.assertFalse(sentinel.exists())
        stamp4 = stamp_file.read_text(encoding="utf-8").strip()
        self.assertNotEqual(stamp4, stamp3)

    def test_no_clean_should_preserve_stale_target_dir_and_stamp(self) -> None:
        target_dir = Path(self.repo, "target/llvm-cov-target")
        target_dir.mkdir(parents=True)
        stamp_file = target_dir / ".stamp"
        sentinel = target_dir / "keep.txt"
        stamp_file.write_text("stale-stamp\n", encoding="utf-8")
        sentinel.write_text("stale-data\n", encoding="utf-8")

        self.run_script(extra={"NO_CLEAN": "1"})
        self.assertEqual(sentinel.read_text(encoding="utf-8"), "stale-data\n")
        self.assertEqual(stamp_file.read_text(encoding="utf-8"), "stale-stamp\n")

    def test_coverage_should_delete_profraw_files_after_report(self) -> None:
        # GIVEN instrumented test runs that write `.profraw` and `.profdata` files
        target_dir = Path(self.repo, "target/llvm-cov-target")

        # WHEN coverage.sh runs without NO_CLEAN
        self.run_script("profraw")

        # THEN `.profraw` files are removed after report, while `.profdata` and `.stamp` stay
        self.assertFalse((target_dir / "run-1.profraw").exists())
        self.assertFalse((target_dir / "debug" / "run-2.profraw").exists())
        self.assertTrue((target_dir / "sisu.profdata").is_file())
        self.assertTrue((target_dir / ".stamp").is_file())

    def test_no_clean_should_keep_profraw_files_after_report(self) -> None:
        # GIVEN an instrumented test run that writes `.profraw` files
        target_dir = Path(self.repo, "target/llvm-cov-target")

        # WHEN coverage.sh runs with NO_CLEAN=1
        self.run_script("profraw", extra={"NO_CLEAN": "1"})

        # THEN `.profraw` files stay so incremental filtered runs can accumulate them
        self.assertTrue((target_dir / "run-1.profraw").is_file())
        self.assertTrue((target_dir / "debug" / "run-2.profraw").is_file())

    def test_dirty_tree_should_warn_on_stderr_and_keep_stdout_and_exit_zero(self) -> None:
        # GIVEN a tracked file with uncommitted edits
        self.write_tracked("changed\n")

        # WHEN coverage.sh runs
        run = self.run_script()

        # THEN stderr warns, stdout keeps the dirty marker, and exit code is 0
        self.assertIn(
            "coverage: warning: working tree has uncommitted changes; "
            "review logs require a clean tree",
            run.stderr,
        )
        self.assertEqual(
            run.stdout.splitlines(),
            [f"coverage: measured (HEAD {self.head} with uncommitted changes)", "Coverage: stub"],
        )

    def test_profraw_cleanup_should_skip_unreadable_tmp_dirs(self) -> None:
        # GIVEN an initialized target dir with a mode 0o300 directory under tmp/
        self.run_script()
        target_dir = Path(self.repo, "target/llvm-cov-target")
        locked = target_dir / "tmp" / "locked"
        locked.mkdir(parents=True)
        locked.chmod(0o300)
        self.addCleanup(locked.chmod, 0o700)

        # WHEN coverage.sh deletes `.profraw` files after the report
        self.run_script("profraw")

        # THEN cleanup succeeds and deletes `.profraw` files outside tmp/
        self.assertFalse((target_dir / "run-1.profraw").exists())
        self.assertFalse((target_dir / "debug" / "run-2.profraw").exists())
        self.assertTrue((target_dir / "sisu.profdata").is_file())


if __name__ == "__main__":
    unittest.main()
