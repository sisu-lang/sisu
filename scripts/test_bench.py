"""Unit tests for bench.sh: python3 -m unittest discover -s scripts -p 'test_*.py'."""

import hashlib
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import override

SCRIPT = Path(__file__).absolute().parent / "bench.sh"
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_") and k != "LC_ALL"}
TOOLS = (
    "awk",
    "bash",
    "cat",
    "chmod",
    "cmp",
    "cp",
    "cut",
    "date",
    "diff",
    "git",
    "head",
    "mkdir",
    "mv",
    "rm",
    "sed",
    "seq",
    "sha256sum",
    "sleep",
    "sort",
    "stat",
    "uname",
)

TASKSET_STUB = """#!/usr/bin/env bash
set -euo pipefail
printf 'taskset %s\\n' "$*" >>"$TASKSET_LOG"
[[ ${1:-} == -c ]] || { echo "stub taskset: expected -c" >&2; exit 2; }
shift 2
if [[ ${1:-} == /usr/bin/time ]]; then
    [[ ${2:-} == -f && ${3:-} == "%U %S %M" && ${4:-} == -o ]] || {
        echo "stub time: unexpected args $*" >&2
        exit 2
    }
    printf '0.01 0.00 2048\\n' >"$5"
    shift 5
fi
exec "$@"
"""

CARGO_STUB = """#!/usr/bin/env bash
set -euo pipefail
printf 'cargo %s\\n' "$*" >>"$CARGO_LOG"
if [[ -n ${LOADAVG_AFTER_CARGO:-} && -n ${PROC_LOADAVG:-} ]]; then
    printf '%s\\n' "$LOADAVG_AFTER_CARGO" >"$PROC_LOADAVG"
fi
"""

STRIP_STUB = """#!/usr/bin/env bash
set -euo pipefail
[[ ${1:-} == -o ]] && cp "$3" "$2"
"""

LSCPU_STUB = """#!/usr/bin/env bash
echo "Model name:          Test CPU"
"""

SISU_STUB = """#!/usr/bin/env bash
set -euo pipefail
printf 'sisu %s\\n' "$*" >>"$BUILD_LOG"
out=""
args=("$@")
i=0
while ((i < ${#args[@]})); do
    if [[ ${args[i]} == -o ]]; then out=${args[i + 1]}; ((i += 2)); else ((i += 1)); fi
done
count_file="$out.build_count"
n=0
[[ -f $count_file ]] && n=$(<"$count_file")
n=$((n + 1))
printf '%d' "$n" >"$count_file"
if [[ -n ${SISU_BUILD_SPREAD_SLEEP:-} ]] && ((n == 4)); then
    sleep "$SISU_BUILD_SPREAD_SLEEP"
fi
cat >"$out" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
count_file="${0}.run_count"
n=0
[[ -f $count_file ]] && n=$(<"$count_file")
n=$((n + 1))
printf '%d' "$n" >"$count_file"
if [[ -n ${RUN_LOG:-} ]]; then
    printf 'sisu\\n' >>"$RUN_LOG"
fi
if [[ -n ${STUB_ECHO_STDIN:-} ]]; then
    cat
    exit 0
fi
if [[ -n ${SISU_BAD_RUN:-} ]] && ((n == SISU_BAD_RUN)); then
    echo "bad"
    exit 0
fi
if [[ -n ${SISU_RUN_SPREAD_SLEEP:-} ]] && ((n == 4)); then
    sleep "$SISU_RUN_SPREAD_SLEEP"
elif [[ -n ${SISU_RUN_STEADY_SLEEP:-} ]] && ((n >= 2)); then
    sleep "$SISU_RUN_STEADY_SLEEP"
fi
echo "ok"
EOF
chmod +x "$out"
"""

CLANG_STUB = """#!/usr/bin/env bash
set -euo pipefail
printf 'clang %s\\n' "$*" >>"$BUILD_LOG"
out=""
args=("$@")
i=0
while ((i < ${#args[@]})); do
    if [[ ${args[i]} == -o ]]; then out=${args[i + 1]}; ((i += 2)); else ((i += 1)); fi
done
cat >"$out" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
count_file="${0}.run_count"
n=0
[[ -f $count_file ]] && n=$(<"$count_file")
n=$((n + 1))
printf '%d' "$n" >"$count_file"
if [[ -n ${RUN_LOG:-} ]]; then
    printf 'c\\n' >>"$RUN_LOG"
fi
if [[ -n ${STUB_ECHO_STDIN:-} ]]; then
    cat
    exit 0
fi
if [[ -n ${CLANG_WARMUP_BAD:-} ]] && ((n == 1)); then
    echo "bad"
    exit 0
fi
if [[ -n ${CLANG_BAD_RUN:-} ]] && ((n == CLANG_BAD_RUN)); then
    echo "bad"
    exit 0
fi
if [[ -n ${CLANG_RUN_SPREAD_SLEEP:-} ]] && ((n >= 3)); then
    sleep "$CLANG_RUN_SPREAD_SLEEP"
fi
echo "ok"
EOF
chmod +x "$out"
"""


def write_exec(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


class BenchSh(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        scripts = self.repo / "scripts"
        scripts.mkdir()
        shutil.copy(SCRIPT, scripts)

        hello = self.repo / "bench" / "hello"
        hello.mkdir(parents=True)
        (hello / "main.sisu").write_text('fn main() { print("ok") }\n', encoding="utf-8")
        (hello / "main.c").write_text("int main(void) { return 0; }\n", encoding="utf-8")

        self.bin_dir = self.repo / "bin"
        self.sys_bin = self.repo / "sys_bin"
        self.bin_dir.mkdir()
        self.sys_bin.mkdir()
        for tool in TOOLS:
            found = shutil.which(tool)
            assert found is not None, f"missing required tool {tool}"
            (self.sys_bin / tool).symlink_to(found)

        write_exec(self.bin_dir / "taskset", TASKSET_STUB)
        write_exec(self.bin_dir / "cargo", CARGO_STUB)
        write_exec(self.bin_dir / "strip", STRIP_STUB)
        write_exec(self.bin_dir / "lscpu", LSCPU_STUB)
        write_exec(self.repo / "target" / "release" / "sisu", SISU_STUB)

        self.sysfs = self.repo / "sys"
        self.proc_loadavg = self.repo / "loadavg"
        self.proc_loadavg.write_text("0.10 0.20 0.30 1/100 123\n", encoding="utf-8")
        self.set_cpu_topology("0-7", "8-15")
        self.set_sysfs_cpu(2)

        self.taskset_log = self.repo / "taskset.log"
        self.cargo_log = self.repo / "cargo.log"
        self.build_log = self.repo / "build.log"

        git = ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*git[:3], "init", "-q"], check=True, env=ENV)
        (self.repo / ".gitignore").write_text("bin/\nsys_bin/\ntarget/\n", encoding="utf-8")
        subprocess.run(
            [*git, "add", "scripts/bench.sh", "bench/hello", ".gitignore"], check=True, env=ENV
        )
        subprocess.run([*git, "commit", "-q", "-m", "base"], check=True, env=ENV)

    def set_cpu_topology(self, core_cpus: str, atom_cpus: str) -> None:
        (self.sysfs / "devices" / "cpu_core").mkdir(parents=True, exist_ok=True)
        (self.sysfs / "devices" / "cpu_atom").mkdir(parents=True, exist_ok=True)
        (self.sysfs / "devices" / "cpu_core" / "cpus").write_text(
            core_cpus + "\n", encoding="utf-8"
        )
        (self.sysfs / "devices" / "cpu_atom" / "cpus").write_text(
            atom_cpus + "\n", encoding="utf-8"
        )

    def set_sysfs_cpu(
        self,
        cpu: int,
        *,
        governor: str = "performance",
        no_turbo: str = "0",
        siblings: str = "2-3",
    ) -> None:
        cpu_dir = self.sysfs / "devices" / "system" / "cpu" / f"cpu{cpu}"
        (cpu_dir / "cpufreq").mkdir(parents=True, exist_ok=True)
        (cpu_dir / "topology").mkdir(parents=True, exist_ok=True)
        (cpu_dir / "cpufreq" / "scaling_governor").write_text(governor + "\n", encoding="utf-8")
        (cpu_dir / "topology" / "thread_siblings_list").write_text(
            siblings + "\n", encoding="utf-8"
        )
        pstate = self.sysfs / "devices" / "system" / "cpu" / "intel_pstate"
        pstate.mkdir(parents=True, exist_ok=True)
        (pstate / "no_turbo").write_text(no_turbo + "\n", encoding="utf-8")

    def base_env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = dict(
            ENV,
            PATH=f"{self.bin_dir}:{self.sys_bin}",
            SYSFS_ROOT=str(self.sysfs),
            PROC_LOADAVG=str(self.proc_loadavg),
            TASKSET_LOG=str(self.taskset_log),
            CARGO_LOG=str(self.cargo_log),
            BUILD_LOG=str(self.build_log),
            RUNS="1",
            BENCH_CPU="2",
        )
        if extra:
            env.update(extra)
        return env

    def run_bench(
        self, *args: str, extra: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", "scripts/bench.sh", *args],
            cwd=self.repo,
            capture_output=True,
            stdin=subprocess.DEVNULL,
            text=True,
            env=self.base_env(extra),
            check=False,
        )

    def run_helper(self, snippet: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", "-c", f"source scripts/bench.sh; {snippet}"],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=self.base_env(),
            check=False,
        )

    def test_runs_should_reject_even_zero_and_non_numeric_values(self) -> None:
        for bad in ("0", "2", "4", "-3", "abc", "3.5"):
            with self.subTest(runs=bad):
                res = self.run_bench("hello", extra={"RUNS": bad})
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("RUNS", res.stderr)
                self.assertFalse(self.cargo_log.exists())

    def test_allocators_should_reject_unknown_and_whitespace_values(self) -> None:
        for bad in ("bogus", "mimalloc bogus", "   "):
            with self.subTest(allocators=bad):
                res = self.run_bench("hello", extra={"ALLOCATORS": bad})
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("ALLOCATORS", res.stderr)
                self.assertFalse(self.cargo_log.exists())

    def test_cpu_in_list_should_parse_singles_ranges_and_comma_lists(self) -> None:
        cases = [
            ("0", "0-15", 0),
            ("15", "0-15", 0),
            ("16", "0-15", 1),
            ("4", "0,2-5,8,10-12", 0),
            ("8", "0,2-5,8,10-12", 0),
            ("9", "0,2-5,8,10-12", 1),
            ("2", "", 1),
        ]
        checks = "; ".join(
            f"cpu_in_list {cpu} '{cpulist}' && rc=0 || rc=$?; "
            f"[[ $rc -eq {expected} ]] || {{ echo 'mismatch {cpu} {cpulist}'; exit 1; }}"
            for cpu, cpulist, expected in cases
        )
        res = self.run_helper(checks)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_bench_should_refuse_ecore_unless_allow_ecore_is_set(self) -> None:
        self.set_cpu_topology("0-7", "8,10-15")
        self.set_sysfs_cpu(10)
        blocked = self.run_bench("hello", extra={"BENCH_CPU": "10"})
        self.assertEqual(blocked.returncode, 1)
        self.assertIn("E-core", blocked.stderr)
        self.assertIn("ALLOW_ECORE=1", blocked.stderr)
        self.assertFalse(self.cargo_log.exists())

        allowed = self.run_bench("hello", extra={"BENCH_CPU": "10", "ALLOW_ECORE": "1"})
        self.assertEqual(allowed.returncode, 0, allowed.stderr)
        self.assertIn("Host CPU 10: core E-core", allowed.stdout)

    def test_bench_should_pin_builds_and_runs_with_taskset(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        res = self.run_bench("hello", extra={"RUNS": "1", "BENCH_CPU": "3"})
        self.assertEqual(res.returncode, 0, res.stderr)
        taskset_lines = self.taskset_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(taskset_lines), 8, taskset_lines)
        sisu_builds = [line for line in taskset_lines if "target/release/sisu build" in line]
        clang_builds = [line for line in taskset_lines if " clang " in line]
        sisu_runs = [
            line
            for line in taskset_lines
            if "hello/sisu/main" in line and "target/release/sisu build" not in line
        ]
        clang_runs = [
            line for line in taskset_lines if "hello/c/main" in line and " clang " not in line
        ]
        self.assertEqual(len(sisu_builds), 2)
        self.assertEqual(len(clang_builds), 2)
        self.assertEqual(len(sisu_runs), 2)
        self.assertEqual(len(clang_runs), 2)
        for line in taskset_lines:
            self.assertTrue(line.startswith("taskset -c 3 "), line)

    def test_bench_should_discard_warmup_build_and_run(self) -> None:
        res = self.run_bench("hello", extra={"RUNS": "3"})
        self.assertEqual(res.returncode, 0, res.stderr)
        builds = self.build_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(builds), 4)
        sisu_dir = self.repo / "target" / "bench" / "hello" / "sisu"
        self.assertEqual(
            sorted(p.name for p in sisu_dir.glob("compile.*")),
            ["compile.1", "compile.2", "compile.3"],
        )
        self.assertEqual(
            sorted(p.name for p in sisu_dir.glob("wall.*")),
            ["wall.1", "wall.2", "wall.3"],
        )
        self.assertEqual((sisu_dir / "main.run_count").read_text(encoding="utf-8"), "4")

    def test_bench_should_stop_when_warmup_stdout_differs(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        bad = self.run_bench("hello", extra={"RUNS": "1", "CLANG_WARMUP_BAD": "1"})
        self.assertEqual(bad.returncode, 1)
        self.assertIn("hello/c printed something other than the Sisu version", bad.stderr)
        self.assertFalse((self.repo / "target" / "bench" / "hello" / "c" / "time.1").exists())

    def test_summarize_should_handle_spread_threshold_and_zero_min_guard(self) -> None:
        cases = [
            ("0.100\n0.101\n0.102\n", "0.100 0.101 0"),
            ("1.000\n1.015\n1.030\n", "1.000 1.015 0"),
            ("1.000\n1.015\n1.031\n", "1.000 1.015 1"),
            ("0.000\n0.000\n0.000\n", "0.000 0.000 0"),
            ("0.000\n0.000\n0.001\n", "0.000 0.000 1"),
        ]
        checks = []
        for idx, (values, expected) in enumerate(cases):
            f = self.repo / f"vals_{idx}.txt"
            f.write_text(values, encoding="utf-8")
            checks.append(
                f'got=$(summarize {f}); [[ "$got" == "{expected}" ]] || '
                f"{{ echo 'case {idx}: '$got; exit 1; }}"
            )
        res = self.run_helper("; ".join(checks))
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_bench_should_mark_spread_cleanly_and_sort_by_min(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        res = self.run_bench(
            "hello",
            extra={
                "RUNS": "3",
                "SISU_RUN_STEADY_SLEEP": "0.02",
                "SISU_RUN_SPREAD_SLEEP": "0.06",
                "SISU_BUILD_SPREAD_SLEEP": "0.06",
                "CLANG_RUN_SPREAD_SLEEP": "0.06",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("'*' marks spread > 3%", res.stdout)
        header = "| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |"
        self.assertIn(header, res.stdout)
        lines = res.stdout.splitlines()
        header_idx = lines.index(header)
        data_rows = lines[header_idx + 2 : header_idx + 4]
        self.assertTrue(data_rows[0].startswith("| C |"), data_rows)
        self.assertTrue(data_rows[1].startswith("| **Sisu** |"), data_rows)
        self.assertNotIn("***", data_rows[1])
        c_cells = [c.strip() for c in data_rows[0].strip("| ").split("|")]
        self.assertRegex(c_cells[2], r"^\d+\.\d{3} \*$")
        sisu_cells = [c.strip() for c in data_rows[1].strip("| ").split("|")]
        self.assertRegex(sisu_cells[2], r"^\*\*\d+\.\d{3}\*\* \*$")
        self.assertRegex(sisu_cells[6], r"^\*\*\d+\.\d{3}\*\* \*$")
        self.assertLess(float(sisu_cells[2].strip("* ")), float(c_cells[2].strip("* ")))

    def test_bench_should_support_opt_in_system_allocator(self) -> None:
        both = self.run_bench("hello", extra={"ALLOCATORS": "mimalloc system"})
        self.assertEqual(both.returncode, 0, both.stderr)
        cargo_call = self.cargo_log.read_text(encoding="utf-8").strip()
        self.assertIn("-p sisu-runtime-mimalloc", cargo_call)
        self.assertIn("-p sisu-runtime-system", cargo_call)
        builds = self.build_log.read_text(encoding="utf-8")
        self.assertIn("--allocator system", builds)
        self.assertIn("| **Sisu** |", both.stdout)
        self.assertIn("| **Sisu (system)** |", both.stdout)
        self.assertIn("- sisu build -O2 --codegen-units 1 (LLVM 23)", both.stdout)
        self.assertIn(
            "- sisu build -O2 --codegen-units 1 --allocator system (LLVM 23)", both.stdout
        )

        self.cargo_log.unlink()
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        sys_only = self.run_bench("hello", extra={"ALLOCATORS": "system"})
        self.assertEqual(sys_only.returncode, 0, sys_only.stderr)
        cargo_only = self.cargo_log.read_text(encoding="utf-8").strip()
        self.assertNotIn("sisu-runtime-mimalloc", cargo_only)
        self.assertIn("-p sisu-runtime-system", cargo_only)
        self.assertNotIn("| **Sisu** |", sys_only.stdout)
        self.assertIn("| **Sisu (system)** |", sys_only.stdout)
        self.assertIn("| C |", sys_only.stdout)
        self.assertNotIn("- sisu build -O2 --codegen-units 1 (LLVM 23)", sys_only.stdout)
        self.assertIn(
            "- sisu build -O2 --codegen-units 1 --allocator system (LLVM 23)", sys_only.stdout
        )

    def test_bench_should_exit_nonzero_when_compiler_fails_in_build(self) -> None:
        write_exec(
            self.repo / "target" / "release" / "sisu",
            """#!/usr/bin/env bash
set -euo pipefail
out=""
args=("$@")
i=0
while ((i < ${#args[@]})); do
    if [[ ${args[i]} == -o ]]; then out=${args[i + 1]}; ((i += 2)); else ((i += 1)); fi
done
if [[ -f $out ]]; then exit 2; fi
printf '#!/usr/bin/env bash\\necho ok\\n' >"$out"
chmod +x "$out"
""",
        )
        res = self.run_bench("hello", extra={"RUNS": "1"})
        self.assertEqual(res.returncode, 2)

    def test_bench_should_normalize_leading_zeros_in_runs_and_cpu(self) -> None:
        res = self.run_bench("hello", extra={"RUNS": "01", "BENCH_CPU": "02"})
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("Min and median of 1 ABBA-interleaved timed runs", res.stdout)
        self.assertIn("Host CPU 2: core P-core, governor performance", res.stdout)
        self.assertTrue(self.taskset_log.read_text(encoding="utf-8").startswith("taskset -c 2 "))

    def test_bench_should_print_host_metadata_and_start_end_loadavg(self) -> None:
        self.set_sysfs_cpu(2, governor="powersave", no_turbo="1", siblings="2-3")
        res = self.run_bench(
            "hello",
            extra={"LOADAVG_AFTER_CARGO": "1.23 0.50 0.25 2/100 456"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        out = res.stdout
        self.assertIn(
            "Host CPU 2: core P-core, governor powersave, turbo off (no_turbo=1), SMT siblings 2-3.",
            out,
        )
        start_pos = out.index("Start loadavg: 0.10 0.20 0.30 1/100 123")
        table_pos = out.index("### hello")
        end_pos = out.index("End loadavg: 1.23 0.50 0.25 2/100 456")
        self.assertLess(start_pos, table_pos)
        self.assertLess(table_pos, end_pos)

    def test_bench_should_interleave_runs_in_abba_order(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        run_log = self.repo / "run.log"
        res = self.run_bench("hello", extra={"RUNS": "3", "RUN_LOG": str(run_log)})
        self.assertEqual(res.returncode, 0, res.stderr)
        runs = run_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(runs[:2], ["sisu", "c"])
        self.assertEqual(runs[2:], ["sisu", "c", "c", "sisu", "sisu", "c"])

    def test_bench_should_reverse_three_languages_on_even_rounds(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        write_exec(
            self.bin_dir / "rustc",
            CLANG_STUB.replace("printf 'c\\n'", "printf 'rust\\n'"),
        )
        (self.repo / "bench" / "hello" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
        run_log = self.repo / "run.log"
        res = self.run_bench("hello", extra={"RUNS": "3", "RUN_LOG": str(run_log)})
        self.assertEqual(res.returncode, 0, res.stderr)
        runs = run_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(runs[:3], ["sisu", "c", "rust"])
        self.assertEqual(
            runs[3:],
            ["sisu", "c", "rust", "rust", "c", "sisu", "sisu", "c", "rust"],
        )

    def test_bench_should_print_stdout_sha256_and_keep_reference_immutable(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        res = self.run_bench("hello", extra={"RUNS": "1"})
        self.assertEqual(res.returncode, 0, res.stderr)
        expected = hashlib.sha256(b"ok\n").hexdigest()
        heading_pos = res.stdout.index("### hello")
        hash_pos = res.stdout.index(f"Stdout SHA-256: {expected}")
        table_pos = res.stdout.index("| Language |")
        self.assertLess(heading_pos, hash_pos)
        self.assertLess(hash_pos, table_pos)
        ref_file = self.repo / "target" / "bench" / "hello" / "reference.stdout"
        self.assertEqual(ref_file.read_text(encoding="utf-8"), "ok\n")

    def test_bench_should_fail_before_cargo_build_when_gen_input_python_is_missing(self) -> None:
        stdin_bench = self.repo / "bench" / "needs_py"
        stdin_bench.mkdir(parents=True)
        (stdin_bench / "main.sisu").write_text("fn main() {}\n", encoding="utf-8")
        (stdin_bench / "gen_input.py").write_text("pass\n", encoding="utf-8")
        res = self.run_bench("needs_py", extra={"PYTHON": "no_such_python"})
        self.assertEqual(res.returncode, 1)
        self.assertIn("requires 'no_such_python' on PATH", res.stderr)
        self.assertFalse(self.cargo_log.exists())

    def test_bench_should_fail_when_reversed_round_or_sisu_stdout_differs(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        for label, extra, expected in (
            (
                "clang_round_2",
                {"CLANG_BAD_RUN": "3"},
                "hello/c printed something other than the Sisu version",
            ),
            (
                "sisu_round_2",
                {"SISU_BAD_RUN": "3"},
                "hello/sisu printed something other than the reference output",
            ),
            (
                "sisu_system_round_2",
                {"ALLOCATORS": "system", "SISU_BAD_RUN": "3"},
                "hello/sisu_system printed something other than the reference output",
            ),
        ):
            with self.subTest(case=label):
                res = self.run_bench("hello", extra={"RUNS": "3", **extra})
                self.assertEqual(res.returncode, 1)
                self.assertIn(expected, res.stderr)

    def test_bench_should_generate_and_feed_stdin_fixture(self) -> None:
        write_exec(self.bin_dir / "clang", CLANG_STUB)
        stdin_bench = self.repo / "bench" / "stdin_echo"
        stdin_bench.mkdir(parents=True)
        (stdin_bench / "main.sisu").write_text("fn main() {}\n", encoding="utf-8")
        (stdin_bench / "main.c").write_text("int main(void) { return 0; }\n", encoding="utf-8")
        (stdin_bench / "main.py").write_text(
            "import sys\nsys.stdout.write(sys.stdin.read())\n", encoding="utf-8"
        )
        gen_count = self.repo / "gen.count"
        (stdin_bench / "gen_input.py").write_text(
            "import argparse\n"
            "from pathlib import Path\n"
            "p = argparse.ArgumentParser()\n"
            "p.add_argument('--out', required=True)\n"
            "args = p.parse_args()\n"
            "Path(args.out).write_text('line1\\nline2\\n', encoding='utf-8')\n"
            f"c = Path({str(gen_count)!r})\n"
            "n = int(c.read_text(encoding='utf-8')) if c.exists() else 0\n"
            "c.write_text(str(n + 1), encoding='utf-8')\n",
            encoding="utf-8",
        )
        res = self.run_bench(
            "stdin_echo",
            extra={"RUNS": "1", "STUB_ECHO_STDIN": "1", "PYTHON": sys.executable},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(gen_count.read_text(encoding="utf-8"), "1")
        expected = hashlib.sha256(b"line1\nline2\n").hexdigest()
        self.assertIn(f"Stdout SHA-256: {expected}", res.stdout)


if __name__ == "__main__":
    unittest.main()
