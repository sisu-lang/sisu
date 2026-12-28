#!/usr/bin/env bash
# Mutation-tests the changes since <base>: by default where HEAD left main.
# On a stacked branch, pass the stage's base so earlier stages stay out.
# Arguments after <base> go to cargo mutants, for example --list or -j 8.
# The summary reads ./mutants.out. The script passes --output ., which beats the
# CARGO_MUTANTS_OUTPUT variable and a config file, and it refuses an argument that moves
# the output or the tree (-o, --output, -d, --dir, --manifest-path).
# An argument that tests no mutant (--list, --list-files, --check and the like) ends with
# "mutation-test: NOT RUN", never PASS.
# By default, the script runs pass 1 only: each mutant runs the unit tests (`--lib`).
# Pass `--pass2` (or `MUTANTS_PASS2=1`) to run pass 2 when pass 1 misses a mutant or times out.
# Pass 2 tests those mutants in two groups. The file in each mutant name chooses the group.
# A mutant in a LIB_ONLY file is tested with the unit tests again, with the pass 2 wait. No
# integration test reaches that code. The whole suite would cost about 3 to 4 minutes for each
# mutant and give the same result.
# Every other mutant is tested with the whole suite. So a mutant that only an end-to-end test
# kills is caught, not missed.
# Each group selects its mutants by name, with one --re for each mutant. It does not use
# --iterate, so the groups do not read each other's results. A --re, -F, --regex, --examine-re,
# --examine-regex or --iterate of the caller is not passed to pass 2, because it would widen the
# set. cargo mutants ignores --re for the "delete field" mutants, so each group counts only the
# names it was given (see run_group).
# The summary adds the counts of all the passes.
# Arguments after -- choose the tests yourself: the script then runs one pass with them.
# Each mutant still costs one build, so a large diff takes an hour or more.
# Every pass passes --caught, so that the log lists each caught mutant, not only the misses.
# It runs under nice -n 19 with 2 mutants at a time unless -j or CARGO_MUTANTS_JOBS says otherwise.
# Each mutant runs 8 tests at a time unless NEXTEST_TEST_THREADS says otherwise.
# Two whole suites at one test for each core link hundreds of programs at once. Then the disk stops.
# The last line is a summary that starts "mutation-test: PASS" or "mutation-test: FAIL".
# A summary of a run that measured a commit ends "(HEAD <sha>)"; NOT RUN lines and the
# lines of a refused argument or of a refused tree do not.
# It refuses uncommitted Rust changes, because a review takes the log of a commit only.
# The diff is written once. A commit in this worktree during pass 1 would stop pass 2 with
# "Diff content doesn't match source file" and no mutant tested. So the script records
# a hash of the Rust files at the start. Before pass 2, and again before its whole-suite group,
# it checks the hash. When it changed, the script fails at once with "a Rust file changed during
# the run" and the counts of pass 1. A commit that changes no Rust file does not stop the run.
# PASS needs no missed mutant; a timeout counts as caught.
# Pass 2 waits 600 s for each mutant. MUTANTS_PASS2_TIMEOUT sets another number.
# A --timeout, -t or --timeout-multiplier of the caller replaces it.
# Without it, cargo mutants takes the wait from its baseline run, about 2 x 41 s when the
# multiplier was 2. With 2 mutants at a time, the whole suite was slower than that.
# A mutant that every test passes would then time out and count as caught.
# After 600 s, a timeout of pass 2 is a hang. Pass 1 keeps the wait from the baseline.
# Its tests are fast.
# A run that tests no mutant, for example when the diff holds none, passes with "no mutant tested".
# A diff that changes no .rs file passes without running cargo mutants.
# More than 300 mutants (MUTANTS_MAX sets another limit) fails at once, before a pass starts.
# One run holds the worktree's lock; a second run prints a FAIL line and stops.
# With LOG=<file> or --log <file>, all output goes there, opened after taking the lock.
# A shell redirect would truncate a running log before a second run could refuse.
# --pass2 (or MUTANTS_PASS2=1) runs pass 2 on misses or timeouts; pass 1 only is the default.
# --pass1-only (or MUTANTS_PASS1_ONLY=1) keeps pass 2 off and overrides MUTANTS_PASS2=1.
# CLI flags override the environment variables, and the last flag wins.
# --status prints the pass, progress and time left of this worktree's run or another worktree's
# lock holder. Quote that line for the time of a run: pass 1's rate says nothing about pass 2.
#   [LOG=<file>] scripts/mutants.sh [--log <file>] [--pass2|--pass1-only] [base]
#                                   [cargo-mutants args...]
#   scripts/mutants.sh --status
set -euo pipefail

# What one mutant costs under the whole suite with 2 mutants at a time, in seconds of one job
# slot: measured in pass 2 of the name resolver's mutation run. With --ignore-default-filter the
# whole suite does the same work as then (2 output builds and 4 memory builds of a case are 6).
WHOLE_SUITE_SECONDS=155

count() {
  local dir=${2:-.}
  if [[ -f $dir/mutants.out/$1.txt ]]; then wc -l <"$dir/mutants.out/$1.txt"; else echo 0; fi
}

# Returns 0 when <dir>/target/mutation-test.lock is held by another process.
lock_held() {
  local lock=$1/target/mutation-test.lock fd
  [[ -e $lock ]] || return 1
  exec {fd}<"$lock" || return 1
  if flock -n "$fd"; then
    exec {fd}<&-
    return 1
  fi
  exec {fd}<&-
  return 0
}

# Formats one worktree's mutation progress line, or returns 1 when no pass has started.
worktree_status() {
  local dir=$1 file=$1/target/mutation-test.status out=$1/mutants.out
  local label='' n=0 start=0 jobs=1 later=0 finished=0 missed_now=0 stuck=0 kind elapsed left progress extra=''
  [[ ! -e $file ]] || IFS=$'\t' read -r label n start jobs later <"$file" || true
  # record_progress empties the file just before it writes the line.
  [[ -n ${label:-} ]] || return 1
  n=${n:-0}
  start=${start:-0}
  jobs=${jobs:-1}
  later=${later:-0}
  ((jobs > 0)) || jobs=1
  # cargo mutants replaces mutants.out only after it finds the mutants. Until then the lists are
  # those of the pass before.
  if [[ $out/lock.json -nt $file ]]; then
    for kind in caught missed unviable timeout; do
      finished=$((finished + $(count "$kind" "$dir")))
    done
    missed_now=$(count missed "$dir")
    stuck=$((missed_now + $(count timeout "$dir")))
  fi
  # shortcut: a group also runs each "delete field" mutant (see run_group), so its lists can pass
  # n and the group can look done early; separate the names if a group's time matters more.
  ((n > 0 && finished > n)) && finished=$n
  elapsed=$(($(date +%s) - start))
  progress="$finished done"
  ((n > 0)) && progress="$finished of $n done"
  if ((n > 0 && finished == n)); then
    left="the pass is ending"
  elif ((n > 0 && finished > 0)); then
    left="about $((elapsed * (n - finished) / finished / 60)) min left"
  elif ((n > 0)) && [[ $label == *whole-suite* ]]; then
    left="about $((n * WHOLE_SUITE_SECONDS / jobs / 60)) min left, from the usual time of a mutant"
  else
    left="no estimate yet"
  fi
  if [[ $label == "pass 1"*"--pass2"* ]]; then
    extra="; pass 2 gets $stuck so far"
  elif [[ $label == "pass 1"* ]]; then
    extra="; $missed_now missed so far"
  fi
  ((later > 0)) && extra="; then the whole-suite group: $later mutants, about $((later * WHOLE_SUITE_SECONDS / jobs / 60)) min"
  echo "$label: $progress, $((elapsed / 60)) min so far, $left$extra"
}

# Inspects .git/sisu-mutants.lock for a holder in another worktree, or another job here.
remote_status() {
  local holder holder_dir status
  holder=$(SISU_HEAVY_LOCK_NAME=sisu-mutants.lock heavy_status)
  if [[ $holder =~ ^held:\ .*\ in\ (.+)\ \(pid\ [0-9]+\)$ ]]; then
    holder_dir=${BASH_REMATCH[1]}
    if [[ $holder_dir != "$PWD" ]]; then
      if lock_held "$holder_dir"; then
        if status=$(worktree_status "$holder_dir"); then
          echo "mutation-test: in $holder_dir: $status"
        else
          echo "mutation-test: in $holder_dir: a run holds the lock; no pass has started"
        fi
      else
        echo "$holder"
      fi
      return 0
    elif ! lock_held "."; then
      echo "$holder"
      return 0
    fi
  fi
  return 1
}

# Prints one line about the active run in this worktree or another worktree's lock holder.
status_report() {
  local status
  if lock_held "."; then
    if status=$(worktree_status "."); then
      echo "mutation-test: $status"
      return 0
    fi
    if remote_status; then
      return 0
    fi
    echo "mutation-test: a run holds the lock; no pass has started"
    return 0
  fi
  if remote_status; then
    return 0
  fi
  echo "mutation-test: no run in this worktree"
}

cd "$(git rev-parse --show-toplevel)"
# shellcheck source=scripts/heavy-run.sh
source scripts/heavy-run.sh
mkdir -p target
if [[ ${1:-} == --status ]]; then
  status_report
  exit 0
fi
run_pass2=
[[ ${MUTANTS_PASS2:-} == 1 ]] && run_pass2=yes
[[ ${MUTANTS_PASS1_ONLY:-} == 1 ]] && run_pass2=
args=()
while (($# > 0)); do
  case $1 in
    --)
      args+=("$@")
      break
      ;;
    --log)
      if (($# < 2)) || [[ -z $2 || $2 == -* ]]; then
        echo "mutation-test: FAIL: --log needs a file path"
        exit 1
      fi
      LOG=$2
      shift 2
      ;;
    --log=*)
      LOG=${1#--log=}
      if [[ -z $LOG ]]; then
        echo "mutation-test: FAIL: --log needs a file path"
        exit 1
      fi
      shift
      ;;
    --pass2)
      run_pass2=yes
      shift
      ;;
    --pass1-only)
      run_pass2=
      shift
      ;;
    *)
      args+=("$1")
      shift
      ;;
  esac
done
if ((${#args[@]} > 0)); then set -- "${args[@]}"; else set --; fi
exec {worktree_lock}>target/mutation-test.lock
if ! flock -n "$worktree_lock"; then
  echo "mutation-test: FAIL: another make mutation-test is running in this worktree; wait for it to end"
  exit 1
fi
rm -f target/mutation-test.status
# Then a clone-wide mutation lock (scripts/heavy-run.sh), separate from sisu-heavy-run.lock so
# long mutation runs do not block fast targets. A second run in this worktree still fails above.
SISU_HEAVY_LOCK_NAME=sisu-mutants.lock heavy_lock make mutation-test
[[ -z ${LOG:-} ]] || exec >"$LOG" 2>&1

# The files whose code only the library's unit tests reach. No integration test, no binary and
# no module outside this list reaches it. scripts/test_mutants.py checks that this list matches
# the facts. The paths are prefixes of the file in the name of a mutant.
# A wrong entry never hides a survivor. A mutant of a listed file that only an integration test
# would kill shows as missed, not as caught. Then the entry is wrong, and the fix is to delete it.
LIB_ONLY=(
  crates/sisuc/src/fuzz.rs
  crates/sisuc/src/fuzz_program.rs
  crates/sisuc/src/generate/
)

verdict=
diff=
lists=
run=
head=unknown
# Any early exit, from set -e included, still prints a summary line.
cleanup() {
  rm -f "$diff"
  [[ -z $lists ]] || rm -rf "$lists"
  [[ -z $run ]] || rm -rf "$run" "$run.lock"
  [[ -n $verdict ]] || echo "mutation-test: FAIL: stopped early (see the error above) (HEAD $head)"
}
trap cleanup EXIT

# The summary names the commit it measured, so a log is checked by its last line alone.
head=$(git rev-parse HEAD)
# The Rust files that the diff of the run describes: the index entries and the changes since HEAD.
rust_tree() { { git ls-files -s -- '*.rs' && git diff HEAD -- '*.rs'; } | sha1sum; }
rust_tree_at_start=$(rust_tree)
# origin/main, not main: a local main falls behind, and then the range takes in merged work.
if (($# > 0)) && [[ $1 != -* ]]; then
  base=${1:-$(git merge-base origin/main HEAD)}
  shift
else
  base=$(git merge-base origin/main HEAD)
fi
not_run=
test_args=
caller_timeout=
for arg in "$@"; do
  case $arg in
    --)
      test_args=yes
      break
      ;;
    -t* | --timeout | --timeout=* | --timeout-multiplier | --timeout-multiplier=*) caller_timeout=yes ;;
    -o* | --output | --output=* | -d* | --dir | --dir=* | --manifest-path | --manifest-path=*)
      verdict="mutation-test: FAIL: $arg moves mutants.out or the tree; the summary needs the default"
      echo "$verdict"
      exit 1
      ;;
    --list | --list-files | --check | --version | --help | -h | --completions* | --emit-schema* | --Zmutate-file*)
      not_run=$arg
      ;;
  esac
done
# Refused before cargo starts: an hour of mutants on uncommitted code gives a log no review takes.
if [[ -z $not_run ]] && ! git diff --quiet HEAD -- '*.rs'; then
  verdict="mutation-test: FAIL: uncommitted Rust changes; commit them, then run again"
  echo "$verdict"
  exit 1
fi
# Mutation testing changes Rust code only, so a diff without any has nothing to mutate.
if git diff --quiet "$base" -- '*.rs'; then
  verdict="mutation-test: PASS: no Rust changes since $base"
  echo "$verdict (HEAD $head)"
  exit 0
fi

diff=$(mktemp)
# cargo mutants copies the tree into $TMPDIR and removes the copy only when it
# exits normally, so a killed run leaks gigabytes. Each run gets a directory it
# holds a lock on until it exits; a free lock marks a leaked one.
scratch=${TMPDIR:-/tmp}/sisu-mutants
mkdir -p "$scratch"
for stale in "$scratch"/*.lock; do
  [[ -e $stale ]] || continue
  if flock -n "$stale" true; then rm -rf "${stale%.lock}" "$stale"; fi
done
run=$(mktemp -d "$scratch/run.XXXXXX")
exec {held}>"$run.lock"
flock "$held"
git diff "$base" >"$diff"
# A large diff stops here, in seconds, not after an hour: 657 mutants took 1.5 hours in
# M8 part 8, mostly in pass 2. The caller then tests a part, or raises the limit.
max=${MUTANTS_MAX:-300}
if [[ -z $not_run && -z $test_args ]]; then
  total=$(cargo mutants --in-diff "$diff" --list "$@" 2>/dev/null | wc -l || true)
  if ((total > max)); then
    verdict="mutation-test: FAIL: $total mutants, more than $max; test a part with --file, or set MUTANTS_MAX=$total"
    echo "$verdict"
    exit 1
  fi
fi

# cargo mutants rotates the last mutants.out to mutants.out.old and writes a new one only
# when it tests mutants, so a pass counts only if lock.json is newer than this mark.
started=target/mutation-test.start
# One pass of cargo mutants over the diff with these extra arguments; sets status and tested.
# .cargo/mutants.toml leaves .llvm/ out of the copied tree, so point the
# build at the original.
pass() {
  touch "$started"
  status=0
  TMPDIR=$run CARGO_MUTANTS_JOBS=${CARGO_MUTANTS_JOBS:-2} NEXTEST_TEST_THREADS=${NEXTEST_TEST_THREADS:-8} \
    NEXTEST_PROFILE=${NEXTEST_PROFILE:-mutants} \
    LLVM_SYS_231_PREFIX="$PWD/.llvm/23" nice -n 19 cargo mutants --in-diff "$diff" --output . --caught "$@" || status=$?
  tested=
  [[ mutants.out/lock.json -nt $started ]] && tested=yes
  return 0
}
# The estimates divide by the jobs, so 0 jobs counts as 1.
estimate_jobs=$((${CARGO_MUTANTS_JOBS:-2} > 0 ? ${CARGO_MUTANTS_JOBS:-2} : 1))
# What --status reads: the label of a pass or a group, its size, when it started and the jobs.
# The last field ($3, 0 by default) is the size of the whole-suite group that comes after it.
record_progress() {
  printf '%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$(date +%s)" "$estimate_jobs" "${3:-0}" >target/mutation-test.status
}

if [[ -n $not_run || -n $test_args ]]; then
  record_progress "one pass with the tests you chose" 0
  pass "$@"
else
  if [[ -n $run_pass2 ]]; then
    record_progress "pass 1 (unit tests, --pass2)" "$total"
    echo "mutation-test: pass 1 (unit tests): $total mutants; pass 2 tests only what pass 1 does not catch, so its time is known when pass 1 ends"
  else
    record_progress "pass 1 (unit tests)" "$total"
    echo "mutation-test: pass 1 (unit tests): $total mutants (pass 2 off by default; pass --pass2 for the whole suite)"
  fi
  pass "$@" -- --lib
fi
if [[ -n $not_run ]]; then
  verdict="mutation-test: NOT RUN: $not_run tests no mutant"
  echo "$verdict"
  exit "$status"
fi
caught=0
unviable=0
missed=0
timeouts=0
notes=
if [[ -n $tested ]]; then
  caught=$(count caught)
  unviable=$(count unviable)
  missed=$(count missed)
  timeouts=$(count timeout)
fi

# The lines of mutants.out/$1.txt that are names in the file $2, or 0 when there is no such file.
count_in() {
  if [[ -f mutants.out/$1.txt ]]; then grep -cxFf "$2" "mutants.out/$1.txt" || true; else echo 0; fi
}

# Pass 2 tests the group of the names in file $2 with the tests in $3 (the label is $1), and adds
# the counts. The remaining arguments go last to cargo mutants. A group with no mutant does not run.
# cargo mutants 27.1.0 does not apply --re to the "delete field" mutants (visit.rs:739-746 pushes
# them without the filter), so every group also runs all of those in the diff. The group counts
# and judges only the names it was given: it ignores the other lines of mutants.out and the exit
# status of cargo mutants, which those other mutants can change.
run_group() {
  local label=$1 names=$2 tests=$3 n re later=0
  shift 3
  n=$(wc -l <"$names")
  ((n > 0)) || return 0
  echo "mutation-test: pass 2, $label group: $n mutants, tests: $tests"
  [[ $label != lib-only ]] || later=$(wc -l <"$suite_names")
  record_progress "pass 2, $label group" "$n" "$later"
  if [[ $label == whole-suite ]]; then
    # shortcut: this reads CARGO_MUTANTS_JOBS and not -j; pass -j here if a run needs it.
    echo "mutation-test: pass 2, whole-suite group: about $((n * WHOLE_SUITE_SECONDS / estimate_jobs / 60)) min"
  fi
  local args=("${pass2_args[@]}")
  # A name holds regex characters, so each one is escaped and anchored.
  while IFS= read -r re; do args+=(--re "$re"); done < <(sed 's/[][\\.+*?()|{}^$]/\\&/g; s/^/^/; s/$/$/' "$names")
  pass "${args[@]}" "$@"
  local g_caught=0 g_unviable=0 g_missed=0 g_timeouts=0
  if [[ -n $tested ]]; then
    g_caught=$(count_in caught "$names")
    g_unviable=$(count_in unviable "$names")
    g_missed=$(count_in missed "$names")
    g_timeouts=$(count_in timeout "$names")
  fi
  caught=$((caught + g_caught))
  unviable=$((unviable + g_unviable))
  missed=$((missed + g_missed))
  timeouts=$((timeouts + g_timeouts))
  # A group that did not test each name it was given hides survivors, so it fails the run.
  local total=$((g_caught + g_unviable + g_missed + g_timeouts))
  if ((total != n)); then
    notes+="${notes:+, }$label group tested $total of $n mutants"
  fi
  # A status other than 0, 2 and 3 is a failure of cargo mutants, which wins. Otherwise the
  # result is that of the group's own names: a missed mutant (2) or a timeout (3).
  case $status in
    0 | 2 | 3)
      if ((g_missed > 0)); then status=2; elif ((g_timeouts > 0)); then status=3; else status=0; fi
      ;;
  esac
  case $status in
    0) ;;
    2 | 3) if [[ $group_status == 0 ]]; then group_status=$status; fi ;;
    *) group_status=$status ;;
  esac
  return 0
}

# A change of a Rust file after the diff was written breaks pass 2, so the run stops with the cause.
# It names HEAD only when HEAD moved. The caller sets pass1 first.
stop_if_rust_changed() {
  [[ $(rust_tree) != "$rust_tree_at_start" ]] || return 0
  local now
  now=$(git rev-parse HEAD)
  verdict="mutation-test: FAIL: a Rust file changed during the run"
  [[ $now == "$head" ]] || verdict+=", HEAD $head -> $now"
  verdict+="; $pass1; run it again, and change no Rust file and commit nothing in this worktree until it ends"
  echo "$verdict"
  exit 1
}

# Pass 2: exit 2 is a missed mutant and 3 a timeout; any other failure stops the run here.
if [[ -z $test_args && -n $tested ]] && ((status == 2 || status == 3)) && ((missed + timeouts > 0)); then
  if [[ -z $run_pass2 ]]; then
    echo "mutation-test: pass 1 (unit tests) missed $missed and timed out on $timeouts; pass 2 is off by default (pass --pass2 for the whole suite)"
  else
    pass1="pass 1 tested $((caught + unviable + missed + timeouts)): $missed missed"
    ((timeouts == 0)) || pass1+=", $timeouts timed out"
    stop_if_rust_changed
    echo "mutation-test: pass 1 (unit tests) missed $missed and timed out on $timeouts; pass 2 tests them in two groups"
    # Each pass rotates mutants.out, so the names of pass 1 are saved first.
    lists=$(mktemp -d)
    survivors=$lists/survivors
    lib_names=$lists/lib
    suite_names=$lists/suite
    for kind in missed timeout; do
      if [[ -f mutants.out/$kind.txt ]]; then cat "mutants.out/$kind.txt"; fi
    done | sort -u >"$survivors"
    touch "$lib_names" "$suite_names"
    while IFS= read -r name; do
      group=$suite_names
      for prefix in "${LIB_ONLY[@]}"; do [[ $name == "$prefix"* ]] && group=$lib_names; done
      printf '%s\n' "$name" >>"$group"
    done <"$survivors"
    # An explicit --timeout beats the baseline wait; cargo mutants reads a new baseline in each run.
    pass2_args=()
    [[ -n $caller_timeout ]] || pass2_args=(--timeout "${MUTANTS_PASS2_TIMEOUT:-600}")
    # Only the script selects mutants in pass 2.
    skip=
    for arg in "$@"; do
      if [[ -n $skip ]]; then
        skip=
        continue
      fi
      case $arg in
        --re | -F | --regex | --examine-re | --examine-regex) skip=yes ;;
        --re=* | -F* | --regex=* | --examine-re=* | --examine-regex=* | --iterate) ;;
        *) pass2_args+=("$arg") ;;
      esac
    done
    missed=0
    timeouts=0
    group_status=0
    run_group lib-only "$lib_names" "the unit tests (--lib)" -- --lib
    stop_if_rust_changed
    run_group whole-suite "$suite_names" "the whole suite" -- --ignore-default-filter
    status=$group_status
  fi
fi
# A mutant that hangs the tests is caught, but cargo mutants exits 3 for a timeout even
# when another mutant was missed, so only the missed count can pass it.
((status == 3 && missed == 0)) && status=0
if [[ -n $tested ]]; then
  counts="$caught caught, $unviable unviable, $missed missed, $timeouts timeouts"
else
  # No new output: the diff holds no mutant, or cargo mutants stopped before the first test.
  counts="no mutant tested"
fi
if ((status == 0 && missed == 0)) && [[ -z $notes ]]; then
  verdict="mutation-test: PASS: $counts"
else
  verdict="mutation-test: FAIL: $counts"
  # A missed mutant explains the failure; any other exit status needs its own note.
  [[ -z $notes ]] || verdict+=" ($notes)"
  if ((missed == 0 && status != 0)); then verdict+=" (cargo mutants exit $status, see the output above)"; fi
fi
echo "$verdict (HEAD $head)"
[[ $verdict == "mutation-test: PASS:"* ]]
