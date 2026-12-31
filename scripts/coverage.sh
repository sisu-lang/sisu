#!/usr/bin/env bash
# Measures the coverage of the changes since <base>: by default where HEAD left
# main. On a stacked branch, pass the stage's base so earlier stages stay out.
# It runs the nextest suite under cargo-llvm-cov and honors NEXTEST_PROFILE. Without it, the
# run uses the `ci` profile, whose kills in .config/nextest.toml are sized for coverage.
# It fails only when the instrumented run fails, never on low coverage.
# Branch coverage needs the nightly toolchain that scripts/coverage-toolchain names (the
# `--branch` flag is unstable). When that toolchain is installed, the run measures branches
# with its rustc and the pinned cargo; when it is not installed, or lacks the llvm-tools-preview
# component, the run warns and measures lines only.
# Programs link an uninstrumented runtime (scripts/build-runtime.sh), so the
# runtime's coverage comes from its unit tests only.
# git diff leaves out untracked files, so commit new files or `git add -N`
# them first.
# Before the report it prints `coverage: measured (HEAD <sha>)`, with `with
# uncommitted changes` when the tracked tree differs from HEAD. The review
# script (diff_brief.py --coverage) reads that line to check the commit.
# It checks the tree at the start, and the tree and HEAD at the end: the suffix
# also comes when HEAD changes during the run.
# FILTER=<expr> narrows nextest (`-E`), and non-empty NO_CLEAN skips `cargo llvm-cov clean`.
# Either prints `coverage: partial (FILTER/NO_CLEAN; not for review)` instead of `measured`.
#   scripts/coverage.sh [base]
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
# origin/main, not main: a local main falls behind, and then the range takes in merged work.
base=${1:-$(git merge-base origin/main HEAD)}
base_sha=$(git rev-parse --verify "${base}^{commit}")
head=$(git rev-parse HEAD)
dirty=
[[ -z $(git status --porcelain) ]] || dirty=' with uncommitted changes'
if [[ -n $dirty ]]; then
	echo "coverage: warning: working tree has uncommitted changes; review logs require a clean tree" >&2
fi

target_dir=${CARGO_TARGET_DIR:-$PWD/target}
[[ $target_dir == /* ]] || target_dir="$PWD/$target_dir"

# cargo-llvm-cov passes its target directory to cargo as an argument, so tell
# the nextest setup script (scripts/build-runtime.sh) where sisu will look.
export SISU_COVERAGE_TARGET_DIR="$target_dir/llvm-cov-target"
export NEXTEST_PROFILE="${NEXTEST_PROFILE:-ci}"
out="$target_dir/llvm-cov"

partial=
[[ -n ${FILTER:-} || -n ${NO_CLEAN:-} ]] && partial=yes

if [[ $base_sha != "$head" && -z ${FILTER:-} \
	&& -z $(git diff --no-ext-diff --name-only "$base" -- '*.rs') \
	&& -z $(git ls-files --others --exclude-standard -- '*.rs') ]]; then
	if [[ -n $partial ]]; then
		echo "coverage: partial (FILTER/NO_CLEAN; not for review)"
	else
		[[ $(git rev-parse HEAD) == "$head" ]] || dirty=' with uncommitted changes'
		[[ -z $(git status --porcelain) ]] || dirty=' with uncommitted changes'
		echo "coverage: measured (HEAD $head$dirty)"
	fi
	echo "changed lines: none"
	exit 0
fi

branch=()
# RUSTUP_AUTO_INSTALL=0: rustup must not install the toolchain by itself with its default profile.
# The llvm-cov of the toolchain: without it, cargo-llvm-cov would install the component unasked.
if rustc=$(RUSTUP_AUTO_INSTALL=0 rustup which --toolchain "$(<scripts/coverage-toolchain)" rustc 2>/dev/null) \
	&& [[ -x $("$rustc" --print target-libdir)/../bin/llvm-cov ]]; then
	export RUSTC=$rustc
	branch=(--branch)
else
	echo "coverage: no branch coverage: run \`rustup toolchain install $(<scripts/coverage-toolchain)" \
		"--profile minimal --component llvm-tools-preview\` to measure it" >&2
fi

if [[ -z ${NO_CLEAN:-} ]]; then
	if [[ -n ${RUSTC:-} ]]; then
		rustc_version=$("$RUSTC" -V)
	else
		rustc_version=default
	fi
	stamp=$(
		python3 - "$rustc_version" <<'PY'
import hashlib, pathlib, sys
h = hashlib.sha256()
for name in ("Cargo.lock", "scripts/coverage-toolchain"):
    h.update(name.encode())
    h.update(b"\0")
    p = pathlib.Path(name)
    h.update(b"1" if p.is_file() else b"0")
    if p.is_file():
        h.update(p.read_bytes())
    h.update(b"\0")
h.update(sys.argv[1].encode())
print(h.hexdigest())
PY
	)
	if [[ -d $SISU_COVERAGE_TARGET_DIR ]] \
		&& { [[ ! -f $SISU_COVERAGE_TARGET_DIR/.stamp ]] || [[ $(<"$SISU_COVERAGE_TARGET_DIR/.stamp") != "$stamp" ]]; }; then
		rm -rf "$SISU_COVERAGE_TARGET_DIR"
	fi
	cargo llvm-cov clean --workspace
	mkdir -p "$SISU_COVERAGE_TARGET_DIR"
	printf '%s\n' "$stamp" >"$SISU_COVERAGE_TARGET_DIR/.stamp"
fi
filter='not (package(sisu-runtime) & test(=tests::print_panics_when_standard_output_cannot_be_duplicated))'
[[ -z ${FILTER:-} ]] || filter="(${FILTER}) & $filter"
# This test exhausts file descriptors, so the profiler's "Too many open files"
# line breaks its exact stderr check.
cargo llvm-cov nextest --workspace --locked --no-report "${branch[@]}" \
	--status-level fail \
	-E "$filter"

mkdir -p "$out"
cargo llvm-cov report "${branch[@]}" --json --output-path "$out/coverage.json"
cargo llvm-cov report "${branch[@]}" --lcov --output-path "$out/lcov.info"
# Clean raw profiles after the report so worktrees do not keep tens of gigabytes of `.profraw`
# files. Keep them under NO_CLEAN, where callers accumulate runs.
if [[ -z ${NO_CLEAN:-} && -d $SISU_COVERAGE_TARGET_DIR ]]; then
	find "$SISU_COVERAGE_TARGET_DIR" -path '*/tmp' -prune -o -name '*.profraw' -exec rm -f {} +
fi
git diff --no-color --no-ext-diff -U0 --src-prefix=a/ --dst-prefix=b/ "$base" >"$out/changes.diff"

if [[ -n $partial ]]; then
	echo "coverage: partial (FILTER/NO_CLEAN; not for review)"
else
	# A commit or an edit made during the run means the report does not describe $head.
	# shortcut: the end check sees only the final tree, so it does not see an edit made
	# and reverted during the run; measure an exported copy of HEAD if edits during a
	# run become common.
	[[ $(git rev-parse HEAD) == "$head" ]] || dirty=' with uncommitted changes'
	[[ -z $(git status --porcelain) ]] || dirty=' with uncommitted changes'
	echo "coverage: measured (HEAD $head$dirty)"
fi
python3 scripts/coverage_report.py "$out/coverage.json" "$out/lcov.info" "$out/changes.diff"
