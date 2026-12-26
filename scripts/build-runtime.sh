#!/usr/bin/env bash
# Builds the two runtime archives, sisu-runtime-mimalloc and
# sisu-runtime-system, for the end-to-end tests: the nextest setup script.
# Under scripts/coverage.sh it builds them without instrumentation, in their
# own target directory, and copies them next to the instrumented sisu. The
# test build shares sisu's target directory and has already put instrumented
# archives there, which cargo would consider fresh.
#   scripts/build-runtime.sh
set -euo pipefail

# Not git rev-parse: cargo-mutants runs this in a copy of the tree without .git.
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target_dir=${CARGO_TARGET_DIR:-$PWD/target}
[[ $target_dir = /* ]] || target_dir="$PWD/$target_dir"
if [[ -z ${SISU_COVERAGE_TARGET_DIR:-} ]]; then
	# A bare cargo llvm-cov run would leave an instrumented runtime in target/debug.
	[[ -z ${CARGO_LLVM_COV:-} ]] || {
		echo "build-runtime: run coverage through scripts/coverage.sh, not cargo llvm-cov directly" >&2
		exit 1
	}
	cargo build --quiet -p sisu-runtime-mimalloc -p sisu-runtime-system
	runtime_dir="$target_dir/debug"
else
	# cargo-llvm-cov instruments through RUSTC_WRAPPER, so a build without it is plain.
	env -u RUSTC_WRAPPER -u __CARGO_LLVM_COV_RUSTC_WRAPPER \
		cargo build --quiet -p sisu-runtime-mimalloc -p sisu-runtime-system \
		--target-dir "$target_dir/llvm-cov-runtime"
	runtime_dir="$SISU_COVERAGE_TARGET_DIR/debug"
	for archive in libsisu_runtime_mimalloc.a libsisu_runtime_system.a; do
		# --remove-destination: cargo hardlinks the old file to its copy in deps/.
		cp --remove-destination "$target_dir/llvm-cov-runtime/debug/$archive" \
			"$runtime_dir/$archive"
	done
fi
if [[ -n ${NEXTEST_ENV:-} && -f "$runtime_dir/libsisu_runtime_mimalloc.a" ]]; then
	printf 'SISU_TEST_RUNTIME_DIR=%s\n' "$runtime_dir" >>"$NEXTEST_ENV"
fi
