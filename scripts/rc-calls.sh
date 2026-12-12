#!/usr/bin/env bash
# Compares `sisu_rc.*` call sites in raw IR, or counts surviving `-O2` bounds checks.
#   scripts/rc-calls.sh BASE_SISU HEAD_SISU
#   scripts/rc-calls.sh --base [REV]
#   scripts/rc-calls.sh --bounds [SISU]
#
# In comparison mode, each snapshot program compiles with `build --emit ir-raw`. A differing
# count prints `program<TAB>function<TAB>helper<TAB>base N head M`. The script exits 1 when a
# head count rises without a matching line in `scripts/rc-calls.allow`. Each allow line is
# `program<TAB>function<TAB>helper`, each a leak fix with its Valgrind case. It prints
# `rc-calls: identical` when nothing differs.
#
# In `--bounds` mode, the script compiles each benchmark and `selfhost/lexer.sisu` with
# `-O2 --emit ir` and counts `sisu_panic_bounds` calls after `; after default<O2>`. It prints
# each program count and a total line. It exits 0 when every program compiles with that marker.
#
# Setup and compiler failures exit 2 in both modes.
set -euo pipefail

usage() {
  echo "usage: scripts/rc-calls.sh BASE_SISU HEAD_SISU | --base [REV] | --bounds [SISU]" >&2
  exit 2
}

repo_root() {
  cd "$(dirname "${BASH_SOURCE[0]}")/.."
}

# Print "function<TAB>helper<TAB>count" lines for one program under `sisu build --emit ir-raw`.
count_rc() {
  "$1" build --emit ir-raw "$2" >"$tmp/ll" 2>&1 || {
    echo "rc-calls: $1 failed on $2" >&2
    exit 2
  }
  awk '/^define/ { match($0, /@"?[^"(]+/); f = substr($0, RSTART, RLENGTH) }
       /call .*@"?sisu_rc\./ { match($0, /@"?sisu_rc\.[^"(]+/); n[f "\t" substr($0, RSTART, RLENGTH)]++ }
       END { for (k in n) print k "\t" n[k] }' "$tmp/ll" | sort
}

compare_binaries() {
  local base_sisu=$1 head_sisu=$2
  [[ -x $base_sisu ]] || { echo "rc-calls: not executable: $base_sisu" >&2; exit 2; }
  [[ -x $head_sisu ]] || { echo "rc-calls: not executable: $head_sisu" >&2; exit 2; }
  local allow=scripts/rc-calls.allow
  [[ -e $allow ]] || allow=/dev/null

  local differs=0 raised=0 f out
  for f in crates/sisuc/tests/run/*.sisu crates/sisuc/tests/run-fail/*.sisu \
           crates/sisuc/tests/programs/*.sisu bench/*/main.sisu bench/features/*/main.sisu; do
    [[ -e $f ]] || continue
    count_rc "$base_sisu" "$f" >"$tmp/base"
    count_rc "$head_sisu" "$f" >"$tmp/head"
    out=$(awk -F'\t' -v prog="$f" -v allow="$allow" -v basefile="$tmp/base" '
      BEGIN { while ((getline line < allow) > 0) ok[line] = 1 }
      { key = $1 "\t" $2 }
      FILENAME == basefile { b[key] = $3; keys[key]; next }
      { h[key] = $3; keys[key] }
      END {
        for (k in keys) {
          if (b[k] + 0 == h[k] + 0) continue
          flag = ""
          if (h[k] + 0 > b[k] + 0 && !((prog "\t" k) in ok)) { flag = "  RAISED"; bad = 1 }
          printf "%s\t%s\tbase %d head %d%s\n", prog, k, b[k] + 0, h[k] + 0, flag
        }
        exit bad
      }' "$tmp/base" "$tmp/head" | sort) || raised=1
    [[ -z $out ]] || { echo "$out"; differs=1; }
  done

  if ((raised)); then
    echo "rc-calls: a head count is higher than the base's"
    exit 1
  fi
  ((differs)) || echo "rc-calls: identical"
}

bounds_report() {
  local sisu=$1
  [[ -x $sisu ]] || { echo "rc-calls: not executable: $sisu" >&2; exit 2; }
  local total=0 f n
  for f in bench/*/main.sisu bench/features/*/main.sisu selfhost/lexer.sisu; do
    [[ -e $f ]] || continue
    "$sisu" build -O2 --emit ir "$f" >"$tmp/ll" 2>"$tmp/err" || {
      cat "$tmp/err" >&2
      echo "rc-calls: $sisu failed on $f" >&2
      exit 2
    }
    n=$(awk '
      /^; after default<O2>$/ { after = 1; next }
      after && /^[[:space:]]*((tail|musttail|notail)[[:space:]]+)?call[[:space:]].*@"?sisu_panic_bounds"?\(/ {
        c++
      }
      END {
        if (!after) exit 2
        print c + 0
      }' "$tmp/ll") || {
      echo "rc-calls: missing '; after default<O2>' in IR for $f" >&2
      exit 2
    }
    printf '%-40s %d\n' "$f" "$n"
    total=$((total + n))
  done
  printf '%-40s %d\n' total "$total"
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

[[ $# -ge 1 ]] || usage
case $1 in
  --bounds)
    [[ $# -le 2 ]] || usage
    if [[ $# -eq 2 && -n $2 ]]; then
      sisu=$(realpath "$2") || exit 2
      repo_root
    elif [[ $# -eq 1 ]]; then
      repo_root
      cargo build --release --quiet -p sisuc || {
        echo "rc-calls: cargo build failed" >&2
        exit 2
      }
      sisu="$PWD/target/release/sisu"
    else
      usage
    fi
    bounds_report "$sisu"
    ;;
  --base)
    [[ $# -le 2 ]] || usage
    repo_root
    rev=${2:-}
    if [[ -z $rev ]]; then
      rev=$(git merge-base HEAD origin/main) || {
        echo "rc-calls: git merge-base failed" >&2
        exit 2
      }
    fi
    base_sha=$(git rev-parse --verify "${rev}^{commit}") || {
      echo "rc-calls: git rev-parse failed" >&2
      exit 2
    }
    head_sha=$(git rev-parse HEAD) || {
      echo "rc-calls: git rev-parse failed" >&2
      exit 2
    }
    dirty=$(git status --porcelain -- crates Cargo.toml Cargo.lock) || {
      echo "rc-calls: git status failed" >&2
      exit 2
    }
    if [[ $base_sha == "$head_sha" && -z $dirty ]]; then
      echo "rc-calls: identical"
      exit 0
    fi
    cargo build --release --quiet -p sisuc || {
      echo "rc-calls: cargo build failed" >&2
      exit 2
    }
    head_sisu="$PWD/target/release/sisu"
    root=$PWD
    base_src="$root/target/rc-calls-base/src/$base_sha"
    if [[ ! -d $base_src ]]; then
      # Export into a temp directory first so an interrupted run never leaves a partial tree.
      rm -rf "$base_src.part"
      mkdir -p "$base_src.part" || {
        echo "rc-calls: mkdir failed" >&2
        exit 2
      }
      git archive --output="$tmp/base.tar" "$base_sha" || {
        echo "rc-calls: git archive failed" >&2
        exit 2
      }
      tar -x -f "$tmp/base.tar" -C "$base_src.part" || {
        echo "rc-calls: tar failed" >&2
        exit 2
      }
      mv "$base_src.part" "$base_src" || {
        echo "rc-calls: mv failed" >&2
        exit 2
      }
    fi
    (
      cd "$base_src" || {
        echo "rc-calls: cd failed" >&2
        exit 2
      }
      CARGO_TARGET_DIR="$root/target/rc-calls-base" \
      LLVM_SYS_231_PREFIX="${LLVM_SYS_231_PREFIX:-$root/.llvm/23}" \
        cargo build --release --quiet -p sisuc || {
        echo "rc-calls: cargo build failed" >&2
        exit 2
      }
    )
    base_sisu="$root/target/rc-calls-base/release/sisu"
    compare_binaries "$base_sisu" "$head_sisu"
    ;;
  -*)
    usage
    ;;
  *)
    [[ $# -eq 2 && -n $1 && -n $2 ]] || usage
    base_sisu=$(realpath "$1") || exit 2
    head_sisu=$(realpath "$2") || exit 2
    repo_root
    compare_binaries "$base_sisu" "$head_sisu"
    ;;
esac
