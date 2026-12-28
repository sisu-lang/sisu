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
  effective_llvm=$llvm/23
fi

cache=${SISU_BUILD_CACHE:-$common/../.scratch/review-build-cache}
if [[ $cache == none ]]; then
  cache=
fi

# One Python helper handles both cached (fcntl.flock on Linux and macOS) and uncached builds.
BUILD_PY='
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
run_dir = Path(run_s)
cache_dir = Path(cache_s) if cache_s else None
bin_dir = Path(bin_s)
files = ("sisu", "libsisu_runtime_mimalloc.a", "libsisu_runtime_system.a")


def has_entry(directory: Path) -> bool:
    return (
        (directory / "sisu").is_file()
        and os.access(directory / "sisu", os.X_OK)
        and all((directory / name).is_file() for name in files[1:])
    )


def copy_entry(src: Path, dst: Path) -> None:
    dst.mkdir(parents=True, exist_ok=True)
    for name in files:
        shutil.copy2(src / name, dst / name)


def build_into(target_dir: Path) -> None:
    src_dir = run_dir / "src"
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
        for name in names:
            path = os.path.join(root, name)
            if not os.path.islink(path):
                os.utime(path, (now, now))
    if llvm:
        os.symlink(llvm, src_dir / ".llvm")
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
    build_into(run_dir / "target")
    sys.exit(0)

cache_bin_root = cache_dir / "bin"
target_dir = cache_dir / "target"
cache_bin_root.mkdir(parents=True, exist_ok=True)
target_dir.mkdir(parents=True, exist_ok=True)
key_src = f"{sha}\n{effective_llvm or llvm}".encode()
cache_key = f"{sha}-{hashlib.sha256(key_src).hexdigest()[:12]}"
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
    build_into(target_dir)
    tmp_dir = cache_bin_root / f".tmp.{cache_key}.{os.getpid()}"
    if tmp_dir.exists():
        shutil.rmtree(tmp_dir)
    copy_entry(bin_dir, tmp_dir)
    tmp_dir.rename(cache_bin)
    cutoff = time.time() - 7 * 86400
    for entry in cache_bin_root.iterdir():
        if entry.name == cache_key or entry.name.startswith(".tmp."):
            continue
        with contextlib.suppress(OSError):
            if entry.is_dir() and not entry.is_symlink() and entry.stat().st_mtime < cutoff:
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
