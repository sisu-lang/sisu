"""Unit tests for footprint_gate.py and the footprint step of compile-speed.yml.

Run them with: `python3 -m unittest discover -s scripts -p 'test_footprint_gate.py' -v`.
Each test uses stub `sisu`, `strip`, `valgrind`, and `time` scripts so no real compiler runs.
"""

import contextlib
import copy
import io
import json
import os
import stat
import tempfile
import unittest
from pathlib import Path
from typing import override
from unittest import mock

import footprint_gate as fg
from test_nightly_workflow import job_map, jobs, run_lines, steps, uses

WORKFLOW = fg.ROOT / ".github" / "workflows" / "compile-speed.yml"
BASELINE = fg.ROOT / "scripts" / "footprint-baseline.json"
LEXER_INPUT = fg.ROOT / "bench" / "features" / "selfhost_lexer" / "input.sisu"

BASE_TOLERANCES = {
    "stripped_bytes": {"percent": 5, "min_delta": 10},
    "peak_rss_kib": {"percent": 20, "min_delta": 50},
    "startup_instructions": {"percent": 15, "min_delta": 0},
}
BASE_METRICS = {
    "hello": {"stripped_bytes": 1000, "peak_rss_kib": 100, "startup_instructions": 200},
    "hello_mimalloc": {"stripped_bytes": 2000},
    "binary_trees": {"stripped_bytes": 1000, "peak_rss_kib": 100},
    "selfhost_lexer": {"stripped_bytes": 1000, "peak_rss_kib": 100},
}


def write_script(path: Path, body: str) -> None:
    path.write_text("#!/bin/sh\n" + body, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


def make_baseline(path: Path) -> Path:
    data = {"tolerances": BASE_TOLERANCES, "metrics": BASE_METRICS}
    path.write_text(json.dumps(data), encoding="utf-8")
    return path


def make_stubs(
    tmp: Path,
    *,
    sizes: dict[str, int],
    rss: dict[str, str],
    callgrind: str | None = "200",
    sisu_fail: str = "",
) -> tuple[str, Path]:
    """Write stub tools in `tmp/bin` and return `(PATH, time_script)`."""
    bin_dir = tmp / "bin"
    bin_dir.mkdir(exist_ok=True)
    log = tmp / "log"
    log.unlink(missing_ok=True)
    sizes_file = tmp / "sizes.txt"
    sizes_file.write_text(
        "".join(f"{name} {val}\n" for name, val in sizes.items()), encoding="utf-8"
    )
    rss_file = tmp / "rss.txt"
    rss_file.write_text("".join(f"{name} {val}\n" for name, val in rss.items()), encoding="utf-8")

    fail_check = f'case "$*" in *"{sisu_fail}"*) echo "build error" >&2; exit 1;; esac\n'
    write_script(
        bin_dir / "sisu",
        f'echo "sisu $*" >> "{log}"\n' + (fail_check if sisu_fail else "") + 'out=""\n'
        'prev=""\n'
        'for arg in "$@"; do\n'
        '  if [ "$prev" = "-o" ]; then out="$arg"; fi\n'
        '  prev="$arg"\n'
        "done\n"
        '[ -n "$out" ] || { echo "missing -o" >&2; exit 2; }\n'
        'printf "#!/bin/sh\\nexit 0\\n" > "$out"\n'
        '/bin/chmod +x "$out"\n',
    )
    write_script(
        bin_dir / "strip",
        f'echo "strip $*" >> "{log}"\n'
        '[ "$1" = "-o" ] && [ $# -eq 3 ] || { echo "bad strip args" >&2; exit 2; }\n'
        'name="${3##*/}"\n'
        f'sz=$(/usr/bin/awk -v k="$name" \'$1 == k {{ print $2 }}\' "{sizes_file}")\n'
        '[ -n "$sz" ] || { echo "missing stub size for $name" >&2; exit 2; }\n'
        '/usr/bin/truncate -s "$sz" "$2"\n',
    )
    cg_line = f'echo "==1== Collected : {callgrind}" >&2\n' if callgrind is not None else ""
    write_script(
        bin_dir / "cargo",
        f'echo "cargo $*" >> "{log}"\n',
    )
    write_script(
        bin_dir / "valgrind",
        f'echo "valgrind $*" >> "{log}"\n'
        '[ "$1 $2" = "--tool=callgrind --callgrind-out-file=/dev/null" ] || exit 2\n' + cg_line,
    )
    time_stub = bin_dir / "time_stub"
    write_script(
        time_stub,
        '[ "$1" = "-f" ] && [ "$2" = "%M" ] && [ "$3" = "-o" ] || exit 2\n'
        'out="$4"; exe="$5"; name="${exe##*/}"\n'
        "stdin_bytes=$(/usr/bin/wc -c)\n"
        f'echo "time $name stdin_bytes=$stdin_bytes" >> "{log}"\n'
        f'echo "time_exe $exe" >> "{log}"\n'
        f'val=$(/usr/bin/awk -v k="$name" \'$1 == k {{ sub(/^[^ ]+ /, ""); print }}\' "{rss_file}")\n'
        'printf "%s\\n" "$val" > "$out"\n',
    )
    return str(bin_dir), time_stub


class FootprintGateTests(unittest.TestCase):
    @override
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.out = self.tmp / "out"
        self.baseline = make_baseline(self.tmp / "baseline.json")

    def run_gate(
        self,
        *,
        sizes: dict[str, int] | None = None,
        rss: dict[str, str] | None = None,
        callgrind: str | None = "230",
        sisu_fail: str = "",
        omit_sisu: bool = False,
    ) -> tuple[int, str, str]:
        default_sizes = {
            "hello": 1050,
            "hello_mimalloc": 2100,
            "binary_trees": 1050,
            "selfhost_lexer": 1050,
        }
        default_rss = {
            "hello": "150",
            "binary_trees": "150",
            "selfhost_lexer": "150",
        }
        path, time_stub = make_stubs(
            self.tmp,
            sizes=sizes or default_sizes,
            rss=rss or default_rss,
            callgrind=callgrind,
            sisu_fail=sisu_fail,
        )
        argv = ["--baseline", str(self.baseline), "--out", str(self.out)]
        if not omit_sisu:
            argv = ["--sisu", f"{path}/sisu", *argv]
        stdout, stderr = io.StringIO(), io.StringIO()
        with (
            mock.patch.object(fg, "TIME", str(time_stub)),
            mock.patch.object(fg, "DEFAULT_SISU", f"{path}/sisu"),
            mock.patch.dict(os.environ, {"PATH": path}),
            contextlib.redirect_stdout(stdout),
            contextlib.redirect_stderr(stderr),
        ):
            code = fg.main(argv)
        return code, stdout.getvalue(), stderr.getvalue()

    def log_lines(self) -> list[str]:
        return (self.tmp / "log").read_text(encoding="utf-8").splitlines()

    def test_gate_should_pass_at_exact_limits_and_write_table_md(self) -> None:
        """GIVEN all metrics equal to their upper limits
        WHEN `footprint_gate.py` runs
        THEN it exits 0, prints `pass`, and writes `table.md`
        """
        code, out, err = self.run_gate()
        self.assertEqual((code, err), (0, ""))
        self.assertNotIn("FAIL", out)
        self.assertIn("pass", out)
        table_md = (self.out / "table.md").read_text(encoding="utf-8")
        self.assertIn("### Footprint ratchet", table_md)
        self.assertIn("| hello (system) stripped bytes | 1,050 | 1,000 | 1,050 | pass |", table_md)
        self.assertIn(
            "| hello (mimalloc) stripped bytes | 2,100 | 2,000 | 2,100 | pass |", table_md
        )
        self.assertIn("| hello (system) startup instructions | 230 | 200 | 230 | pass |", table_md)

    def test_gate_should_fail_when_any_metric_exceeds_limit(self) -> None:
        """GIVEN each metric raised one unit above its limit in turn
        WHEN `footprint_gate.py` runs
        THEN each run exits 1 and marks that row `FAIL`
        """
        base_sizes = {
            "hello": 1050,
            "hello_mimalloc": 2100,
            "binary_trees": 1050,
            "selfhost_lexer": 1050,
        }
        cases: list[tuple[str, dict[str, int] | None, dict[str, str] | None, str | None, str]] = [
            (
                "binary_trees stripped",
                {**base_sizes, "binary_trees": 1051},
                None,
                "230",
                r"binary_trees \(system\) stripped bytes.*1,051.*FAIL",
            ),
            (
                "hello mimalloc stripped",
                {**base_sizes, "hello_mimalloc": 2101},
                None,
                "230",
                r"hello \(mimalloc\) stripped bytes.*2,101.*FAIL",
            ),
            (
                "selfhost_lexer rss",
                None,
                {"hello": "150", "binary_trees": "150", "selfhost_lexer": "151"},
                "230",
                r"selfhost_lexer \(system\) peak RSS \(KiB\).*151.*FAIL",
            ),
            (
                "hello callgrind",
                None,
                None,
                "231",
                r"hello \(system\) startup instructions.*231.*FAIL",
            ),
        ]
        for label, sizes, rss, callgrind, pattern in cases:
            with self.subTest(case=label):
                code, out, err = self.run_gate(sizes=sizes, rss=rss, callgrind=callgrind)
                self.assertEqual((code, err), (1, ""))
                self.assertRegex(out, pattern)
                self.assertRegex((self.out / "table.md").read_text(encoding="utf-8"), pattern)

    def test_gate_should_use_exact_build_flags_and_lexer_stdin(self) -> None:
        """GIVEN the four footprint build targets
        WHEN `footprint_gate.py` runs
        THEN build flags and `selfhost_lexer` stdin match the contract
        """
        code, _, err = self.run_gate()
        self.assertEqual((code, err), (0, ""))
        lines = self.log_lines()
        sisu_calls = [line for line in lines if line.startswith("sisu ")]
        self.assertEqual(len(sisu_calls), 4)
        self.assertIn("build -O2 --codegen-units 1 --allocator system -o", sisu_calls[0])
        self.assertTrue(sisu_calls[0].endswith("bench/hello/main.sisu"))
        self.assertIn("build -O2 --codegen-units 1 -o", sisu_calls[1])
        self.assertNotIn("--allocator", sisu_calls[1])
        self.assertTrue(sisu_calls[1].endswith("bench/hello/main.sisu"))
        self.assertIn("build -O2 --codegen-units 1 --allocator system -o", sisu_calls[2])
        self.assertTrue(sisu_calls[2].endswith("bench/binary_trees/main.sisu"))
        self.assertIn("build -O2 --codegen-units 1 --allocator system -o", sisu_calls[3])
        self.assertTrue(sisu_calls[3].endswith("selfhost/lexer.sisu"))

        time_calls = [line for line in lines if line.startswith("time ")]
        expected_bytes = LEXER_INPUT.stat().st_size
        self.assertEqual(
            time_calls,
            [
                "time hello stdin_bytes=0",
                "time binary_trees stdin_bytes=0",
                f"time selfhost_lexer stdin_bytes={expected_bytes}",
            ],
        )

    def test_gate_should_exit_one_without_table_md_on_tool_failures(self) -> None:
        """GIVEN bad time output, missing callgrind total, or a failing compiler
        WHEN `footprint_gate.py` runs
        THEN each case exits 1 and writes no `table.md`
        """
        cases: list[tuple[str, dict[str, str] | None, str | None, str, str]] = [
            (
                "bad time",
                {"hello": "not-a-number", "binary_trees": "150", "selfhost_lexer": "150"},
                "230",
                "",
                "invalid peak RSS output",
            ),
            ("missing callgrind", None, None, "", "no instruction count"),
            ("sisu failure", None, "230", "binary_trees", "exited with code 1"),
        ]
        for label, rss, callgrind, sisu_fail, expected_err in cases:
            with self.subTest(case=label):
                self.out.mkdir(parents=True, exist_ok=True)
                (self.out / "table.md").write_text("stale\n", encoding="utf-8")
                code, _, err = self.run_gate(rss=rss, callgrind=callgrind, sisu_fail=sisu_fail)
                self.assertEqual(code, 1)
                self.assertIn(expected_err, err)
                self.assertFalse((self.out / "table.md").exists())

    def test_gate_should_exit_one_and_remove_table_md_for_invalid_baseline(self) -> None:
        """GIVEN malformed or invalid baseline JSON files and a stale `table.md`
        WHEN `footprint_gate.py` runs
        THEN each case exits 1, names the bad field on stderr, and removes `table.md`
        """
        no_tolerances = {"metrics": copy.deepcopy(BASE_METRICS)}
        bool_percent = {
            "tolerances": copy.deepcopy(BASE_TOLERANCES),
            "metrics": copy.deepcopy(BASE_METRICS),
        }
        bool_percent["tolerances"]["stripped_bytes"]["percent"] = True
        negative_delta = {
            "tolerances": copy.deepcopy(BASE_TOLERANCES),
            "metrics": copy.deepcopy(BASE_METRICS),
        }
        negative_delta["tolerances"]["stripped_bytes"]["min_delta"] = -1
        missing_lexer = {
            "tolerances": copy.deepcopy(BASE_TOLERANCES),
            "metrics": copy.deepcopy(BASE_METRICS),
        }
        del missing_lexer["metrics"]["selfhost_lexer"]

        cases: list[tuple[str, str, str]] = [
            ("malformed JSON", "{not json", "Expecting property name"),
            ("missing tolerances", json.dumps(no_tolerances), "tolerances"),
            ("boolean percent", json.dumps(bool_percent), "stripped_bytes.percent"),
            ("negative min_delta", json.dumps(negative_delta), "stripped_bytes.min_delta"),
            ("missing selfhost_lexer", json.dumps(missing_lexer), "selfhost_lexer"),
        ]
        for label, raw, expected_err in cases:
            with self.subTest(case=label):
                self.baseline.write_text(raw, encoding="utf-8")
                self.out.mkdir(parents=True, exist_ok=True)
                (self.out / "table.md").write_text("stale\n", encoding="utf-8")
                code, _, err = self.run_gate()
                self.assertEqual(code, 1)
                self.assertIn(expected_err, err)
                self.assertFalse((self.out / "table.md").exists())

    def test_gate_should_build_release_binaries_when_sisu_omitted(self) -> None:
        """GIVEN `--sisu` omitted and a stub `cargo` on `PATH`
        WHEN `footprint_gate.py` runs
        THEN `CARGO_BUILD` builds `sisuc`, `sisu-runtime-system`, and `sisu-runtime-mimalloc`
        """
        code, _, err = self.run_gate(omit_sisu=True)
        self.assertEqual((code, err), (0, ""))
        cargo_calls = [line for line in self.log_lines() if line.startswith("cargo ")]
        self.assertEqual(len(cargo_calls), 1)
        self.assertIn("--release", cargo_calls[0])
        self.assertIn("-p sisuc", cargo_calls[0])
        self.assertIn("-p sisu-runtime-system", cargo_calls[0])
        self.assertIn("-p sisu-runtime-mimalloc", cargo_calls[0])

    def test_gate_should_resolve_relative_out_before_running_tools(self) -> None:
        """GIVEN `--out .` in a temporary working directory
        WHEN `footprint_gate.py` runs
        THEN `/usr/bin/time` and `valgrind` receive an absolute path, not bare `hello`
        """
        work_dir = self.tmp / "workdir"
        work_dir.mkdir()
        self.out = Path()
        with contextlib.chdir(work_dir):
            code, _, err = self.run_gate()
        self.assertEqual((code, err), (0, ""))
        resolved = work_dir.resolve()
        lines = self.log_lines()
        time_exes = [
            line.removeprefix("time_exe ") for line in lines if line.startswith("time_exe ")
        ]
        self.assertEqual(
            time_exes,
            [str(resolved / name) for name in ("hello", "binary_trees", "selfhost_lexer")],
        )
        for exe_path in time_exes:
            self.assertIn(os.sep, exe_path)
            self.assertTrue(Path(exe_path).is_absolute())

        valgrind_calls = [line for line in lines if line.startswith("valgrind ")]
        self.assertEqual(len(valgrind_calls), 1)
        valgrind_exe = valgrind_calls[0].split()[-1]
        self.assertEqual(valgrind_exe, str(resolved / "hello"))
        self.assertIn(os.sep, valgrind_exe)
        self.assertTrue((resolved / "table.md").exists())

    def test_committed_baseline_should_load_and_cover_every_target_metric(self) -> None:
        """GIVEN `scripts/footprint-baseline.json`
        WHEN `load_baseline` parses it
        THEN it validates tolerances and covers every expected program and metric
        """
        tolerances, baselines = fg.load_baseline(BASELINE)
        self.assertEqual(set(tolerances), set(fg.METRIC_LABELS))
        expected_keys = {
            (target.name, metric) for target in fg.TARGETS for metric in target.metrics
        }
        self.assertEqual(set(baselines), expected_keys)
        for key, value in baselines.items():
            self.assertGreater(value, 0, key)

    def test_compile_speed_workflow_should_run_footprint_ratchet(self) -> None:
        """GIVEN `.github/workflows/compile-speed.yml`
        WHEN checked for the footprint step, summary output, and action pins
        THEN it builds `sisu-runtime-system`, runs the gate after scaling, and pins SHAs
        """
        job = jobs(self, WORKFLOW)["compile-speed"]
        self.assertEqual(int(job_map(job)["timeout-minutes"]), 95)
        st = steps(job)

        build_steps = [s for s in st if s.get("id") == "build"]
        self.assertEqual(len(build_steps), 1)
        self.assertIn(
            "cargo build --release --locked -p sisuc -p sisu-runtime-mimalloc -p sisu-runtime-system",
            run_lines(build_steps[0]),
        )

        scaling_idx = next(
            i
            for i, s in enumerate(st)
            if any("scripts/scaling.py" in line for line in run_lines(s))
        )
        fp_hits = [
            i
            for i, s in enumerate(st)
            if any(
                "python3 scripts/footprint_gate.py --sisu target/release/sisu --time-bound 300"
                in line
                for line in run_lines(s)
            )
        ]
        self.assertEqual(len(fp_hits), 1)
        self.assertGreater(fp_hits[0], scaling_idx)
        self.assertEqual(
            st[fp_hits[0]].get("if"),
            "(success() || failure()) && steps.build.outcome == 'success'",
        )

        summary = next(s for s in st if s.get("name") == "Summary")
        summary_text = "\n".join(run_lines(summary))
        self.assertIn("target/footprint/table.md", summary_text)
        self.assertIn('echo "The footprint ratchet did not finish."', summary_text)

        actions = [ref for ref in uses(job) if not ref.startswith("./")]
        self.assertGreater(len(actions), 0)
        for ref in actions:
            self.assertRegex(ref, r"^[\w./-]+@[0-9a-f]{40}$", ref)


if __name__ == "__main__":
    unittest.main()
