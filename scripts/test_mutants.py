"""Unit tests for mutants.sh: python3 -m unittest discover -s scripts -p 'test_*.py'.

Each test runs the script in a small repository with a fake `cargo` on PATH, so no mutant runs.
"""

import fcntl
import glob
import os
import re
import shutil
import stat
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from typing import ClassVar, override

SCRIPT = Path(__file__).absolute().parent / "mutants.sh"
# A pre-commit hook runs these tests with GIT_DIR and its kin set to the outer repository.
# A caller's LOG, CARGO_MUTANTS_JOBS, NEXTEST_TEST_THREADS and MUTANTS_PASS2_TIMEOUT would change
# what the script does.
ENV = {
    k: v
    for k, v in os.environ.items()
    if not k.startswith("GIT_")
    and k
    not in (
        "LOG",
        "CARGO_MUTANTS_JOBS",
        "NEXTEST_TEST_THREADS",
        "NEXTEST_PROFILE",
        "MUTANTS_PASS2_TIMEOUT",
        "MUTANTS_PASS2",
        "MUTANTS_PASS1_ONLY",
    )
}
# The fake cargo mutants records its jobs, niceness and arguments, and whether an old mutants.out
# was there. A run without an anchored `--re` argument is the first pass: it records `args`. A run
# with one is a group of the second pass: it records its arguments in `args2` (`args_lib` for a run with --lib), and
# one to a line in `lines2` (`lines_lib`). Unless FAKE_WRITE is 0, it writes a new
# mutants.out with the result files that the test names in FAKE_CAUGHT, FAKE_UNVIABLE, FAKE_MISSED
# and FAKE_TIMEOUT; FAKE_MISSED_NAMES and FAKE_TIMEOUT_NAMES, lines of mutant names, replace the
# generated names of the first pass. It exits with FAKE_EXIT. The whole-suite group takes
# FAKE_PASS2_CAUGHT (0 by default), and FAKE_PASS2_MISSED, FAKE_PASS2_TIMEOUT and FAKE_PASS2_EXIT,
# each the first pass's value by default. The lib-only group takes FAKE_LIB_CAUGHT, FAKE_LIB_MISSED,
# FAKE_LIB_TIMEOUT and FAKE_LIB_EXIT, each the whole-suite group's value by default. A group run
# also writes FAKE_OUTSIDE_CAUGHT and FAKE_OUTSIDE_MISSED names that no --re gave, as cargo mutants
# does for its "delete field" mutants.
# FAKE_COMMIT_IN_PASS1=1 makes the first pass commit a new Rust file, as a person can do in the
# worktree during a run. FAKE_EDIT_IN_PASS1=1 edits a.rs without a commit, FAKE_NOTES_IN_PASS1=1
# commits a new notes.md, and FAKE_EDIT_IN_LIB=1 edits a.rs in the lib-only group of pass 2.
# FAKE_GROUP_WRITE=0 makes a group run write nothing. A run with --list prints FAKE_LIST mutants (0 by default), records nothing and exits with FAKE_EXIT.
# The sleep keeps lock.json strictly newer than the script's start mark.
FAKE_CARGO = r"""#!/usr/bin/env bash
if [[ " $* " == *" --list "* ]]; then
  for ((i = 0; i < ${FAKE_LIST:-0}; i++)); do echo "mutant $i"; done
  exit "${FAKE_EXIT:-0}"
fi
echo "$CARGO_MUTANTS_JOBS $(nice) $NEXTEST_TEST_THREADS $NEXTEST_PROFILE" >seen
prefix=FAKE
if [[ " $* " == *" ^"* ]]; then
  name=args2
  prefix=FAKE_PASS2
  FAKE_PASS2_CAUGHT=${FAKE_PASS2_CAUGHT:-0}
  FAKE_PASS2_UNVIABLE=0
  FAKE_PASS2_MISSED=${FAKE_PASS2_MISSED:-${FAKE_MISSED:-0}}
  FAKE_PASS2_TIMEOUT=${FAKE_PASS2_TIMEOUT:-${FAKE_TIMEOUT:-0}}
  FAKE_PASS2_EXIT=${FAKE_PASS2_EXIT:-${FAKE_EXIT:-0}}
  if [[ " $* " == *" --lib "* ]]; then
    name=args_lib
    prefix=FAKE_LIB
    FAKE_LIB_CAUGHT=${FAKE_LIB_CAUGHT:-$FAKE_PASS2_CAUGHT}
    FAKE_LIB_UNVIABLE=0
    FAKE_LIB_MISSED=${FAKE_LIB_MISSED:-$FAKE_PASS2_MISSED}
    FAKE_LIB_TIMEOUT=${FAKE_LIB_TIMEOUT:-$FAKE_PASS2_TIMEOUT}
    FAKE_LIB_EXIT=${FAKE_LIB_EXIT:-$FAKE_PASS2_EXIT}
  fi
  echo "$*" >$name
  printf '%s\n' "$@" >lines${name#args}
  cp target/mutation-test.status status${name#args}
else
  echo "$*" >args
  if [[ -n ${FAKE_COMMIT_IN_PASS1:-} ]]; then
    echo "fn extra() {}" >b.rs
    git add b.rs
    git -c user.name=t -c user.email=t@t commit -q -m during
  fi
  [[ -z ${FAKE_EDIT_IN_PASS1:-} ]] || echo "// edit" >>a.rs
  if [[ -n ${FAKE_NOTES_IN_PASS1:-} ]]; then
    echo notes >notes.md
    git add notes.md
    git -c user.name=t -c user.email=t@t commit -q -m notes
  fi
fi
[[ $name != args_lib || -z ${FAKE_EDIT_IN_LIB:-} ]] || echo "// edit" >>a.rs
exit_var=${prefix}_EXIT
[[ -e mutants.out/missed.txt ]] && touch saw_old_out
sleep 0.05
write=${FAKE_WRITE:-1}
[[ $prefix == FAKE ]] || write=${FAKE_GROUP_WRITE:-1}
[[ $write == 0 ]] && exit "${!exit_var:-0}"
rm -rf mutants.out.old
[[ -e mutants.out ]] && mv mutants.out mutants.out.old
mkdir -p mutants.out
touch mutants.out/lock.json
if [[ $prefix == FAKE ]]; then
  for kind in caught unviable missed timeout; do
    var=${prefix}_${kind^^}
    for ((i = 0; i < ${!var:-0}; i++)); do echo "mutant $i" >>mutants.out/$kind.txt; done
  done
  [[ -z ${FAKE_MISSED_NAMES:-} ]] || echo "$FAKE_MISSED_NAMES" >mutants.out/missed.txt
  [[ -z ${FAKE_TIMEOUT_NAMES:-} ]] || echo "$FAKE_TIMEOUT_NAMES" >mutants.out/timeout.txt
else
  # A group run writes the names it was given, as many as each count says, in the order caught,
  # unviable, missed, timeout. Fewer names than the counts say are made up; more are not tested.
  mapfile -t given < <(printf '%s\n' "$@" | grep '^\^' | sed 's/^\^//; s/\$$//; s/\\\(.\)/\1/g')
  at=0
  for kind in caught unviable missed timeout; do
    var=${prefix}_${kind^^}
    for ((i = 0; i < ${!var:-0}; i++)); do
      if ((at < ${#given[@]})); then echo "${given[at]}"; else echo "made up $at"; fi >>mutants.out/$kind.txt
      at=$((at + 1))
    done
  done
  # The "delete field" mutants that cargo mutants runs in every group, whatever --re says.
  for ((i = 0; i < ${FAKE_OUTSIDE_CAUGHT:-0}; i++)); do echo "crates/x/src/a.rs:$i:1: delete field f" >>mutants.out/caught.txt; done
  for ((i = 0; i < ${FAKE_OUTSIDE_MISSED:-0}; i++)); do echo "crates/x/src/b.rs:$i:1: delete field g" >>mutants.out/missed.txt; done
fi
exit "${!exit_var:-0}"
"""


def escaped(name: str) -> str:
    """The name with the characters `\\ . + * ? ( ) | [ ] { } ^ $` escaped, as the script does."""
    return re.sub(r"([\\.+*?()|\[\]{}^$])", r"\\\1", name)


class Mutants(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.scripts = self.repo / "scripts"
        self.scripts.mkdir()
        shutil.copy(SCRIPT, self.scripts)
        shutil.copy(SCRIPT.parent / "heavy-run.sh", self.scripts)
        self.bin = self.repo / "bin"
        self.bin.mkdir()
        cargo = self.bin / "cargo"
        with cargo.open("w", encoding="utf-8") as f:
            f.write(FAKE_CARGO)
        cargo.chmod(cargo.stat().st_mode | stat.S_IXUSR)
        self.git = ["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*self.git[:3], "init", "-q"], check=True, env=ENV)
        self.commit("base")
        self.log = self.repo / "mutation.log"

    def commit(self, message: str) -> None:
        subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
        subprocess.run(
            [*self.git, "commit", "-q", "--allow-empty", "-m", message], check=True, env=ENV
        )

    def head(self) -> str:
        return subprocess.run(
            [*self.git, "rev-parse", "HEAD"], capture_output=True, text=True, check=True, env=ENV
        ).stdout.strip()

    def write_rust(self, text: str) -> None:
        with (self.repo / "a.rs").open("w", encoding="utf-8") as f:
            f.write(text)

    def mutate(
        self,
        *args: str,
        log: bool = True,
        env: dict[str, str] | None = None,
        limit: float | None = None,
        **fake: object,
    ) -> subprocess.CompletedProcess[str]:
        env = dict(
            ENV,
            PATH=f"{self.bin}:{ENV['PATH']}",
            TMPDIR=str(self.repo),
            **(env or {}),
            **{f"FAKE_{k.upper()}": str(v) for k, v in fake.items()},
        )
        if log:
            env["LOG"] = str(self.log)
        return subprocess.run(
            ["bash", "scripts/mutants.sh", "HEAD~1", *args],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=env,
            timeout=limit,
            check=False,
        )

    def seen(self, name: str) -> bool:
        return (self.repo / name).exists()

    def last_line(self) -> str:
        with self.log.open(encoding="utf-8") as f:
            return f.read().splitlines()[-1]

    def rust_commit(self) -> None:
        self.write_rust("fn main() {}\n")
        self.commit("rust")

    def test_a_diff_without_rust_should_pass_without_running_cargo(self) -> None:
        self.commit("docs")
        run = self.mutate()
        self.assertEqual(run.returncode, 0)
        self.assertEqual(run.stdout, "")
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: no Rust changes since HEAD~1 (HEAD {self.head()})",
        )
        self.assertFalse(self.seen("seen"))

    def test_a_second_run_should_fail_and_leave_the_first_runs_log_alone(self) -> None:
        with self.log.open("w", encoding="utf-8") as f:
            f.write("first run\n")
        (self.repo / "target").mkdir()
        # Another worktree holds the clone mutation lock too; this run must not wait for it.
        with (
            (self.repo / "target" / "mutation-test.lock").open("w") as lock,
            (self.repo / ".git" / "sisu-mutants.lock").open("w") as clone,
        ):
            fcntl.flock(lock, fcntl.LOCK_EX)
            fcntl.flock(clone, fcntl.LOCK_EX)
            run = self.mutate(limit=30)
        self.assertEqual(run.returncode, 1)
        self.assertIn(
            "mutation-test: FAIL: another make mutation-test is running in this worktree",
            run.stdout,
        )
        with self.log.open(encoding="utf-8") as f:
            self.assertEqual(f.read(), "first run\n")

    def test_mutation_test_should_not_wait_for_the_fast_target_clone_lock(self) -> None:
        self.rust_commit()
        with (self.repo / ".git" / "sisu-heavy-run.lock").open("w", encoding="utf-8") as held:
            held.write("make test in /elsewhere (pid 1)\n")
            held.flush()
            fcntl.flock(held, fcntl.LOCK_EX)
            run = self.mutate(caught=1, limit=20)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertTrue(self.last_line().startswith("mutation-test: PASS"))
        self.assertTrue((self.repo / ".git" / "sisu-mutants.lock").exists())

    def test_make_mutation_test_should_take_the_clone_lock_once_and_run(self) -> None:
        # A recipe that wraps mutants.sh in heavy-run.sh again waits for its own lock forever.
        shutil.copy(SCRIPT.parent / ".." / "Makefile", self.repo)
        self.rust_commit()
        env = dict(ENV, PATH=f"{self.bin}:{ENV['PATH']}", TMPDIR=str(self.repo), FAKE_CAUGHT="1")
        run = subprocess.run(
            ["make", "mutation-test", "BASE=HEAD~1", f"LOG={self.log}"],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=env,
            timeout=30,
            check=False,
        )
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertTrue(self.last_line().startswith("mutation-test: PASS"))

    def test_a_run_with_no_missed_mutant_should_pass_and_count_a_timeout_as_caught(self) -> None:
        self.rust_commit()
        run = self.mutate(caught=3, timeout=1, exit=3)
        self.assertEqual(run.returncode, 0)
        self.assertFalse(self.seen("args2"))
        self.assertIn(
            "mutation-test: pass 1 (unit tests) missed 0 and timed out on 1; "
            "pass 2 is off by default (pass --pass2 for the whole suite)",
            self.log_text(),
        )
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 3 caught, 0 unviable, 0 missed, 1 timeouts (HEAD {self.head()})",
        )

    def test_a_timeout_of_the_first_pass_should_be_tested_again_in_the_second_pass(self) -> None:
        self.rust_commit()
        run = self.mutate(
            "--pass2", caught=3, timeout=1, exit=3, pass2_caught=1, pass2_timeout=0, pass2_exit=0
        )
        self.assertEqual(run.returncode, 0)
        with (self.repo / "args2").open(encoding="utf-8") as f:
            args2 = f.read().split()
        self.assertEqual(args2[args2.index("--timeout") + 1], "600")
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 4 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_timeout_of_the_second_pass_should_still_count_as_caught(self) -> None:
        self.rust_commit()
        run = self.mutate(
            "--pass2", caught=3, timeout=2, exit=3, pass2_caught=1, pass2_timeout=1, pass2_exit=3
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 4 caught, 0 unviable, 0 missed, 1 timeouts (HEAD {self.head()})",
        )

    def test_a_missed_mutant_should_fail_even_with_a_timeout(self) -> None:
        self.rust_commit()
        run = self.mutate(
            "--pass2",
            caught=1,
            missed=2,
            timeout=1,
            exit=3,
            missed_names="a\nb",
            timeout_names="c",
        )
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: FAIL: 1 caught, 0 unviable, 2 missed, 1 timeouts (HEAD {self.head()})",
        )

    def test_a_failed_cargo_run_should_fail_and_name_its_exit_code(self) -> None:
        self.rust_commit()
        run = self.mutate(exit=4)
        self.assertEqual(run.returncode, 1)
        self.assertIn("(cargo mutants exit 4, see the output above)", self.last_line())

    def test_uncommitted_rust_should_fail_without_running_cargo(self) -> None:
        self.rust_commit()
        self.write_rust("fn main() { let _x = 1; }\n")
        run = self.mutate(caught=1)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: uncommitted Rust changes; commit them, then run again",
        )
        self.assertFalse(self.seen("seen"))

    def test_cargo_should_run_niced_with_two_jobs_of_eight_test_threads_by_default(self) -> None:
        self.rust_commit()
        self.mutate(log=False, caught=1)
        with (self.repo / "seen").open(encoding="utf-8") as f:
            self.assertEqual(f.read().strip(), "2 19 8 mutants")
        self.mutate(log=False, env={"NEXTEST_PROFILE": "ci"}, caught=1)
        with (self.repo / "seen").open(encoding="utf-8") as f:
            self.assertEqual(f.read().strip(), "2 19 8 ci")

    def test_a_run_without_new_output_should_pass_and_leave_the_old_mutants_out_alone(self) -> None:
        self.rust_commit()
        self.mutate(missed=5, exit=2)
        run = self.mutate("--iterate", write=0)
        self.assertEqual(run.returncode, 0)
        self.assertEqual(
            self.last_line(), f"mutation-test: PASS: no mutant tested (HEAD {self.head()})"
        )
        self.assertTrue(self.seen("saw_old_out"))
        self.assertTrue(self.seen("mutants.out/missed.txt"))

    def test_a_failed_run_without_new_output_should_fail_and_name_its_exit_code(self) -> None:
        self.rust_commit()
        run = self.mutate(write=0, exit=2)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: no mutant tested (cargo mutants exit 2, "
            f"see the output above) (HEAD {self.head()})",
        )

    def test_an_argument_that_tests_nothing_should_end_with_not_run_and_keep_the_exit_code(
        self,
    ) -> None:
        self.rust_commit()
        for arg in ("--list", "--list-files", "--check"):
            with self.subTest(arg):
                run = self.mutate(arg, write=0, exit=0)
                self.assertEqual(run.returncode, 0)
                self.assertEqual(self.last_line(), f"mutation-test: NOT RUN: {arg} tests no mutant")
                self.assertEqual(self.mutate(arg, write=0, exit=2).returncode, 2)

    def test_check_should_not_count_its_output_as_a_pass(self) -> None:
        self.rust_commit()
        run = self.mutate("--check", exit=0)
        self.assertEqual(run.returncode, 0)
        self.assertIn("NOT RUN", self.last_line())

    def test_an_argument_that_moves_the_output_should_fail_without_running_cargo(self) -> None:
        self.rust_commit()
        cases: list[tuple[tuple[str, ...], dict[str, str]]] = [
            (("-o", "x"), {}),
            (("--output=x",), {}),
            (("-d", "x"), {}),
            (("--dir", "x"), {}),
            (("--manifest-path=x",), {}),
        ]
        for args, env in cases:
            with self.subTest(args=args, env=env):
                run = self.mutate(*args, env=env)
                self.assertEqual(run.returncode, 1)
                self.assertIn("mutation-test: FAIL:", self.last_line())
                self.assertNotIn("(HEAD", self.last_line())
                self.assertFalse(self.seen("seen"))

    def test_an_argument_after_double_dash_should_go_to_cargo_test(self) -> None:
        self.rust_commit()
        run = self.mutate("--", "-o", "x", caught=1)
        self.assertEqual(run.returncode, 0)
        with (self.repo / "args").open(encoding="utf-8") as f:
            self.assertTrue(f.read().strip().endswith("-- -o x"))

    def test_a_first_pass_should_test_each_mutant_with_the_unit_tests_only(self) -> None:
        self.rust_commit()
        run = self.mutate(caught=2)
        self.assertEqual(run.returncode, 0)
        with (self.repo / "args").open(encoding="utf-8") as f:
            self.assertTrue(f.read().strip().endswith("-- --lib"))
        self.assertFalse(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_mutant_that_only_the_whole_suite_kills_should_be_caught_in_the_second_pass(
        self,
    ) -> None:
        self.rust_commit()
        run = self.mutate(
            "--pass2",
            caught=5,
            unviable=1,
            missed=2,
            exit=2,
            pass2_caught=2,
            pass2_missed=0,
            pass2_exit=0,
        )
        self.assertEqual(run.returncode, 0)
        with (self.repo / "args2").open(encoding="utf-8") as f:
            args2 = f.read().split()
        self.assertIn("--re", args2)
        self.assertNotIn("--iterate", args2)
        self.assertNotIn("--lib", args2)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 7 caught, 1 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_mutant_that_survives_both_passes_should_fail(self) -> None:
        self.rust_commit()
        run = self.mutate("--pass2", caught=5, missed=2, exit=2, pass2_caught=1, pass2_missed=1)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: FAIL: 6 caught, 0 unviable, 1 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_commit_of_a_rust_file_during_the_first_pass_should_stop_the_run(self) -> None:
        self.rust_commit()
        old = self.head()
        run = self.mutate("--pass2", caught=5, missed=2, exit=2, pass2_caught=2, commit_in_pass1=1)
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: a Rust file changed during the run"
            f", HEAD {old} -> {self.head()}; pass 1 tested 7: 2 missed;"
            " run it again, and change no Rust file and commit nothing in this worktree"
            " until it ends",
        )

    def test_an_edit_of_a_rust_file_during_the_first_pass_should_stop_the_run(self) -> None:
        self.rust_commit()
        run = self.mutate("--pass2", caught=5, timeout=1, exit=3, pass2_caught=1, edit_in_pass1=1)
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: a Rust file changed during the run"
            "; pass 1 tested 6: 0 missed, 1 timed out;"
            " run it again, and change no Rust file and commit nothing in this worktree"
            " until it ends",
        )

    def test_a_commit_of_no_rust_file_during_the_first_pass_should_not_stop_the_run(self) -> None:
        self.rust_commit()
        run = self.mutate("--pass2", caught=5, missed=2, exit=2, pass2_caught=2, notes_in_pass1=1)
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))

    def test_an_edit_during_the_lib_only_group_should_stop_the_run_before_the_whole_suite(
        self,
    ) -> None:
        run = self.two_groups(lib_caught=1, lib_missed=0, lib_exit=0, pass2_caught=1, edit_in_lib=1)
        self.assertEqual(run.returncode, 1)
        self.assertTrue(self.seen("args_lib"))
        self.assertFalse(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: a Rust file changed during the run"
            "; pass 1 tested 2: 2 missed;"
            " run it again, and change no Rust file and commit nothing in this worktree"
            " until it ends",
        )

    def test_a_failed_first_pass_should_not_start_the_second(self) -> None:
        self.rust_commit()
        run = self.mutate("--pass2", missed=1, exit=4)
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertTrue(
            self.last_line().startswith("mutation-test: FAIL: 0 caught, 0 unviable, 1 missed")
        )

    def pass2_args(self, *args: str, env: dict[str, str] | None = None) -> list[str]:
        self.rust_commit()
        self.mutate(
            "--pass2",
            *args,
            env=env,
            missed=1,
            exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
        )
        with (self.repo / "args2").open(encoding="utf-8") as f:
            return f.read().split()

    def test_the_second_pass_should_wait_600_seconds_for_each_mutant(self) -> None:
        args2 = self.pass2_args()
        self.assertEqual(args2[args2.index("--timeout") + 1], "600")
        with (self.repo / "args").open(encoding="utf-8") as f:
            self.assertNotIn("--timeout", f.read())

    def test_mutants_pass2_timeout_should_change_the_wait_of_the_second_pass(self) -> None:
        args2 = self.pass2_args(env={"MUTANTS_PASS2_TIMEOUT": "90"})
        self.assertEqual(args2[args2.index("--timeout") + 1], "90")

    def test_a_timeout_given_by_the_caller_should_replace_the_wait_of_the_second_pass(self) -> None:
        for given in (
            ["--timeout", "30"],
            ["--timeout=30"],
            ["-t", "30"],
            ["--timeout-multiplier", "3"],
        ):
            with self.subTest(given=given):
                args2 = self.pass2_args(*given)
                self.assertEqual(sum(a.startswith(("--timeout", "-t")) for a in args2), 1)
                self.assertNotIn("600", args2)

    LIB = "crates/sisuc/src/generate/expr.rs:12:5: replace a with b"
    SUITE = "crates/sisuc/src/lib.rs:7:9: replace c with d"

    def log_text(self) -> str:
        with self.log.open(encoding="utf-8") as f:
            return f.read()

    def lines(self, name: str) -> list[str]:
        with (self.repo / name).open(encoding="utf-8") as f:
            return f.read().splitlines()

    def two_groups(self, *args: str, **fake: object) -> subprocess.CompletedProcess[str]:
        self.rust_commit()
        fake = {"missed_names": f"{self.LIB}\n{self.SUITE}", "missed": 2, "exit": 2, **fake}
        # pyrefly: ignore[bad-argument-type]  `fake` holds only fake-cargo settings, never log, env or limit
        return self.mutate("--pass2", *args, **fake)

    def test_a_missed_mutant_of_a_lib_only_file_should_be_tested_again_with_the_unit_tests_only(
        self,
    ) -> None:
        run = self.two_groups(
            lib_caught=1, pass2_caught=1, pass2_missed=0, lib_missed=0, pass2_exit=0, lib_exit=0
        )
        self.assertEqual(run.returncode, 0)
        lib = self.lines("lines_lib")
        self.assertEqual(lib[-2:], ["--", "--lib"])
        self.assertEqual([a for a in lib if a.startswith("^")], [f"^{escaped(self.LIB)}$"])
        self.assertEqual(lib[lib.index("--timeout") + 1], "600")
        suite = self.lines("lines2")
        self.assertNotIn("--lib", suite)
        self.assertEqual([a for a in suite if a.startswith("^")], [f"^{escaped(self.SUITE)}$"])
        self.assertEqual(suite[suite.index("--timeout") + 1], "600")
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_the_whole_suite_group_should_run_every_test(self) -> None:
        self.two_groups(
            lib_caught=1, pass2_caught=1, pass2_missed=0, lib_missed=0, pass2_exit=0, lib_exit=0
        )
        self.assertEqual(self.lines("lines2")[-2:], ["--", "--ignore-default-filter"])
        self.assertNotIn("--ignore-default-filter", self.lines("lines_lib"))

    def test_the_second_pass_should_say_which_group_it_runs_and_with_which_tests(self) -> None:
        self.two_groups(
            lib_caught=1, pass2_caught=1, pass2_missed=0, lib_missed=0, pass2_exit=0, lib_exit=0
        )
        log = self.log_text()
        self.assertIn(
            "mutation-test: pass 2, lib-only group: 1 mutants, tests: the unit tests (--lib)\n", log
        )
        self.assertIn(
            "mutation-test: pass 2, whole-suite group: 1 mutants, tests: the whole suite\n", log
        )
        self.assertIn("mutation-test: pass 2, whole-suite group: about 1 min\n", log)
        label, n, *_ = (self.repo / "target/mutation-test.status").read_text().split("\t")
        self.assertEqual((label, n), ("pass 2, whole-suite group", "1"))

    def test_a_second_pass_with_lib_only_mutants_alone_should_not_run_the_whole_suite(self) -> None:
        self.rust_commit()
        run = self.mutate(
            "--pass2",
            missed_names=self.LIB,
            missed=1,
            exit=2,
            lib_caught=1,
            lib_missed=0,
            lib_exit=0,
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args_lib"))
        self.assertFalse(self.seen("args2"))
        self.assertNotIn("whole-suite", self.log_text())

    def test_a_second_pass_with_whole_suite_mutants_alone_should_not_run_the_unit_tests_again(
        self,
    ) -> None:
        self.rust_commit()
        run = self.mutate(
            "--pass2",
            missed_names=self.SUITE,
            missed=1,
            exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))
        self.assertFalse(self.seen("args_lib"))
        self.assertNotIn("lib-only", self.log_text())

    def test_a_timeout_of_the_first_pass_should_go_to_the_group_of_its_file(self) -> None:
        self.rust_commit()
        self.mutate(
            "--pass2",
            timeout_names=self.LIB,
            timeout=1,
            exit=3,
            lib_caught=1,
            lib_timeout=0,
            lib_exit=0,
        )
        self.assertTrue(self.seen("args_lib"))
        self.assertFalse(self.seen("args2"))

    def test_the_counts_of_three_passes_should_add_up(self) -> None:
        run = self.two_groups(
            caught=3,
            unviable=1,
            lib_caught=1,
            lib_missed=0,
            lib_exit=0,
            pass2_caught=0,
            pass2_missed=1,
            pass2_exit=2,
        )
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: FAIL: 4 caught, 1 unviable, 1 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_group_should_not_count_a_mutant_that_was_not_in_its_list(self) -> None:
        # cargo mutants runs every "delete field" mutant of the diff in each group, whatever --re says.
        run = self.two_groups(
            caught=3,
            lib_caught=1,
            lib_missed=0,
            lib_exit=0,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
            outside_caught=2,
        )
        self.assertEqual(run.returncode, 0)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 5 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_group_should_ignore_a_missed_mutant_that_was_not_in_its_list_and_the_exit_status_it_gives(
        self,
    ) -> None:
        run = self.two_groups(
            lib_caught=1,
            lib_missed=0,
            lib_exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=2,
            outside_missed=1,
        )
        self.assertEqual(run.returncode, 0)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_missed_mutant_in_the_list_should_still_fail_beside_a_mutant_that_was_not(
        self,
    ) -> None:
        run = self.two_groups(
            lib_caught=0,
            lib_missed=1,
            lib_exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
            outside_caught=1,
        )
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: FAIL: 1 caught, 0 unviable, 1 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_group_that_tests_fewer_mutants_than_it_was_given_should_fail(self) -> None:
        run = self.two_groups(
            lib_caught=0, lib_missed=0, lib_exit=0, pass2_caught=1, pass2_missed=0, pass2_exit=0
        )
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: 1 caught, 0 unviable, 0 missed, 0 timeouts "
            f"(lib-only group tested 0 of 1 mutants) (HEAD {self.head()})",
        )

    def test_a_group_that_writes_no_result_should_fail_even_when_cargo_exits_zero(self) -> None:
        run = self.two_groups(group_write=0, pass2_exit=0, lib_exit=0)
        self.assertEqual(run.returncode, 1)
        self.assertIn(
            "lib-only group tested 0 of 1 mutants, whole-suite group tested 0 of 1 mutants",
            self.last_line(),
        )

    def test_a_missed_mutant_of_the_lib_only_group_should_fail_the_run(self) -> None:
        run = self.two_groups(
            lib_caught=0, lib_missed=1, lib_exit=2, pass2_caught=1, pass2_missed=0, pass2_exit=0
        )
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            f"mutation-test: FAIL: 1 caught, 0 unviable, 1 missed, 0 timeouts (HEAD {self.head()})",
        )

    def test_a_failed_group_should_fail_the_run_and_name_its_exit_code(self) -> None:
        run = self.two_groups(
            lib_caught=1, lib_missed=0, lib_exit=0, pass2_caught=0, pass2_missed=0, pass2_exit=4
        )
        self.assertEqual(run.returncode, 1)
        self.assertIn("(cargo mutants exit 4, see the output above)", self.last_line())

    def test_the_second_pass_should_drop_the_regex_and_iterate_options_of_the_caller(self) -> None:
        given = [
            "--re",
            "x",
            "--re=y",
            "-F",
            "z",
            "-Fw",
            "--regex",
            "a",
            "--regex=b",
            "--examine-re",
            "c",
            "--examine-re=d",
            "--examine-regex",
            "e",
            "--examine-regex=f",
            "--iterate",
        ]
        self.two_groups(
            *given,
            "--file",
            "a.rs",
            "-j",
            "3",
            lib_missed=0,
            lib_exit=0,
            pass2_missed=0,
            pass2_exit=0,
        )
        first = self.lines("args")[0].split()
        for option in ("--re", "--iterate", "-F"):
            self.assertIn(option, first)
        for name in ("lines_lib", "lines2"):
            words = self.lines(name)
            for word in ("x", "y", "z", "w", "a", "b", "c", "d", "e", "f", "--iterate", "-Fw"):
                self.assertNotIn(
                    word, [w.removeprefix("--re=") for w in words if not w.startswith("^")]
                )
            self.assertEqual(
                [
                    w
                    for w in words
                    if w in ("--re", "-F", "--regex", "--examine-re", "--examine-regex")
                ],
                ["--re"],
            )
            self.assertEqual(words.count("--re"), 1)
            self.assertIn("--file", words)
            self.assertIn("-j", words)

    def test_a_name_with_regex_characters_should_be_escaped_and_anchored(self) -> None:
        name = r"crates/sisuc/src/generate/expr.rs:12:5: replace a.b|c[d]{1}(e)+f*g?h^i$j\k with <T>::new()"
        self.rust_commit()
        self.mutate("--pass2", missed_names=name, missed=1, exit=2, lib_missed=0, lib_exit=0)
        pattern = [w for w in self.lines("lines_lib") if w.startswith("^")]
        self.assertEqual(len(pattern), 1)
        self.assertEqual(pattern[0], f"^{escaped(name)}$")
        self.assertTrue(re.fullmatch(pattern[0], name))

    def test_every_pass_should_ask_cargo_to_list_the_caught_mutants(self) -> None:
        self.two_groups(lib_missed=0, lib_exit=0, pass2_missed=0, pass2_exit=0)
        for name in ("args", "args2", "args_lib"):
            self.assertIn(" --caught", self.lines(name)[0])

    LIB_ONLY: ClassVar[list[str]] = [
        "crates/sisuc/src/fuzz.rs",
        "crates/sisuc/src/fuzz_program.rs",
        "crates/sisuc/src/generate/",
    ]

    def lib_only_list(self) -> list[str]:
        with SCRIPT.open(encoding="utf-8") as f:
            text = f.read()
        match = re.search(r"^LIB_ONLY=\(\n(.*?)\n\)", text, re.MULTILINE | re.DOTALL)
        assert match is not None
        return match.group(1).split()

    def test_the_lib_only_list_should_be_the_fuzz_layer_of_the_architecture_test(self) -> None:
        # The architecture test fails when a module of an earlier layer uses a module of the last
        # layer outside test code, so only the unit tests and the `pub use` interface reach it.
        root = SCRIPT.parent / ".." / "crates" / "sisuc"
        with (root / "tests" / "architecture.rs").open(encoding="utf-8") as f:
            layers_match = re.search(r"const LAYERS:.*?\n\];", f.read(), re.DOTALL)
        assert layers_match is not None
        layers = layers_match.group(0)
        last = re.findall(r'"(\w+)"', re.findall(r"&\[[^\[\]]*\],", layers)[-1])
        paths = []
        for module in last:
            flat = f"crates/sisuc/src/{module}.rs"
            paths.append(
                flat if (root / ".." / ".." / flat).exists() else f"crates/sisuc/src/{module}/"
            )
        self.assertEqual(sorted(paths), sorted(self.lib_only_list()))

    def test_no_integration_test_and_no_binary_should_reach_the_lib_only_files(self) -> None:
        # lib.rs builds generate and fuzz_program only for tests and the `fuzz` feature, and no
        # package turns that feature on in the workspace. Its `pub use` of the two fuzz entry
        # points is the one way out; only the fuzz crate, which is not in the workspace, calls them.
        top = SCRIPT.parent / ".."
        with (top / "crates" / "sisuc" / "src" / "lib.rs").open(encoding="utf-8") as f:
            lib = f.read()
        exports = re.findall(r"^pub use (fuzz\w*|generate)::(\w+)", lib, re.MULTILINE)
        self.assertEqual(sorted(exports), [("fuzz", "front_end"), ("fuzz_program", "program")])
        self.assertIn('#[cfg(any(test, feature = "fuzz"))]\nmod generate;', lib)
        self.assertIn('#[cfg(any(test, feature = "fuzz"))]\nmod fuzz_program;', lib)
        entry = re.compile(r"fuzz_front_end|fuzz_program\b|\bsisuc::\{?[^;]*\b(generate|fuzz)\b")
        users = []
        for crate in sorted((top / "crates").glob("*")):
            for where in ("tests", "src/main.rs", "build.rs"):
                base = crate / where
                # A symlink to a directory is followed and a hidden file is not matched: the test
                # guards `crates/` against a test file behind a symlink.
                found = [Path(p) for p in glob.glob(str(base / "**" / "*.rs"), recursive=True)]  # noqa: PTH207  Path.glob differs on symlinks and hidden files
                for path in [*found, base]:
                    if path.is_file() and path.name != "architecture.rs":
                        with path.open(encoding="utf-8") as f:
                            if entry.search(f.read()):
                                users.append(os.path.relpath(path, top))
        self.assertEqual(users, [], "remove the file from LIB_ONLY in mutants.sh, or the use")
        # No workspace package turns the feature on.
        for manifest in (top / "crates").glob("*/Cargo.toml"):
            with manifest.open(encoding="utf-8") as f:
                text = f.read()
            self.assertNotRegex(text, r"sisuc[^\n]*features[^\n]*fuzz", str(manifest))

    def test_cargo_should_get_output_dot_to_beat_the_environment_and_a_config_file(self) -> None:
        self.rust_commit()
        self.mutate(log=False, env={"CARGO_MUTANTS_OUTPUT": "x"}, caught=1)
        with (self.repo / "args").open(encoding="utf-8") as f:
            self.assertIn(" --output .", f.read())

    def test_a_diff_with_more_mutants_than_the_limit_should_fail_before_a_pass(self) -> None:
        self.rust_commit()
        run = self.mutate(list=301, caught=1)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(
            self.last_line(),
            "mutation-test: FAIL: 301 mutants, more than 300; "
            "test a part with --file, or set MUTANTS_MAX=301",
        )
        self.assertFalse(self.seen("seen"))

    def status(
        self,
        label: str = "",
        n: int = 0,
        age: int = 600,
        *,
        later: int = 0,
        replaced: bool = True,
        **done: int,
    ) -> str:
        """Run --status while the test holds the lock of a run in the given state.

        `replaced` says that cargo mutants wrote this pass's mutants.out.
        """
        target = self.repo / "target"
        target.mkdir(exist_ok=True)
        if label:
            start = int(time.time()) - age
            (target / "mutation-test.status").write_text(f"{label}\t{n}\t{start}\t2\t{later}\n")
        out = self.repo / "mutants.out"
        out.mkdir(exist_ok=True)
        (out / "lock.json").touch()
        written = time.time() + (10 if replaced else -1000)
        os.utime(out / "lock.json", (written, written))
        for kind, lines in done.items():
            (out / f"{kind}.txt").write_text("m\n" * lines)
        with (target / "mutation-test.lock").open("w", encoding="utf-8") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            return self.run_status()

    def run_status(self) -> str:
        return subprocess.run(
            ["bash", "scripts/mutants.sh", "--status"],
            cwd=self.repo,
            env=ENV,
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    def test_status_should_say_no_run_when_no_run_holds_the_lock(self) -> None:
        (self.repo / "target").mkdir()
        (self.repo / "target/mutation-test.lock").touch()
        (self.repo / "target/mutation-test.status").write_text("pass 1\t5\t1\t2\n")
        self.assertEqual(self.run_status(), "mutation-test: no run in this worktree\n")

    def test_status_should_say_when_a_run_has_no_pass_yet(self) -> None:
        self.assertIn("no pass has started", self.status())

    def test_status_of_pass_1_should_give_the_measured_time_and_what_pass_2_gets(self) -> None:
        self.assertEqual(
            self.status("pass 1 (unit tests)", n=30, age=600, caught=8, missed=1, timeout=1),
            "mutation-test: pass 1 (unit tests): 10 of 30 done, 10 min so far, "
            "about 20 min left; 1 missed so far\n",
        )
        self.assertEqual(
            self.status(
                "pass 1 (unit tests, --pass2)", n=30, age=600, caught=8, missed=1, timeout=1
            ),
            "mutation-test: pass 1 (unit tests, --pass2): 10 of 30 done, 10 min so far, "
            "about 20 min left; pass 2 gets 2 so far\n",
        )

    def test_status_of_a_whole_suite_group_with_no_mutant_done_should_use_the_usual_time(
        self,
    ) -> None:
        self.assertEqual(
            self.status("pass 2, whole-suite group", n=60, age=30),
            "mutation-test: pass 2, whole-suite group: 0 of 60 done, 0 min so far, "
            "about 77 min left, from the usual time of a mutant\n",
        )

    def test_status_of_another_group_with_no_mutant_done_should_give_no_estimate(self) -> None:
        self.assertIn("no estimate yet", self.status("pass 2, lib-only group", n=9))

    def test_status_should_not_count_the_lists_of_the_pass_before_until_they_are_replaced(
        self,
    ) -> None:
        line = self.status("pass 1 (unit tests)", n=30, replaced=False, caught=40, missed=7)
        self.assertIn("0 of 30 done", line)
        self.assertIn("no estimate yet", line)
        self.assertIn("0 missed so far", line)

    def test_status_of_the_lib_only_group_should_give_the_whole_suite_group_after_it(self) -> None:
        self.assertIn(
            "; then the whole-suite group: 60 mutants, about 77 min",
            self.status("pass 2, lib-only group", n=9, later=60, caught=3),
        )

    def test_a_lib_only_group_should_record_the_size_of_the_whole_suite_group(self) -> None:
        self.rust_commit()
        names = "crates/sisuc/src/generate/a.rs:1:1: x\ncrates/sisuc/src/check/b.rs:1:1: y"
        self.mutate("--pass2", list=2, exit=2, missed_names=names, lib_caught=1, pass2_caught=1)
        fields = (self.repo / "status_lib").read_text().rstrip("\n").split("\t")
        self.assertEqual((fields[0], fields[1], fields[4]), ("pass 2, lib-only group", "1", "1"))
        fields = (self.repo / "status2").read_text().rstrip("\n").split("\t")
        self.assertEqual((fields[0], fields[1], fields[4]), ("pass 2, whole-suite group", "1", "0"))

    def test_a_run_with_no_jobs_should_count_one_job_in_its_estimates(self) -> None:
        self.rust_commit()
        names = "crates/sisuc/src/check/b.rs:1:1: y"
        run = self.mutate(
            "--pass2",
            list=1,
            exit=2,
            missed_names=names,
            pass2_caught=1,
            env={"CARGO_MUTANTS_JOBS": "0"},
        )
        self.assertIn("mutation-test: pass 2, whole-suite group: about", self.log.read_text())
        fields = (self.repo / "status2").read_text().split("\t")
        self.assertEqual((fields[0], fields[3]), ("pass 2, whole-suite group", "1"), run.stderr)

    def test_status_should_say_no_pass_has_started_when_the_status_file_is_empty(self) -> None:
        # record_progress empties the file just before it writes the line.
        target = self.repo / "target"
        target.mkdir(exist_ok=True)
        (target / "mutation-test.status").write_text("")
        with (target / "mutation-test.lock").open("w", encoding="utf-8") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            self.assertIn("no pass has started", self.run_status())

    def test_a_run_with_its_own_tests_should_not_record_a_pass_1(self) -> None:
        self.rust_commit()
        self.mutate("--", "--doc", caught=1)
        label, n, *_ = (self.repo / "target/mutation-test.status").read_text().split("\t")
        self.assertEqual((label, n), ("one pass with the tests you chose", "0"))

    def test_status_should_not_count_more_mutants_than_the_group_has(self) -> None:
        self.assertIn("4 of 4 done", self.status("pass 2, lib-only group", n=4, caught=9))

    def test_a_run_should_print_the_size_of_pass_1_and_record_it(self) -> None:
        self.rust_commit()
        self.mutate(list=3, caught=1)
        log = self.log.read_text()
        self.assertIn("mutation-test: pass 1 (unit tests): 3 mutants (pass 2 off by default;", log)
        label, n, *_ = (self.repo / "target/mutation-test.status").read_text().split("\t")
        self.assertEqual((label, n), ("pass 1 (unit tests)", "3"))

        self.mutate("--pass2", list=3, caught=1)
        log = self.log.read_text()
        self.assertIn("mutation-test: pass 1 (unit tests): 3 mutants;", log)
        label, n, *_ = (self.repo / "target/mutation-test.status").read_text().split("\t")
        self.assertEqual((label, n), ("pass 1 (unit tests, --pass2)", "3"))

    def test_a_diff_at_the_limit_should_run(self) -> None:
        self.rust_commit()
        self.assertEqual(self.mutate(list=300, caught=1).returncode, 0)
        self.assertTrue(self.seen("args"))

    def test_mutants_max_should_raise_the_limit(self) -> None:
        self.rust_commit()
        run = self.mutate(env={"MUTANTS_MAX": "301"}, list=301, caught=1)
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args"))

    def run_raw(
        self, *args: str, env: dict[str, str] | None = None, **fake: object
    ) -> subprocess.CompletedProcess[str]:
        full_env = dict(
            ENV,
            PATH=f"{self.bin}:{ENV['PATH']}",
            TMPDIR=str(self.repo),
            **(env or {}),
            **{f"FAKE_{k.upper()}": str(v) for k, v in fake.items()},
        )
        return subprocess.run(
            ["bash", "scripts/mutants.sh", *args],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=full_env,
            timeout=30,
            check=False,
        )

    def test_log_flag_should_redirect_output_and_not_reach_cargo(self) -> None:
        self.rust_commit()
        for form in (
            ("--log", str(self.log), "HEAD~1"),
            ("HEAD~1", "--log", str(self.log)),
            (f"--log={self.log}", "HEAD~1"),
            ("HEAD~1", f"--log={self.log}"),
        ):
            with self.subTest(form=form):
                if self.log.exists():
                    self.log.unlink()
                run = self.run_raw(*form, caught=2)
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
                self.assertEqual(run.stdout, "")
                self.assertEqual(
                    self.last_line(),
                    f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
                )
                cargo_args = (self.repo / "args").read_text(encoding="utf-8")
                self.assertNotIn("--log", cargo_args)

    def test_log_flag_should_leave_existing_log_alone_when_locked(self) -> None:
        self.log.write_text("first run\n", encoding="utf-8")
        (self.repo / "target").mkdir()
        with (self.repo / "target" / "mutation-test.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            run = self.run_raw("--log", str(self.log), "HEAD~1")
        self.assertEqual(run.returncode, 1)
        self.assertIn("mutation-test: FAIL: another make mutation-test is running", run.stdout)
        self.assertEqual(self.log.read_text(encoding="utf-8"), "first run\n")

    def test_log_flag_without_value_should_fail(self) -> None:
        for bad in (("--log",), ("--log=",), ("HEAD~1", "--log"), ("--log", "--pass1-only")):
            with self.subTest(bad=bad):
                run = self.run_raw(*bad)
                self.assertEqual(run.returncode, 1)
                self.assertIn("mutation-test: FAIL: --log needs a file path", run.stdout)
                self.assertFalse(self.seen("seen"))
                self.assertFalse(self.seen("--pass1-only"))

    def test_default_run_should_skip_pass2_when_pass1_misses(self) -> None:
        self.rust_commit()
        run = self.mutate(caught=2, missed=1, timeout=1, exit=3)
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertFalse(self.seen("args_lib"))
        self.assertIn("pass 2 off by default", self.log_text())
        self.assertNotIn("pass 2 tests only what pass 1 does not catch", self.log_text())
        self.assertIn(
            "mutation-test: pass 1 (unit tests) missed 1 and timed out on 1; "
            "pass 2 is off by default (pass --pass2 for the whole suite)",
            self.log_text(),
        )
        self.assertEqual(
            self.last_line(),
            f"mutation-test: FAIL: 2 caught, 0 unviable, 1 missed, 1 timeouts (HEAD {self.head()})",
        )

    def test_pass2_flag_and_env_should_run_pass2_and_not_reach_cargo(self) -> None:
        self.rust_commit()
        run = self.mutate(
            env={"MUTANTS_PASS2": "1"},
            caught=1,
            missed=1,
            exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )

        (self.repo / "args2").unlink()
        run = self.mutate(
            "--pass2", caught=1, missed=1, exit=2, pass2_caught=1, pass2_missed=0, pass2_exit=0
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))
        self.assertNotIn("--pass2", (self.repo / "args").read_text(encoding="utf-8"))

    def test_pass1_only_should_override_pass2_env_and_skip_pass2(self) -> None:
        self.rust_commit()
        fail_line = (
            f"mutation-test: FAIL: 2 caught, 0 unviable, 1 missed, 0 timeouts (HEAD {self.head()})"
        )
        run = self.mutate("--pass1-only", env={"MUTANTS_PASS2": "1"}, caught=2, missed=1, exit=2)
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertFalse(self.seen("args_lib"))
        self.assertNotIn("--pass1-only", (self.repo / "args").read_text(encoding="utf-8"))
        self.assertEqual(self.last_line(), fail_line)

        run = self.mutate(
            env={"MUTANTS_PASS2": "1", "MUTANTS_PASS1_ONLY": "1"}, caught=2, missed=1, exit=2
        )
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertFalse(self.seen("args_lib"))
        self.assertEqual(self.last_line(), fail_line)

        run = self.mutate("--pass2", "--pass1-only", caught=2, missed=1, exit=2)
        self.assertEqual(run.returncode, 1)
        self.assertFalse(self.seen("args2"))
        self.assertFalse(self.seen("args_lib"))
        self.assertEqual(self.last_line(), fail_line)

        run = self.mutate(
            "--pass2",
            env={"MUTANTS_PASS1_ONLY": "1"},
            caught=2,
            missed=1,
            exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))

        (self.repo / "args2").unlink()
        run = self.mutate(
            "--pass1-only",
            "--pass2",
            caught=2,
            missed=1,
            exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
        )
        self.assertEqual(run.returncode, 0)
        self.assertTrue(self.seen("args2"))

    def test_empty_base_with_pass2_should_default_to_merge_base(self) -> None:
        subprocess.run(
            [*self.git, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True, env=ENV
        )
        self.rust_commit()
        run = self.run_raw(
            "",
            "--pass2",
            "--log",
            str(self.log),
            caught=1,
            missed=1,
            exit=2,
            pass2_caught=1,
            pass2_missed=0,
            pass2_exit=0,
        )
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertTrue(self.seen("args2"))
        self.assertEqual(
            self.last_line(),
            f"mutation-test: PASS: 2 caught, 0 unviable, 0 missed, 0 timeouts (HEAD {self.head()})",
        )


class TestMutantsStatus(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.repo = self.root / "repo"
        self.other = self.root / "other"
        self.git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-C"]
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True, env=ENV)
        subprocess.run(
            [*self.git, str(self.repo), "commit", "-q", "--allow-empty", "-m", "base"],
            check=True,
            env=ENV,
        )
        subprocess.run(
            [*self.git, str(self.repo), "worktree", "add", "-q", "-b", "other", str(self.other)],
            check=True,
            env=ENV,
        )
        scripts = self.repo / "scripts"
        scripts.mkdir()
        shutil.copy(SCRIPT, scripts)
        shutil.copy(SCRIPT.parent / "heavy-run.sh", scripts)

    def run_status(self) -> str:
        return subprocess.run(
            ["bash", "scripts/mutants.sh", "--status"],
            cwd=self.repo,
            env=ENV,
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    def seed_remote_progress(self) -> None:
        target = self.other / "target"
        target.mkdir(exist_ok=True)
        start = int(time.time()) - 600
        (target / "mutation-test.status").write_text(
            f"pass 1 (unit tests)\t30\t{start}\t2\t0\n", encoding="utf-8"
        )
        out = self.other / "mutants.out"
        out.mkdir(exist_ok=True)
        (out / "lock.json").touch()
        written = time.time() + 10
        os.utime(out / "lock.json", (written, written))
        (out / "caught.txt").write_text("m\n" * 8, encoding="utf-8")
        (out / "missed.txt").write_text("m\n", encoding="utf-8")
        (out / "timeout.txt").write_text("m\n", encoding="utf-8")

    def test_status_should_report_remote_lock_holder_progress(self) -> None:
        self.seed_remote_progress()
        with (
            (self.repo / ".git" / "sisu-mutants.lock").open("w", encoding="utf-8") as clone_lock,
            (self.other / "target" / "mutation-test.lock").open("w", encoding="utf-8") as wt_lock,
        ):
            clone_lock.write(f"make mutation-test in {self.other} (pid 123)\n")
            clone_lock.flush()
            fcntl.flock(clone_lock, fcntl.LOCK_EX)
            fcntl.flock(wt_lock, fcntl.LOCK_EX)

            idle_out = self.run_status()
            self.assertEqual(
                idle_out,
                f"mutation-test: in {self.other}: pass 1 (unit tests): 10 of 30 done, "
                "10 min so far, about 20 min left; 1 missed so far\n",
            )

            # Waiting locally (local lock held, no local pass started) also reports the remote run.
            (self.repo / "target").mkdir(exist_ok=True)
            with (self.repo / "target" / "mutation-test.lock").open("w", encoding="utf-8") as local:
                fcntl.flock(local, fcntl.LOCK_EX)
                waiting_out = self.run_status()
            self.assertEqual(waiting_out, idle_out)

    def test_status_should_ignore_stale_status_when_non_mutation_holds_lock(self) -> None:
        self.seed_remote_progress()
        (self.other / "target" / "mutation-test.lock").touch()
        with (self.repo / ".git" / "sisu-mutants.lock").open("w", encoding="utf-8") as clone_lock:
            clone_lock.write(f"make fuzz in {self.other} (pid 456)\n")
            clone_lock.flush()
            fcntl.flock(clone_lock, fcntl.LOCK_EX)
            out = self.run_status()
        self.assertEqual(out, f"held: make fuzz in {self.other} (pid 456)\n")
        self.assertNotIn("pass 1", out)

    def test_status_should_report_same_worktree_non_mutation_lock_holder(self) -> None:
        resolved = self.repo.resolve()
        with (self.repo / ".git" / "sisu-mutants.lock").open("w", encoding="utf-8") as clone_lock:
            clone_lock.write(f"make fuzz in {resolved} (pid 456)\n")
            clone_lock.flush()
            fcntl.flock(clone_lock, fcntl.LOCK_EX)
            out = self.run_status()
        self.assertEqual(out, f"held: make fuzz in {resolved} (pid 456)\n")


if __name__ == "__main__":
    unittest.main()
