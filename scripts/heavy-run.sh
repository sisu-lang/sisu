#!/usr/bin/env bash
# Runs a command that loads the whole machine, such as the test suite, coverage or mutation
# tests. While it runs, it holds one lock for all the worktrees of this clone. Two such runs at
# the same time link hundreds of programs at once. Then the disk stops for every other process.
# A second run says which run it waits for, and waits.
# A script that takes a lock of its own first (scripts/mutants.sh) sources this file and calls
# heavy_lock. SISU_HEAVY_LOCK_NAME selects another lock file in .git (default: sisu-heavy-run.lock),
# so mutation tests can serialize against each other without blocking fast targets. When the lock
# cannot be taken (no flock on macOS, no Git directory, a read-only .git), the command runs with no
# lock and a warning. SISU_HEAVY_LOCK=skip runs it with no lock on purpose.
#   scripts/heavy-run.sh <command> [args...]
#   scripts/heavy-run.sh --status    prints "free", or "held: " and the run that holds the lock

heavy_lock() {
  local dir lock name
  name=${SISU_HEAVY_LOCK_NAME:-sisu-heavy-run.lock}
  if [[ ${SISU_HEAVY_LOCK:-} == skip ]]; then
    echo "heavy-run: SISU_HEAVY_LOCK=skip; running with no lock" >&2
    return 0
  fi
  if ! command -v flock >/dev/null; then
    echo "heavy-run: no flock; running with no lock" >&2
    return 0
  fi
  # The common directory is the same for every worktree of the clone.
  if ! dir=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null) ||
    ! { : >>"$dir/$name"; } 2>/dev/null; then
    echo "heavy-run: no lock in the clone's .git; running with no lock" >&2
    return 0
  fi
  lock=$dir/$name
  exec {heavy_fd}>>"$lock"
  if ! flock -n "$heavy_fd"; then
    echo "heavy-run: waiting for this run to end: $(cat "$lock")" >&2
    echo "heavy-run: the run starts when the lock is free" >&2
    flock "$heavy_fd"
  fi
  # The command inherits the open lock, so the lock lasts until it and its children end.
  printf '%s in %s (pid %s)\n' "${*:-$0}" "$PWD" "$$" >"$lock"
}

# A subshell closes the descriptor, so a shell that sources this script does not keep the lock.
heavy_status() (
  local lock fd name
  name=${SISU_HEAVY_LOCK_NAME:-sisu-heavy-run.lock}
  if ! command -v flock >/dev/null; then
    echo "unknown: no flock"
    return 0
  fi
  lock=$(git rev-parse --path-format=absolute --git-common-dir)/$name
  # The text of a run stays in the file after the run ends, so only flock can tell.
  if [[ -e $lock ]] && exec {fd}<"$lock" && ! flock -n "$fd"; then
    echo "held: $(cat "$lock")"
  else
    echo free
  fi
)

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  set -euo pipefail
  if [[ ${1:-} == --status ]]; then
    heavy_status
    exit 0
  fi
  heavy_lock "$@"
  exec "$@"
fi
