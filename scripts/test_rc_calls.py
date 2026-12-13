"""Unit tests for `scripts/rc-calls.sh` and the bounds step of `compile-speed.yml`.

Run them with: `python3 -m unittest discover -s scripts -p 'test_rc_calls.py' -v`.
Each test copies `scripts/rc-calls.sh` into a temporary repository with stub `sisu` scripts so
no real compiler build runs.
"""

import os
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import override

from test_nightly_workflow import jobs, run_lines, steps, uses

SCRIPT = Path(__file__).resolve().parent / "rc-calls.sh"
WORKFLOW = Path(__file__).resolve().parent.parent / ".github" / "workflows" / "compile-speed.yml"
# Strip GIT_* and LLVM_SYS_231_PREFIX so hook or shell environments do not leak into temp repos.
ENV = {
    k: v for k, v in os.environ.items() if not k.startswith("GIT_") and k != "LLVM_SYS_231_PREFIX"
}


def write_executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/usr/bin/env bash\n" + body, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


class RcCallsTests(unittest.TestCase):
    @override
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name)
        self.script = self.repo / "scripts" / "rc-calls.sh"
        self.script.parent.mkdir(parents=True)
        shutil.copy2(SCRIPT, self.script)
        for rel in (
            "crates/sisuc/tests/run/a.sisu",
            "bench/fib/main.sisu",
            "bench/features/slice/main.sisu",
            "selfhost/lexer.sisu",
            "site/programs/demo.sisu",
        ):
            p = self.repo / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text("fn main() {}\n", encoding="utf-8")

    def run_script(
        self, *args: str, extra_env: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[str]:
        env = dict(ENV)
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["bash", str(self.script), *args],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def make_rc_stub(self, name: str, counts: dict[str, int]) -> Path:
        stub = self.repo / "bin" / name
        lines = [
            "set -euo pipefail",
            "[[ $1 == build && $2 == --emit && $3 == ir-raw ]] || exit 2",
            "prog=$4",
        ]
        for prog, n in counts.items():
            calls = "\n".join("  call void @sisu_rc.retain(ptr null)" for _ in range(n))
            lines.append(
                f'if [[ $prog == "{prog}" ]]; then\n'
                f"cat <<'EOF'\n"
                f"define void @main() {{\n"
                f"{calls}\n"
                f"}}\n"
                f"EOF\n"
                f"exit 0\n"
                f"fi"
            )
        lines.append("echo 'define void @main() {}'")
        write_executable(stub, "\n".join(lines) + "\n")
        return stub

    def make_bounds_stub(self, name: str, ir_by_prog: dict[str, str], fail_prog: str = "") -> Path:
        stub = self.repo / "bin" / name
        log = self.repo / "bounds.log"
        lines = [
            "set -euo pipefail",
            "[[ $1 == build && $2 == -O2 && $3 == --emit && $4 == ir ]] || exit 2",
            f'echo "$5" >> "{log}"',
        ]
        if fail_prog:
            lines.append(f'[[ $5 == "{fail_prog}" ]] && {{ echo "compile error" >&2; exit 1; }}')
        for prog, ir in ir_by_prog.items():
            lines.append(f"if [[ $5 == \"{prog}\" ]]; then\ncat <<'EOF'\n{ir}\nEOF\nexit 0\nfi")
        lines.append("printf '; before default<O2>\\n; after default<O2>\\n'")
        write_executable(stub, "\n".join(lines) + "\n")
        return stub

    def test_compare_should_exit_zero_and_print_identical_when_counts_match(self) -> None:
        """GIVEN identical `sisu_rc.*` call counts in base and head binaries
        WHEN `scripts/rc-calls.sh BASE HEAD` runs
        THEN it prints `rc-calls: identical` and exits 0
        """
        counts = {"bench/fib/main.sisu": 2}
        base = self.make_rc_stub("base", counts)
        head = self.make_rc_stub("head", counts)
        res = self.run_script(str(base), str(head))
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout.strip(), "rc-calls: identical")

    def test_compare_should_exit_zero_when_a_count_lowers(self) -> None:
        """GIVEN a head binary with fewer `sisu_rc.*` calls than the base
        WHEN `scripts/rc-calls.sh BASE HEAD` runs
        THEN it reports the lower count without `RAISED` and exits 0
        """
        base = self.make_rc_stub("base", {"bench/fib/main.sisu": 3})
        head = self.make_rc_stub("head", {"bench/fib/main.sisu": 1})
        res = self.run_script(str(base), str(head))
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("bench/fib/main.sisu\t@main\t@sisu_rc.retain\tbase 3 head 1", res.stdout)
        self.assertNotIn("RAISED", res.stdout)

    def test_compare_should_exit_one_when_a_count_rises_without_allow(self) -> None:
        """GIVEN a head binary with more `sisu_rc.*` calls and no allow entry
        WHEN `scripts/rc-calls.sh BASE HEAD` runs
        THEN it flags `RAISED` and exits 1
        """
        base = self.make_rc_stub("base", {"bench/fib/main.sisu": 1})
        head = self.make_rc_stub("head", {"bench/fib/main.sisu": 2})
        res = self.run_script(str(base), str(head))
        self.assertEqual(res.returncode, 1)
        self.assertIn("base 1 head 2  RAISED", res.stdout)

    def test_compare_should_exit_zero_when_a_raised_count_is_allowed(self) -> None:
        """GIVEN a raised `sisu_rc.*` call count listed in `scripts/rc-calls.allow`
        WHEN `scripts/rc-calls.sh BASE HEAD` runs
        THEN it omits `RAISED` and exits 0
        """
        base = self.make_rc_stub("base", {"bench/fib/main.sisu": 1})
        head = self.make_rc_stub("head", {"bench/fib/main.sisu": 2})
        (self.repo / "scripts" / "rc-calls.allow").write_text(
            "bench/fib/main.sisu\t@main\t@sisu_rc.retain\n", encoding="utf-8"
        )
        res = self.run_script(str(base), str(head))
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("base 1 head 2", res.stdout)
        self.assertNotIn("RAISED", res.stdout)

    def test_cli_should_exit_two_on_invalid_arguments(self) -> None:
        """GIVEN invalid argument combinations
        WHEN `scripts/rc-calls.sh` runs
        THEN it prints a usage error and exits 2
        """
        for args in ((), ("one",), ("a", "b", "c"), ("--unknown",), ("--bounds", "")):
            with self.subTest(args=args):
                res = self.run_script(*args)
                self.assertEqual(res.returncode, 2)
                self.assertIn("usage:", res.stderr)

    def test_bounds_should_count_only_after_o2_calls_and_skip_site_programs(self) -> None:
        """GIVEN `-O2` IR with calls before and after `; after default<O2>` and declarations
        WHEN `scripts/rc-calls.sh --bounds SISU` runs
        THEN it counts only post-O2 calls, prints detail lines for non-zero programs, and exits 0
        """
        big_calls = "\n".join(
            "  call void @sisu_panic_bounds(ptr null, i64 0, i64 0, i64 0)" for _ in range(150)
        )
        ir_fib = (
            "; before default<O2>\n"
            "declare void @sisu_panic_bounds(ptr, i64, i64, i64)\n"
            "  call void @sisu_panic_bounds(ptr null, i64 0, i64 0, i64 0)\n"
            "; after default<O2>\n"
            "declare void @sisu_panic_bounds(ptr, i64, i64, i64)\n"
            "  call void @sisu_panic_bounds(ptr null, i64 0, i64 0, i64 0)\n"
            '  tail call void @"sisu_panic_bounds"(ptr null, i64 0, i64 1, i64 1)\n'
        )
        ir_slice = f"; before default<O2>\n; after default<O2>\n{big_calls}\n"
        stub = self.make_bounds_stub(
            "sisu-bounds",
            {
                "bench/fib/main.sisu": ir_fib,
                "bench/features/slice/main.sisu": ir_slice,
                "selfhost/lexer.sisu": "; before default<O2>\n; after default<O2>\n",
            },
        )
        res = self.run_script("--bounds", str(stub))
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(
            res.stdout.splitlines(),
            [
                f"{'bench/fib/main.sisu':<40} 2",
                "  <unknown>\t<unknown>\t2",
                f"{'bench/features/slice/main.sisu':<40} 150",
                "  <unknown>\t<unknown>\t150",
                f"{'selfhost/lexer.sisu':<40} 0",
                f"{'total':<40} 152",
            ],
        )
        scanned = (self.repo / "bounds.log").read_text(encoding="utf-8").splitlines()
        self.assertNotIn("site/programs/demo.sisu", scanned)

    def test_bounds_should_resolve_locations_aggregate_duplicates_and_mark_unknowns(
        self,
    ) -> None:
        """GIVEN post-O2 IR with global strings, quoted names, attributes, and non-global calls
        WHEN `scripts/rc-calls.sh --bounds SISU` runs
        THEN it groups sorted per-function and location counts and marks missing values unknown
        """
        ir_fib = (
            "; before default<O2>\n"
            "; after default<O2>\n"
            '@report.text = private unnamed_addr constant [25 x i8] c"bench/fib/main.sisu:10:5\\00", align 1\n'
            "define void @sisu.work() {\n"
            "  call void @sisu_panic_bounds(ptr nonnull @report.text, i64 24, i64 0, i64 1)\n"
            "  call void @sisu_panic_bounds(ptr nonnull @report.text, i64 24, i64 0, i64 1)\n"
            "  tail call void @sisu_panic_bounds("
            'ptr nonnull captures(address, provenance) @"report.text.2", i64 26, i64 0, i64 1)\n'
            "}\n"
            'define internal fastcc void @"sisu.Stack<char>.pop"() {\n'
            "  call void @sisu_panic_bounds(ptr nonnull @report.text, i64 24, i64 0, i64 1)\n"
            "}\n"
            "define i32 @main() {\n"
            "  call void @sisu_panic_bounds(ptr %p, i64 0, i64 0, i64 0)\n"
            "  call void @sisu_panic_bounds(ptr null, i64 0, i64 0, i64 0)\n"
            "}\n"
            '@"report.text.2" = private unnamed_addr constant [23 x i8] c"\\C3\\A4\\\\22.sisu:20:9\\00", align 1\n'
        )
        stub = self.make_bounds_stub("sisu-bounds-locs", {"bench/fib/main.sisu": ir_fib})
        res = self.run_script("--bounds", str(stub))
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(
            res.stdout.splitlines(),
            [
                f"{'bench/fib/main.sisu':<40} 6",
                '  @"sisu.Stack<char>.pop"\tbench/fib/main.sisu:10:5\t1',
                "  @main\t<unknown>\t2",
                "  @sisu.work\tbench/fib/main.sisu:10:5\t2",
                "  @sisu.work\tä\\22.sisu:20:9\t1",
                f"{'bench/features/slice/main.sisu':<40} 0",
                f"{'selfhost/lexer.sisu':<40} 0",
                f"{'total':<40} 6",
            ],
        )

    def test_bounds_should_exit_two_when_after_o2_marker_is_missing(self) -> None:
        """GIVEN `-O2` IR missing the `; after default<O2>` section marker
        WHEN `scripts/rc-calls.sh --bounds SISU` runs
        THEN it fails with exit code 2 instead of reporting 0
        """
        stub = self.make_bounds_stub(
            "sisu-no-marker",
            {"bench/fib/main.sisu": "; before default<O2>\n"},
        )
        res = self.run_script("--bounds", str(stub))
        self.assertEqual(res.returncode, 2)
        self.assertIn("; after default<O2>", res.stderr)

    def test_bounds_should_exit_two_when_sisu_fails(self) -> None:
        """GIVEN a `sisu` binary that fails on a benchmark program
        WHEN `scripts/rc-calls.sh --bounds SISU` runs
        THEN it fails with exit code 2
        """
        stub = self.make_bounds_stub("sisu-fail", {}, fail_prog="bench/fib/main.sisu")
        res = self.run_script("--bounds", str(stub))
        self.assertEqual(res.returncode, 2)
        self.assertIn("failed on bench/fib/main.sisu", res.stderr)

    def test_missing_parent_directory_should_exit_two(self) -> None:
        """GIVEN a binary path inside a directory that does not exist
        WHEN `scripts/rc-calls.sh` runs in bounds or comparison mode
        THEN it exits with code 2 instead of 1
        """
        missing = str(self.repo / "no-such-dir" / "sisu")
        self.assertEqual(self.run_script("--bounds", missing).returncode, 2)
        self.assertEqual(self.run_script(missing, missing).returncode, 2)

    def test_base_mode_should_short_circuit_clean_head_and_build_cached_base(
        self,
    ) -> None:
        """GIVEN a git repo with an earlier commit, a clean HEAD, and a dirty `crates/` tree
        WHEN `scripts/rc-calls.sh --base` runs with no argument and with an explicit commit
        THEN it skips builds on clean HEAD and builds cached base exports with `.llvm/23`
        """
        git = ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        lib_rs = self.repo / "crates" / "sisuc" / "src" / "lib.rs"
        lib_rs.parent.mkdir(parents=True)
        lib_rs.write_text("// base v1\n", encoding="utf-8")
        (self.repo / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        (self.repo / "Cargo.lock").write_text("# lock\n", encoding="utf-8")
        subprocess.run([*git[:3], "init", "-q", "-b", "main"], check=True, env=ENV)
        subprocess.run([*git, "add", "-A"], check=True, env=ENV)
        subprocess.run([*git, "commit", "-q", "-m", "v1"], check=True, env=ENV)
        c1 = subprocess.run(
            [*git[:3], "rev-parse", "HEAD"], check=True, capture_output=True, text=True, env=ENV
        ).stdout.strip()

        lib_rs.write_text("// head v2\n", encoding="utf-8")
        subprocess.run([*git, "add", "crates/sisuc/src/lib.rs"], check=True, env=ENV)
        subprocess.run([*git, "commit", "-q", "-m", "v2"], check=True, env=ENV)
        c2 = subprocess.run(
            [*git[:3], "rev-parse", "HEAD"], check=True, capture_output=True, text=True, env=ENV
        ).stdout.strip()
        subprocess.run(
            [*git, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True, env=ENV
        )

        cargo_log = self.repo / "cargo.log"
        fake_cargo = self.repo / "bin" / "cargo"
        write_executable(
            fake_cargo,
            f'printf "%s\\t%s\\t%s\\n" "${{CARGO_TARGET_DIR:-target}}" '
            f'"$(cat crates/sisuc/src/lib.rs)" "${{LLVM_SYS_231_PREFIX:-}}" >> "{cargo_log}"\n'
            'out="${CARGO_TARGET_DIR:-target}/release/sisu"\n'
            'mkdir -p "$(dirname "$out")"\n'
            "cat > \"$out\" <<'EOF'\n"
            "#!/usr/bin/env bash\n"
            'echo "define void @main() {}"\n'
            "EOF\n"
            'chmod +x "$out"\n',
        )
        env = {"PATH": f"{self.repo / 'bin'}:{ENV['PATH']}"}

        clean = self.run_script("--base", "", extra_env=env)
        self.assertEqual(clean.returncode, 0, clean.stderr)
        self.assertEqual(clean.stdout.strip(), "rc-calls: identical")
        self.assertFalse(cargo_log.exists())

        lib_rs.write_text("// dirty\n", encoding="utf-8")
        dirty = self.run_script("--base", "", extra_env=env)
        self.assertEqual(dirty.returncode, 0, dirty.stderr)
        self.assertEqual(dirty.stdout.strip(), "rc-calls: identical")
        llvm_prefix = str(self.repo / ".llvm" / "23")
        base_target = str(self.repo / "target" / "rc-calls-base")
        self.assertEqual(
            cargo_log.read_text(encoding="utf-8").splitlines(),
            [
                "target\t// dirty\t",
                f"{base_target}\t// head v2\t{llvm_prefix}",
            ],
        )
        cached_c2 = self.repo / "target" / "rc-calls-base" / "src" / c2
        self.assertTrue((cached_c2 / "crates" / "sisuc" / "src" / "lib.rs").is_file())
        marker = cached_c2 / ".cached"
        marker.write_text("kept\n", encoding="utf-8")

        # Repeating --base on the same SHA reuses the cached export rather than re-extracting.
        dirty_again = self.run_script("--base", "", extra_env=env)
        self.assertEqual(dirty_again.returncode, 0, dirty_again.stderr)
        self.assertTrue(marker.is_file())

        cargo_log.unlink()
        explicit = self.run_script("--base", c1, extra_env=env)
        self.assertEqual(explicit.returncode, 0, explicit.stderr)
        self.assertEqual(explicit.stdout.strip(), "rc-calls: identical")
        self.assertEqual(
            cargo_log.read_text(encoding="utf-8").splitlines(),
            [
                "target\t// dirty\t",
                f"{base_target}\t// base v1\t{llvm_prefix}",
            ],
        )
        self.assertTrue(
            (
                self.repo
                / "target"
                / "rc-calls-base"
                / "src"
                / c1
                / "crates"
                / "sisuc"
                / "src"
                / "lib.rs"
            ).is_file()
        )

        bad_rev = self.run_script("--base", "no-such-commit", extra_env=env)
        self.assertEqual(bad_rev.returncode, 2)
        self.assertIn("git rev-parse failed", bad_rev.stderr)

    def test_compile_speed_workflow_should_run_bounds_report_after_scaling_and_pin_shas(
        self,
    ) -> None:
        """GIVEN `.github/workflows/compile-speed.yml`
        WHEN checked for the bounds step ordering, gating, timeout, and action pins
        THEN `build` has `id: build`, bounds runs atomically after `scaling.py`, and SHAs pin uses
        """
        job = jobs(self, WORKFLOW)["compile-speed"]
        st = steps(job)

        build_hits = [
            step
            for step in st
            if "cargo build --release --locked -p sisuc" in str(step.get("run", ""))
        ]
        self.assertEqual(len(build_hits), 1)
        self.assertEqual(build_hits[0].get("id"), "build")

        scaling_hits = [
            i
            for i, step in enumerate(st)
            if any("scripts/scaling.py" in line for line in run_lines(step))
        ]
        bounds_hits = [
            i
            for i, step in enumerate(st)
            if any(
                "scripts/rc-calls.sh --bounds target/release/sisu" in line
                for line in run_lines(step)
            )
        ]
        self.assertEqual(len(scaling_hits), 1)
        self.assertEqual(len(bounds_hits), 1)
        self.assertGreater(bounds_hits[0], scaling_hits[0])

        bounds_step = st[bounds_hits[0]]
        self.assertEqual(
            bounds_step.get("if"),
            "(success() || failure()) && steps.build.outcome == 'success'",
        )
        self.assertEqual(bounds_step.get("timeout-minutes"), "5")
        self.assertIn(
            "scripts/rc-calls.sh --bounds target/release/sisu > target/bounds-report.tmp"
            " && mv target/bounds-report.tmp target/bounds-report.txt",
            run_lines(bounds_step),
        )

        summary_hits = [step for step in st if step.get("name") == "Summary"]
        self.assertEqual(len(summary_hits), 1)
        self.assertIn(
            'echo "The bounds-check report did not finish."',
            [line.strip() for line in run_lines(summary_hits[0])],
        )

        actions = [ref for ref in uses(job) if not ref.startswith("./")]
        self.assertGreater(len(actions), 0)
        for ref in actions:
            self.assertRegex(ref, r"^[\w./-]+@[0-9a-f]{40}$", ref)


if __name__ == "__main__":
    unittest.main()
