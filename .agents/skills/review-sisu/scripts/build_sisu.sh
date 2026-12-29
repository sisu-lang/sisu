#!/usr/bin/env bash
# Builds sisu at each COMMIT once for a review run, so no reviewer builds it again. Each build
# copies sisu and both runtime archives into RUN/bin/<sha>/, where sisu links them. By default,
# builds reuse a per-clone cache in <main checkout>/.scratch/review-build-cache. Set
# SISU_BUILD_CACHE to move the cache, or to "none" to build inside RUN alone. Prints each sisu path.
#   build_sisu.sh REPO RUN COMMIT...
set -euo pipefail

repo=$1 run=$2
shift 2
common=$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir)
llvm=
if [[ -d $repo/.llvm ]]; then
  llvm=$(readlink -f "$repo/.llvm")
elif [[ -d $common/../.llvm ]]; then
  llvm=$(readlink -f "$common/../.llvm")
elif [[ -z ${LLVM_SYS_231_PREFIX:-} ]]; then
  echo "build_sisu: no .llvm directory in $repo or main checkout, and LLVM_SYS_231_PREFIX is unset" >&2
  exit 1
fi

effective_llvm=${LLVM_SYS_231_PREFIX:-}
if [[ -z $effective_llvm && -n $llvm && -d $llvm/23 ]]; then
  effective_llvm=$(readlink -f "$llvm/23")
fi

cache=${SISU_BUILD_CACHE:-$common/../.scratch/review-build-cache}
if [[ $cache == none ]]; then
  cache=
elif [[ -n $cache ]] && ! {
  mkdir -p "$cache/bin" "$cache/target" 2>/dev/null \
    && [[ -w $cache && -w $cache/bin && -w $cache/target ]]
}; then
  echo "build_sisu: cannot write $cache; building with no cache" >&2
  cache=
fi

# One Python helper handles both cached (fcntl.flock on Linux and macOS) and uncached builds.
BUILD_PY='
"""Build and cache sisu and its runtime archives for one commit."""

import contextlib
import fcntl
import hashlib
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

repo, run_s, cache_s, sha, bin_s, llvm, effective_llvm = sys.argv[1:8]
run_dir = Path(run_s).resolve()
cache_dir = Path(cache_s).resolve() if cache_s else None
bin_dir = Path(bin_s).resolve()
files = ("sisu", "libsisu_runtime_mimalloc.a", "libsisu_runtime_system.a")


def has_entry(directory: Path) -> bool:
    """Tell whether directory holds sisu and both runtime archives."""
    sisu = directory / "sisu"
    return (
        sisu.is_file()
        and os.access(sisu, os.X_OK)
        and all((directory / name).is_file() for name in files[1:])
    )


def copy_entry(src: Path, dst: Path) -> None:
    """Copy the runtime archives and atomically place sisu into dst."""
    dst.mkdir(parents=True, exist_ok=True)
    for name in files[1:]:
        shutil.copy2(src / name, dst / name)
    staged = dst / f".sisu.{os.getpid()}"
    shutil.copy2(src / "sisu", staged)
    staged.replace(dst / "sisu")


def build_into(src_dir: Path, target_dir: Path) -> None:
    """Export sha into src_dir, build sisu and runtimes, and copy outputs into bin_dir."""
    if src_dir.exists():
        shutil.rmtree(src_dir)
    src_dir.mkdir(parents=True, exist_ok=True)
    bin_dir.mkdir(parents=True, exist_ok=True)
    # An export, not a worktree: git worktree add leaves an entry that a sandbox cannot prune.
    with subprocess.Popen(["git", "-C", repo, "archive", sha], stdout=subprocess.PIPE) as arch:
        subprocess.run(["tar", "-x", "-C", str(src_dir)], stdin=arch.stdout, check=True)
        if arch.wait() != 0:
            raise subprocess.CalledProcessError(arch.returncode, arch.args)
    # git archive gives each file the commit time, so an older commit would look fresh to cargo.
    now = time.time()
    for root, _, names in os.walk(src_dir):
        root_path = Path(root)
        for name in names:
            path = root_path / name
            if not path.is_symlink():
                os.utime(path, (now, now))
    if llvm:
        (src_dir / ".llvm").symlink_to(llvm)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir))
    if effective_llvm:
        env["LLVM_SYS_231_PREFIX"] = effective_llvm
    subprocess.run(
        [
            "cargo",
            "build",
            "--quiet",
            "-p",
            "sisuc",
            "-p",
            "sisu-runtime-mimalloc",
            "-p",
            "sisu-runtime-system",
        ],
        cwd=src_dir,
        env=env,
        check=True,
    )
    copy_entry(target_dir / "debug", bin_dir)


if cache_dir is None:
    build_into(run_dir / "src", run_dir / "target")
    sys.exit(0)

cache_bin_root = cache_dir / "bin"
target_dir = cache_dir / "target"
cache_bin_root.mkdir(parents=True, exist_ok=True)
target_dir.mkdir(parents=True, exist_ok=True)
key_parts = (
    sha,
    effective_llvm or llvm,
    os.environ.get("RUSTFLAGS", ""),
    os.environ.get("CARGO_ENCODED_RUSTFLAGS", ""),
    os.environ.get("CC", ""),
)
cache_key = f"{sha}-{hashlib.sha256(chr(10).join(key_parts).encode()).hexdigest()[:12]}"
cache_bin = cache_bin_root / cache_key

with (cache_dir / "build.lock").open("a+") as lock:
    fcntl.flock(lock, fcntl.LOCK_SH)
    if has_entry(cache_bin):
        copy_entry(cache_bin, bin_dir)
        os.utime(cache_bin, None)
        sys.exit(0)
    fcntl.flock(lock, fcntl.LOCK_UN)
    fcntl.flock(lock, fcntl.LOCK_EX)
    if has_entry(cache_bin):
        copy_entry(cache_bin, bin_dir)
        os.utime(cache_bin, None)
        sys.exit(0)
    # Fixed export path inside the locked cache lets cargo keep incremental state across runs.
    build_into(cache_dir / "src", target_dir)
    tmp_dir = cache_bin_root / f".tmp.{cache_key}.{os.getpid()}"
    if tmp_dir.exists():
        shutil.rmtree(tmp_dir)
    copy_entry(bin_dir, tmp_dir)
    if cache_bin.is_symlink() or cache_bin.is_file():
        cache_bin.unlink()
    elif cache_bin.exists():
        shutil.rmtree(cache_bin)
    tmp_dir.rename(cache_bin)
    cutoff = time.time() - 7 * 86400
    for entry in cache_bin_root.iterdir():
        if entry.name == cache_key:
            continue
        with contextlib.suppress(OSError):
            if entry.is_dir() and not entry.is_symlink() and (
                entry.name.startswith(".tmp.") or entry.stat().st_mtime < cutoff
            ):
                shutil.rmtree(entry, ignore_errors=True)
'

for ref in "$@"; do
  sha=$(git -C "$repo" rev-parse --verify "$ref^{commit}")
  bin=$run/bin/$sha
  if [[ ! -x $bin/sisu || ! -f $bin/libsisu_runtime_mimalloc.a || ! -f $bin/libsisu_runtime_system.a ]]; then
    python3 -c "$BUILD_PY" "$repo" "$run" "$cache" "$sha" "$bin" "$llvm" "$effective_llvm"
  fi
  echo "$bin/sisu"
done
