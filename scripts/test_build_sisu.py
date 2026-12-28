"""Unit tests for review-sisu's build_sisu.sh: python3 -m unittest discover -s scripts -p 'test_*.py'.

Each test runs the script on a small repository with a fake `cargo` on PATH, so nothing compiles.
"""

import os
import shutil
import stat
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from typing import override

SCRIPT = Path(__file__).resolve().parents[1] / ".agents/skills/review-sisu/scripts/build_sisu.sh"
# A pre-commit hook runs these tests with GIT_DIR and its kin set to the outer repository.
ENV = {
    k: v
    for k, v in os.environ.items()
    if not k.startswith("GIT_")
    and k not in {"LLVM_SYS_231_PREFIX", "SISU_BUILD_CACHE", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"}
}
# The fake cargo counts runs and records its env.
# It writes sisu and both archives from the exported source.
FAKE_CARGO = """#!/usr/bin/env bash
if [[ -n ${FAKE_CARGO_SLEEP:-} ]]; then
  sleep "$FAKE_CARGO_SLEEP"
fi
printf '%s\t%s\n' "$CARGO_TARGET_DIR" "${LLVM_SYS_231_PREFIX:-}" >>"$COUNT"
mkdir -p "$CARGO_TARGET_DIR/debug"
for f in sisu libsisu_runtime_mimalloc.a libsisu_runtime_system.a; do cp version "$CARGO_TARGET_DIR/debug/$f"; done
chmod +x "$CARGO_TARGET_DIR/debug/sisu"
"""


class BuildSisu(unittest.TestCase):
    @override
    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.run_dir = self.repo / "run"
        (self.repo / ".llvm").mkdir()
        bin_dir = self.repo / "fake-bin"
        bin_dir.mkdir()
        cargo = bin_dir / "cargo"
        cargo.write_text(FAKE_CARGO)
        cargo.chmod(cargo.stat().st_mode | stat.S_IXUSR)
        self.env = dict(
            ENV,
            PATH=f"{bin_dir}:{ENV['PATH']}",
            COUNT=str(self.repo / "count"),
            GIT_COMMITTER_DATE="2001-01-01T00:00:00",
        )
        self.git = ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run([*self.git[:3], "init", "-q"], check=True, env=ENV)
        (self.repo / ".gitignore").write_text(".llvm\nfake-bin\nrun\ncount\n.scratch\n")
        for version in ("one", "two"):
            (self.repo / "version").write_text(f"{version}\n")
            subprocess.run([*self.git, "add", "-A"], check=True, env=ENV)
            subprocess.run([*self.git, "commit", "-q", "-m", version], check=True, env=self.env)

    def build(
        self,
        *refs: str,
        run_dir: Path | str | None = None,
        extra_env: dict[str, str] | None = None,
        cwd: Path | None = None,
    ) -> list[str]:
        env = dict(self.env, **(extra_env or {}))
        target_run = run_dir if run_dir is not None else self.run_dir
        return subprocess.run(
            ["bash", str(SCRIPT), str(self.repo), str(target_run), *refs],
            capture_output=True,
            text=True,
            check=True,
            env=env,
            cwd=cwd,
        ).stdout.split()

    def sha(self, ref: str) -> str:
        return subprocess.run(
            [*self.git[:3], "rev-parse", ref], capture_output=True, text=True, check=True, env=ENV
        ).stdout.strip()

    def cargo_calls(self) -> list[tuple[str, str]]:
        count = self.repo / "count"
        if not count.exists():
            return []
        rows: list[tuple[str, str]] = []
        for line in count.read_text().splitlines():
            target, _, prefix = line.partition("\t")
            rows.append((target, prefix))
        return rows

    def runs(self) -> int:
        return len(self.cargo_calls())

    def test_each_commit_should_get_its_own_sisu_and_archives(self) -> None:
        paths = self.build("HEAD~1", "HEAD")
        self.assertEqual(
            paths, [str(self.run_dir / "bin" / self.sha(r) / "sisu") for r in ("HEAD~1", "HEAD")]
        )
        for path, version in zip(paths, ("one", "two"), strict=False):
            for name in ("sisu", "libsisu_runtime_mimalloc.a", "libsisu_runtime_system.a"):
                self.assertEqual((Path(path).parent / name).read_text(), f"{version}\n")

    def test_a_commit_built_before_should_not_build_again(self) -> None:
        # Disable the shared cache so this test pins the per-RUN bin skip.
        no_cache = {"SISU_BUILD_CACHE": "none"}
        self.build("HEAD", extra_env=no_cache)
        self.build("HEAD", "HEAD", extra_env=no_cache)
        self.assertEqual(self.runs(), 1)

    def test_separate_runs_should_reuse_cached_binaries_and_target_dir(self) -> None:
        run1 = self.repo / "run1"
        run2 = self.repo / "run2"
        paths1 = self.build("HEAD", run_dir=run1)
        paths2 = self.build("HEAD", run_dir=run2)
        self.assertEqual(self.runs(), 1)
        self.assertEqual(
            Path(self.cargo_calls()[0][0]).resolve(),
            (self.repo / ".scratch/review-build-cache/target").resolve(),
        )
        self.assertEqual(paths1, [str(run1 / "bin" / self.sha("HEAD") / "sisu")])
        self.assertEqual(paths2, [str(run2 / "bin" / self.sha("HEAD") / "sisu")])
        # Copies stay inside RUN so sandboxed reviewers can read and execute them.
        for name in ("sisu", "libsisu_runtime_mimalloc.a", "libsisu_runtime_system.a"):
            artifact = Path(paths2[0]).parent / name
            self.assertFalse(artifact.is_symlink())
            self.assertEqual(artifact.read_text(), "two\n")

    def test_build_cache_env_should_override_or_disable_shared_cache(self) -> None:
        custom = self.repo / "custom-cache"
        self.build("HEAD", run_dir=self.repo / "r1", extra_env={"SISU_BUILD_CACHE": str(custom)})
        self.build("HEAD", run_dir=self.repo / "r2", extra_env={"SISU_BUILD_CACHE": str(custom)})
        self.assertEqual(self.runs(), 1)
        self.assertEqual(Path(self.cargo_calls()[0][0]).resolve(), (custom / "target").resolve())

        r3 = self.repo / "r3"
        r4 = self.repo / "r4"
        self.build("HEAD", run_dir=r3, extra_env={"SISU_BUILD_CACHE": "none"})
        self.build("HEAD", run_dir=r4, extra_env={"SISU_BUILD_CACHE": "none"})
        self.assertEqual(self.runs(), 3)
        self.assertEqual(Path(self.cargo_calls()[1][0]).resolve(), (r3 / "target").resolve())
        self.assertEqual(Path(self.cargo_calls()[2][0]).resolve(), (r4 / "target").resolve())

    def test_relative_paths_should_build_with_and_without_cache(self) -> None:
        work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, work)
        paths_cached = self.build(
            "HEAD",
            run_dir="rel-run-1",
            extra_env={"SISU_BUILD_CACHE": "rel-cache"},
            cwd=work,
        )
        paths_uncached = self.build(
            "HEAD",
            run_dir="rel-run-2",
            extra_env={"SISU_BUILD_CACHE": "none"},
            cwd=work,
        )
        self.assertEqual(self.runs(), 2)
        self.assertEqual((work / paths_cached[0]).read_text(), "two\n")
        self.assertEqual((work / paths_uncached[0]).read_text(), "two\n")
        self.assertTrue((work / "rel-cache/target/debug/sisu").is_file())
        self.assertTrue((work / "rel-run-2/target/debug/sisu").is_file())

    def test_partial_cache_entry_should_rebuild_and_clean_orphaned_tmp(self) -> None:
        cache = self.repo / "partial-cache"
        self.build("HEAD", run_dir=self.repo / "r1", extra_env={"SISU_BUILD_CACHE": str(cache)})
        entries = list((cache / "bin").iterdir())
        self.assertEqual(len(entries), 1)
        entry = entries[0]
        (entry / "libsisu_runtime_system.a").unlink()
        orphan = cache / "bin" / ".tmp.orphaned.99999"
        orphan.mkdir()
        (orphan / "sisu").write_text("stale\n")

        paths = self.build(
            "HEAD", run_dir=self.repo / "r2", extra_env={"SISU_BUILD_CACHE": str(cache)}
        )
        self.assertEqual(self.runs(), 2)
        self.assertEqual(Path(paths[0]).read_text(), "two\n")
        self.assertTrue((entry / "libsisu_runtime_system.a").is_file())
        self.assertFalse(orphan.exists())

    def test_unwritable_cache_should_fall_back_to_run_dir(self) -> None:
        blocker = self.repo / "not-a-dir"
        blocker.write_text("file\n")
        run_dir = self.repo / "fallback-run"
        res = subprocess.run(
            ["bash", str(SCRIPT), str(self.repo), str(run_dir), "HEAD"],
            capture_output=True,
            text=True,
            check=True,
            env=dict(self.env, SISU_BUILD_CACHE=str(blocker / "cache")),
        )
        self.assertEqual(res.stdout.split(), [str(run_dir / "bin" / self.sha("HEAD") / "sisu")])
        self.assertIn("building with no cache", res.stderr)
        self.assertEqual(self.runs(), 1)
        self.assertEqual(Path(self.cargo_calls()[0][0]).resolve(), (run_dir / "target").resolve())

    def test_concurrent_builds_should_share_lock_and_build_once(self) -> None:
        cache = self.repo / "lock-cache"
        run1 = self.repo / "conc1"
        run2 = self.repo / "conc2"
        env = dict(self.env, SISU_BUILD_CACHE=str(cache), FAKE_CARGO_SLEEP="0.4")
        p1 = subprocess.Popen(
            ["bash", str(SCRIPT), str(self.repo), str(run1), "HEAD"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        p2 = subprocess.Popen(
            ["bash", str(SCRIPT), str(self.repo), str(run2), "HEAD"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        out1, err1 = p1.communicate()
        out2, err2 = p2.communicate()
        self.assertEqual(p1.returncode, 0, err1)
        self.assertEqual(p2.returncode, 0, err2)
        self.assertEqual(self.runs(), 1)
        self.assertEqual(Path(out1.strip()).read_text(), "two\n")
        self.assertEqual(Path(out2.strip()).read_text(), "two\n")

    def test_different_llvm_prefix_should_not_reuse_cached_binary(self) -> None:
        self.build(
            "HEAD",
            run_dir=self.repo / "r1",
            extra_env={"LLVM_SYS_231_PREFIX": "/opt/llvm-a"},
        )
        self.build(
            "HEAD",
            run_dir=self.repo / "r2",
            extra_env={"LLVM_SYS_231_PREFIX": "/opt/llvm-a"},
        )
        self.assertEqual(self.runs(), 1)
        self.build(
            "HEAD",
            run_dir=self.repo / "r3",
            extra_env={"LLVM_SYS_231_PREFIX": "/opt/llvm-b"},
        )
        self.assertEqual(self.runs(), 2)
        self.assertEqual(
            [prefix for _, prefix in self.cargo_calls()],
            ["/opt/llvm-a", "/opt/llvm-b"],
        )

    def test_local_llvm_23_should_export_canonical_prefix_and_reuse_symlink(self) -> None:
        real_llvm = self.repo / "real-llvm-23"
        real_llvm.mkdir()
        (self.repo / ".llvm/23").symlink_to(real_llvm)
        self.build("HEAD", run_dir=self.repo / "r1")
        self.build(
            "HEAD",
            run_dir=self.repo / "r2",
            extra_env={"LLVM_SYS_231_PREFIX": str(real_llvm.resolve())},
        )
        self.assertEqual(self.runs(), 1)
        self.assertEqual(self.cargo_calls()[0][1], str(real_llvm.resolve()))

    def test_stale_cache_entries_should_be_pruned_and_hits_refreshed(self) -> None:
        cache = self.repo / "prune-cache"
        self.build("HEAD~1", run_dir=self.repo / "r1", extra_env={"SISU_BUILD_CACHE": str(cache)})
        entries = list((cache / "bin").iterdir())
        self.assertEqual(len(entries), 1)
        entry_one = entries[0]
        old = time.time() - 8 * 86400
        os.utime(entry_one, (old, old))
        # A cache hit refreshes mtime, so a later miss keeps entry_one alive.
        self.build("HEAD~1", run_dir=self.repo / "r2", extra_env={"SISU_BUILD_CACHE": str(cache)})
        self.build("HEAD", run_dir=self.repo / "r3", extra_env={"SISU_BUILD_CACHE": str(cache)})
        self.assertTrue(entry_one.exists())
        # Aging entry_one without hitting it lets the next build prune it.
        os.utime(entry_one, (old, old))
        self.build(
            "HEAD",
            run_dir=self.repo / "r4",
            extra_env={"SISU_BUILD_CACHE": str(cache), "LLVM_SYS_231_PREFIX": "/opt/llvm-other"},
        )
        self.assertFalse(entry_one.exists())

    def test_piped_bash_invocation_should_build_and_cache(self) -> None:
        script_bytes = SCRIPT.read_bytes()
        run1 = self.repo / "pipe1"
        run2 = self.repo / "pipe2"
        for run_dir in (run1, run2):
            res = subprocess.run(
                ["bash", "-s", "--", str(self.repo), str(run_dir), "HEAD"],
                input=script_bytes,
                capture_output=True,
                check=True,
                env=self.env,
            )
            self.assertEqual(
                res.stdout.decode().split(), [str(run_dir / "bin" / self.sha("HEAD") / "sisu")]
            )
        self.assertEqual(self.runs(), 1)

    def test_the_export_should_be_newer_than_the_commit(self) -> None:
        # git archive dates each file 2001 here, which cargo would take as older than its last build.
        self.build("HEAD")
        cached_src = self.repo / ".scratch/review-build-cache/src/version"
        self.assertGreater(cached_src.stat().st_mtime, 978307200 + 86400)

    def test_worktree_should_fall_back_to_main_llvm_or_env_and_fail_when_missing(self) -> None:
        wt = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, wt, ignore_errors=True)
        subprocess.run(
            [*self.git[:3], "worktree", "add", "--detach", "-q", str(wt), "HEAD"],
            check=True,
            env=ENV,
        )
        self.addCleanup(
            subprocess.run,
            [*self.git[:3], "worktree", "remove", "--force", str(wt)],
            check=False,
            capture_output=True,
            env=ENV,
        )
        self.assertFalse((wt / ".llvm").exists())

        # Case 1: worktree without .llvm falls back to the main checkout's .llvm and shared cache.
        run1 = wt / "run1"
        res1 = subprocess.run(
            ["bash", str(SCRIPT), str(wt), str(run1), "HEAD"],
            capture_output=True,
            text=True,
            check=False,
            env=self.env,
        )
        self.assertEqual(res1.returncode, 0, res1.stderr)
        cache_src = self.repo / ".scratch/review-build-cache/src"
        self.assertTrue((cache_src / ".llvm").is_symlink())
        self.assertEqual((cache_src / ".llvm").resolve(), (self.repo / ".llvm").resolve())
        self.assertTrue((self.repo / ".scratch/review-build-cache/bin").is_dir())
        self.assertFalse((wt / ".scratch").exists())

        # Case 2: neither checkout has .llvm, LLVM_SYS_231_PREFIX is set -> no dangling symlink.
        shutil.rmtree(self.repo / ".llvm")
        run2 = wt / "run2"
        res2 = subprocess.run(
            ["bash", str(SCRIPT), str(wt), str(run2), "HEAD"],
            capture_output=True,
            text=True,
            check=False,
            env=dict(self.env, LLVM_SYS_231_PREFIX="/opt/llvm-23"),
        )
        self.assertEqual(res2.returncode, 0, res2.stderr)
        self.assertFalse((cache_src / ".llvm").is_symlink())
        self.assertFalse((cache_src / ".llvm").exists())

        # Case 3: neither checkout has .llvm and LLVM_SYS_231_PREFIX is unset -> fails clearly.
        run3 = wt / "run3"
        res3 = subprocess.run(
            ["bash", str(SCRIPT), str(wt), str(run3), "HEAD"],
            capture_output=True,
            text=True,
            check=False,
            env=self.env,
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn(".llvm", res3.stderr)
        self.assertIn("LLVM_SYS_231_PREFIX", res3.stderr)
        self.assertFalse((run3 / "src/.llvm").is_symlink())


if __name__ == "__main__":
    unittest.main()
