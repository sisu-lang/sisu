# Developing Sisu

This guide covers building `sisu`, compiling a Sisu program with it, and
running the same checks as CI. Sisu builds and runs on x86-64 and ARM64 Linux and
on ARM64 macOS. CI runs the tests on ARM64 Linux and ARM64 macOS on each push
to `main`. On macOS the tests that need Valgrind, ASan, `/dev/full`, GNU ld or gcc
are skipped, and `make coverage`, `make mutation-test`, `make fuzz`,
`make bench` and `make callgrind` do not work.

## Prerequisites

- The Rust toolchain pinned in `rust-toolchain.toml`. rustup installs it on
  first use.
- GNU Make, which runs the commands below.
- A C compiler on `PATH` as `cc`. `sisu` uses it to link programs. On macOS,
  the Xcode Command Line Tools provide it and Make.
- On Ubuntu: `libzstd-dev`, `libxml2-dev` and `zlib1g-dev`, which LLVM links
  against, and on ARM64 also `libffi-dev`. On macOS: Homebrew's `zstd`; LLVM
  looks for it in `/opt/homebrew/lib`.
- Optional on Linux: `mold`. When the C compiler that links `sisu` finds `mold`
  and `RUSTFLAGS` sets no linker, `crates/sisuc/build.rs` links `sisu` and its
  tests with `mold`.
- [prek](https://prek.j178.dev) for the Git hooks, with
  [typos](https://github.com/crate-ci/typos),
  [cargo-shear](https://github.com/Boshen/cargo-shear) and `shellcheck`,
  which three of the hooks run.
- [cargo-nextest](https://nexte.st). Run the tests with it, not
  `cargo test`: its setup script builds the two runtime archives that
  the end-to-end tests link against.
- [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) and
  [cargo-mutants](https://mutants.rs) for the commands below.
- [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) for
  `scripts/coverage.sh`.
- On Linux, Valgrind, and a `cc` that links `-fsanitize=address`. That needs
  the ASan runtime of the C compiler that `cc` runs: `libasan` for GCC,
  compiler-rt for Clang. The end-to-end tests run each `run/` case under
  AddressSanitizer (ASan), and once under Valgrind, to catch leaks and memory
  errors. macOS has neither. There the tests run each program natively, and
  the `--rc-checks` run finds an object that is still live at exit.
- For `make miri`, a nightly toolchain with Miri:
  `rustup toolchain install nightly --component miri --component rust-src`.
- [uv](https://docs.astral.sh/uv/), for `make site`, which builds the website.
- Python 3.12 or later, which the scripts and the Python hooks need. prek installs Ruff and
  Pyrefly at the pinned versions on its first run, so nobody installs them by hand.

LLVM 23 lives inside the repository. `scripts/install-llvm.sh` downloads the
official release for the machine, x86-64 or ARM64 Linux or ARM64 macOS (about
2 GB), and keeps only what the build needs in `.llvm/23` (about 570 MB). The
macOS release's static libraries hold LLVM bitcode, which Apple's linker
cannot read, so on macOS the script also compiles them to native code with
the release's `llc`; that adds about 5 minutes. `.cargo/config.toml` points the build at it, and any system
LLVM is left alone. [Upgrading LLVM](llvm.md) covers moving to a new major.
`make audit-setup` adds `opt` and `clang`, with the ASan runtime, for the
audit-sisu skill's probes; `.llvm/23` then takes about 1.2 GB.

## Set up a clone

Run this once per clone:

```console
$ make setup   # LLVM 23 into .llvm/23, the pre-commit and commit-msg hooks, cargo-shear, cargo-mutants, cargo-llvm-cov, cargo-fuzz, the coverage nightly
```

## Build and test

```console
$ make help    # every target
$ make build   # sisu and the two runtime archives
$ make test    # unit tests and end-to-end cases, but not the memory tests or the form matrix
$ make form-matrix   # the form matrix: each form in each position (CI runs it too)
$ make memory-safety   # the memory tests: ASan, Valgrind and --rc-checks on every run case
$ make lint    # fmt, clippy (also with the fuzz feature), expect messages, unused dependencies, Ruff and Pyrefly on the Python files, typos, file hygiene, shell and workflow lint, as in CI, plus untracked non-ignored files
$ make deny    # advisories, licenses, sources
$ make miri    # the runtime's unit tests under Miri, which stops at undefined behaviour
$ make check   # lint, test and deny; CI also runs make miri
```

Every nextest run writes its JUnit report to
`target/nextest/<profile>/junit.xml`. `scripts/slow_tests.py` reads it and
warns about each test over its time budget: 1 s for a unit test and 4 s for an
end-to-end test, on a GitHub-hosted runner. CI runs it after the tests. The
pre-commit hook runs it on the report of your last `make test` with
`--diff HEAD`, so it lists only the slow tests your change names and counts the
rest. Neither CI nor the hook fails on a slow test: wall-clock time depends on
the machine and its load. A CI warning for a test you added or changed is a nit.
The budget is for a CI runner, so a local time is only a hint. See one with
`python3 scripts/slow_tests.py target/nextest/default/junit.xml --diff <base>`.
CI keeps the report of each part of the `Test` job and of the `Coverage` run
for 14 days. The artifacts are `junit-test-part-<part>` and `junit-coverage`.
They give the time of each test on a runner.

The `python-tests` hook runs the unit tests of the scripts, `scripts/test_*.py`,
when a commit changes a file that they read, such as a script. So a commit
with a red script test fails. A test file imports
its script by its bare name, so run one test class from `scripts/`:
`(cd scripts && python3 -m unittest test_hook_scripts.TestWording)`.

The pre-commit hook also runs `crates/architecture/tests/architecture.rs` when a commit
changes a file that the test reads. Because `sisu-architecture` is its own
workspace package with no dependency on `sisuc`, the hook runs without
rebuilding or linking the compiler. CI's lint job skips that hook, because its
test job runs the test.

CI runs the `Test` job in two parts, `Test (part 1 of 2)` and `Test (part 2 of 2)`.
Each part runs half of the tests (`--partition slice:<part>/2`). A pull request
whose diff touches only tooling or non-tested docs skips both parts
(`scripts/ci_needs_test.py`). Otherwise the `Test` check, which the branch
ruleset requires, passes only when both parts pass. A part that fails, is
cancelled or does not start fails it. The test-name check and the filter check
give the same result in each part, so only part 1 runs them.

After the tests pass, `make test` checks each `test(...)` leaf of a filter in
`.config/nextest.toml`, and CI does the same. A leaf that matches no test, such
as one left after a rename, fails the target, because its override then does
nothing. Write a leaf as `test(=name)` or as a substring of the name: the check
does not read a regex, `~` or `#` leaf, so it fails those too.

`make form-matrix` runs the form matrix, `crates/sisuc/tests/form_matrix.rs`. It
puts each value of `form_matrix.txt` (a small expression) in each context (a
place where an expression can go). Then it runs the front end and text renderer
in-process on each of the 56,240 programs. `make test` leaves it out. CI runs it
on Linux x86-64 in the `Test` job, and skips it on ARM64 and macOS. Run it after
a change to the front end (`parser.rs`, `parser/`, `lexer/`, `check/`, `diagnostic/` or
`front_end.rs`) or to the form matrix files (`form_matrix.rs` and
`form_matrix.txt`). The filter check of `make test` accepts that the form matrix
is left out, and no other test.

`make test-health` prints the counts and times of your last `make test`: the
test count, the time of each test binary, the ten slowest tests and the number
of tests over budget. CI shows it in the job summary. A milestone pull request
quotes it before and after.

Each target is one line in the `Makefile`, a script in `scripts/` or a cargo
command. Run a script directly for the flags no target passes, such as
`scripts/fuzz.sh --replay`.

The `dev` and `test` profiles build `sisuc` at `opt-level = 1`, with debug
assertions and overflow checks on, because the tests run the checker thousands
of times. They also build `syn` and `proc-macro2` at `opt-level = 2` so the
static-rule tests parse the compiler's Rust files fast. They set `debug = 0`
and `lto = "off"` so incremental edits stay fast; panics still print file and
line, and `CARGO_PROFILE_DEV_DEBUG=2` turns full debug info back on for a
debugger.

The end-to-end cases are files. The `cases` test binary runs one test per
`.sisu` file in three directories under `crates/sisuc/tests`:

| Directory | The program must | Expected output |
| --- | --- | --- |
| `run/` | exit with `// exit:` (default 0) and empty stderr unless there is a `<name>.err`, in a plain and an `-O2` build, both on mimalloc, which agree | `<name>.out`: stdout; optional `<name>.err`: stderr |
| `run-fail/` | panic with exit code 101, the same in a plain and an `-O2` build | `<name>.out`: stdout; `<name>.err`: stderr |
| `diagnostics/` | report diagnostics under `sisu check` (`sisu build --emit mir` for a code that only `mono` reports, such as E0163, because `check` does not run `mono`), exiting 1 if one is an error and 0 if all are warnings; a case named `<CODE>.sisu` or `<CODE>-<case>.sisu` reports that code | `<name>.err`: the diagnostics; `<name>.json`: the same under `--format json` |

Black-box checker unit tests also live in sharded `.check` fixture files under
`crates/sisuc/src/check/tests/cases/`. The unit-test runner in
`crates/sisuc/src/check/tests/cases.rs` runs one test per shard in process, so
all shards stay in `cargo test --lib` and pass 1 of `make mutation-test`.
Editing a `.check` file needs no Rust recompile.

Each `run/` case also has a memory test, `memory::<name>.sisu`, which writes no file.
On Linux, it runs three ASan builds (plain, `-O2` and `--rc-checks`) and an `-O2` build on the System allocator.
Then it runs that `-O2` build once under Valgrind.
On macOS, it runs a `--rc-checks` build.
Each native, ASan and `--rc-checks` run must exit 0 and print `<name>.out` on stdout, and `<name>.err` or nothing on stderr.
The Valgrind run must exit 0 and print `<name>.out` on stdout. On ARM64 it does not compare stdout. It never checks stderr.
`make test` does not run the memory tests: the `default-filter` of the default and `ci` profiles in
`.config/nextest.toml` leaves them out. The default profile also leaves out the form matrix.
`scripts/nextest_filters.py` fails when the default filter leaves out any other test.
`make memory-safety` runs them with the `memory` profile.
A command-line filter is intersected with the default filter, so to run one memory test, add `--profile memory` (or `--ignore-default-filter`), for example `cargo nextest run --profile memory -E 'test(memory::<name>.sisu)'`.
Run it after a change to code generation, drops, the runtime or the harness, before a pull request.
Its last `memory-safety:` line says `PASS` or `FAIL`, then `(HEAD <sha>)`.
It adds `with uncommitted changes` when the tree was not clean or HEAD moved during the run.
`review-sisu` takes this output as `--memory-safety-log`.
CI runs them in the `Memory safety (ASan, Valgrind)` job on a push to main and by hand with `workflow_dispatch`.
`make mutation-test` keeps them (`--ignore-default-filter`). The ARM64 and macOS
jobs keep them too, while skipping the platform-independent form matrix.

The top comment of a `diagnostics/` case can name a position, such as `at 7:9`
or `(6:10)`. Each one must be where a primary or a secondary span of the
case's JSON output starts.
The in-process tests in `crates/sisuc/src/diagnostic/explanations.rs` also read these fixtures.
They also run each program again with multi-byte comments put in (except the slow E0162 program),
and check that no span splits a character.
A new diagnostic with a fix needs a program in `diagnostics/` that shows the fix.
Use the shape that is most likely to go wrong, such as a typed `let` or a `(` before the token.

To add a case, write the `.sisu` file with leading `// GIVEN`, `// WHEN` and
`// THEN` lines. Add an empty expected file beside it, fill it with
`make bless`, and read what it wrote before you commit it:

```console
$ touch crates/sisuc/tests/run/new_case.out
$ make bless   # SISU_BLESS=1 cargo nextest run -E 'binary(cases)'
```

`SISU_BLESS=1` rewrites the expected files of cases that pass every other
check, and only those. It never creates a file. Any other file fails the run.
That covers a `.out`, `.err`, `.in`, `.json`, `.files/` or `.expect/` entry
without its `.sisu`. It also covers a hidden file or an entry that the mode
does not read.

The same binary checks every program that the website shows, under
`site/programs/`. A program in `site/programs/mir/` must print its
`<name>.mir` under `sisu build --emit mir`. So a change to the mir that `sisu`
prints can fail it: bless the case, and read the diff.

A `run/` or `run-fail/` case that reads standard input has a `<name>.in` beside
it, which every run of the case gets on its standard input: plain, `-O2`, the
ASan builds, the Valgrind run, `-O2` on mimalloc and, on macOS, `--rc-checks`.
Without the file, standard input is empty. Write the file with `printf` or a script, byte
for byte. The formatting hooks leave `.in`, `.out`, `.err`, `.files/` and
`.expect/` files in these directories alone. So a `\r\n`, a lone `\r`, or a
last line without a newline stays as written. Input that is large or generated,
such as a line longer than the runtime's input buffer, goes in a `programs.rs`
test instead.

Each `run/` and `memory` run executes in a fresh isolated scratch directory as
its working directory. When `<name>.files/` exists beside the case, the harness
copies its contents recursively into the scratch directory before each run.
After each run, every file in `<name>.expect/` (when present) must match its
copy in the scratch directory byte for byte. A case can also add
`// absent: <path>` marker lines (relative paths inside the scratch directory)
to assert that those paths do not exist after the run.

A `run/` or `run-fail/` case that takes arguments gives them in a marker line,
`// args: <arg> <arg> ...`, at the start of a line. Every run of the case gets
them, as it gets the `.in` file. The harness splits the line on ASCII spaces
and drops empty pieces, with no quoting, so `// args:` alone gives none, as
no marker does. A case has one such line at most; a second fails the case. An
argument that holds a space, or that is not valid UTF-8, goes in a
`programs.rs` test instead, which can pass any bytes.

A `run/` or `run-fail/` build (including `site/programs/`) fails on unused-name
warnings (W0012, W0013 and W0014) and on an unmarked W0002. A case that tests an
unwritten `mut` on purpose marks that with one `// allow-warning: W0002` line at
the start of a line. That marker allows one W0002. It fails when the build
reports no W0002 or more than one, when the line repeats, or when it names
another code. Other warnings may stay.

A `run/` case that writes to standard error on purpose, with `eprint`, has a
`<name>.err` beside it. Each run of the output test, and each native, ASan and
`--rc-checks` run of the memory test, must write exactly that to stderr.
Without the file, stderr must stay empty. The Valgrind run's stderr holds
Valgrind's own log, so it checks only stdout and the exit code. On ARM64 it does not compare stdout. To add the
file to a case, `touch` it like any expected file.

The output test of a `run/` case builds a plain and an `-O2` version, both on
mimalloc, and runs them in this order. The first failure ends the case.

1. The two builds run natively. Each must exit 0, and they must agree on stdout
   and stderr.
2. Stdout must equal `<name>.out`, and stderr `<name>.err` or nothing.

On Linux the memory test of a `run/` case builds four versions and runs them in
this order. The first failure ends the case.

1. The three ASan builds (plain, `-O2` and `--rc-checks`, all with
   `--sanitize address`). Each must exit 0 and match the files.
2. The `-O2` build on the System allocator, run natively. It must exit 0 and
   match the files.
3. That `-O2` build, once under Valgrind. It must exit 0 and print `<name>.out`.
   On ARM64 it does not compare stdout.

On macOS the memory test runs one `--rc-checks` build natively and checks it
against the files.

ASan runs first because a double free or a wild write can end a native run with
a bare abort or a signal. Then the case fails with no report. A failed ASan
run shows its report and names its build. A stack overflow shows as an ASan
`stack-overflow` report and not as signal 11. The ASan runs compare stderr,
which is stronger than the Valgrind check, which never compares stderr.

ASan and Valgrind find different faults, so the cases use both. Both find a
leak, a use after free and an overrun of a heap block. ASan also finds an
overrun of a global. It finds an overrun of a stack array unless `-O2` removes the access. It also
finds a use of a stack variable after its function returns. ASan costs far less CPU than
Valgrind. Only Valgrind finds a read of uninitialized memory. So the `-O2`
build runs once under Valgrind. That run misses an uninitialized read that
only `-O0` code shows, and one in a `--rc-checks` build. The harness runs the 23 programs of
`site/programs/run` in the same way.

The three ASan builds and the Valgrind build use the System allocator.
ASan and Valgrind track `malloc`, and see no block that mimalloc hands out.
The builds of the output test have no `--allocator` flag, so they run on
mimalloc, the allocator that users get. The `-O2` build of the output test
runs `-O2` code on mimalloc.
On macOS there is no ASan and no Valgrind: the memory test runs a `--rc-checks`
build natively on mimalloc.

A double free fails an ASan run of the memory test, with an
`attempting double-free` report. The plain `-O0` run on mimalloc does not check
for it, and an `-O2` build can remove the double free before any tool sees it. To show what
Valgrind says about a broken build, build the program with
`--allocator system` and run its binary under `valgrind --error-exitcode=1`
yourself. A program built without the flag fails under Valgrind on mimalloc's
startup read and shows none of its Sisu allocations
([ADR 0031](adr/0031-compiled-programs-allocate-with-mimalloc.md)).
To see the ASan report of a case by hand, build it with `--sanitize address`
and run the executable with the options of the harness,
`ASAN_OPTIONS=fast_unwind_on_malloc=0:detect_stack_use_after_return=1`.
Without the first option, the allocation stack of a leak report has no Sisu
frame, because Sisu emits no frame pointers. Without the second, GCC's
`libasan` before GCC 13 does not check a use after return. In the harness, these
options replace the `ASAN_OPTIONS` of your environment, and the harness removes
`LSAN_OPTIONS`. So
an exported `ASAN_OPTIONS=detect_leaks=0` cannot hide a leak from `make test`.
On Linux, `sisu` links with `-Wl,-S` and `-Wl,--gc-sections`, which drop the
debug information and uncalled sections of the runtime archive. So Valgrind shows a runtime frame by its function name,
with no file and line, and `addr2line` gives `??:?` for it.

mimalloc reads the `MIMALLOC_*` variables of the environment, in `sisu` itself
and in a default build. An option such as `MIMALLOC_VERBOSE=1` can write to
stderr and fail the tests that check the stderr of either, so unset every
`MIMALLOC_*` variable before `make test`.

A `run/` case whose output depends on a value crossing a real call says so
with a marker line, `// o2-calls: <caller> <callee> <count>`. The test then
checks that the `-O2` IR of `<caller>` holds exactly `<count>` calls to
`<callee>`, because the inliner can fold a call away and keep the output
the same. A count of 0 is rejected: it holds when every call is gone. Every function except the C `main` is internal, so `-O2` would
inline a caller with one call site and the caller would vanish from the IR.
The check therefore runs `sisu build -O2 --emit ir` once for each distinct
`<caller>`, with the environment variable `SISU_KEEP_FUNCTIONS` set to that
caller alone. That marks it `noinline` in the module and changes nothing
else; `sisu` reads it only for `--emit ir`, and the usage text does not
mention it. One caller per build, so that keeping one caller does not also
keep a callee that another marker names as its caller. The check counts the
calls to `<callee>` in the body of `<caller>` after `-O2`. It fails with "no
function named" if `<caller>` or `<callee>` does not exist, and with
"takes parameters" if `<caller>` has any: kept as a function of its own, such
a caller could hold a call that its real call sites decide away, so mark a
caller without parameters, such as `main`. `main(args)` is the exception:
only the C `main` calls it, with arguments known at run time. The check
measures the marked caller as a standalone function. In a real build the
caller is inlined, and a call to a callee that LLVM infers as `memory(none)`
or `readonly` can then be merged with an identical call at the call site. So
mark calls to callees that write memory, as every current marker does. The
old external-linkage check measured the standalone caller the same way.
Interprocedural constant propagation also runs on internal functions. A
callee that keeps its calls recurses to a depth that the call sites do not
fix. See `handover.sisu`. An `o2-calls` marker cannot name an `@inline`
function. `keep_functions` skips it, and it is inlined away.

A call through an `any` table or a function value (`CallValue`) has no symbol to name, so `o2-calls` cannot
count it. A second marker, `// o2-indirect-calls: <function> <count>`, counts
the calls through a pointer in the `-O2` body of `<function>`, the release
of an owned `any` too. The check runs `sisu build -O2 --emit ir` once, and
only for a case that has the marker. It sets no `SISU_KEEP_FUNCTIONS`, so the
body is the real one, and it has no rule on parameters. `<function>` must
still be a function of its own after `-O2`. The check fails with "inlined or
specialized" if `-O2` inlined it, or made a clone of it, and the body is then
not its own. Make `<function>` recurse, and not to a depth that its call
sites fix. A count of 0 is rejected, as for `o2-calls`. Pass the callee or
receiver as a runtime-selected parameter so `-O2` does not devirtualize it. See
`mut_any_o2.sisu`.

`crates/sisuc/tests/programs` holds the few programs that the small-stack
tests in `programs.rs` run.

Mutation testing changes the code that a branch touched, one mutant at a time, and reports each mutant the tests still pass. By default, the script runs pass 1 only: each mutant runs the unit tests (`cargo nextest run --lib`). Pass `--pass2` (or `MUTANTS_PASS2=1`) to run pass 2 when pass 1 misses a mutant or times out. Keep pass 2, or a filtered `-- -E <filter>` run, for `mir/` and `codegen/`, where end-to-end tests matter most. Pass `--pass1-only` (or `MUTANTS_PASS1_ONLY=1`) to keep pass 2 off and override `MUTANTS_PASS2=1`. When pass 2 runs, it tests the mutants that pass 1 did not catch in two groups. The file in the name of each mutant chooses the group. A `LIB_ONLY` file in `scripts/mutants.sh` (the fuzz modules and the program generator) runs unit tests again. No integration test reaches that code. Every other mutant runs the whole suite, so a mutant that only an end-to-end test kills counts as caught.

Each group selects its mutants by name, with one `--re` for each. The script
drops your own `--re`, `-F`, `--regex`, `--examine-re`, `--examine-regex` and
`--iterate` from pass 2. cargo-mutants 27.1.0 ignores `--re` for the "delete
field" mutants, so each group also runs all of those in the diff. A group
counts, and judges, only the names it was given. It fails the run when it
tests fewer of them than it was given.

A mutant of a `LIB_ONLY` file that only an integration test kills shows as
missed, never as caught. So a wrong entry costs a false survivor and hides
none. A test in `scripts/test_mutants.py` checks the list against
`crates/architecture/tests/architecture.rs` and against the tests, binaries and
`lib.rs`. The log prints one line before each group, and lists the caught
mutants (`--caught`). The summary adds the counts of all the passes.
Arguments after `--` choose the tests yourself; the script then runs one pass with them. Each mutant still costs one build, so a large diff takes a long time. Choose files by risk every time, not only above 300 mutants. Target new algorithms and accept/reject rules, at roughly 100 mutants or fewer. Leave out code that only passes a value on, code that a change renamed or moved, and lines whose every change the fixtures already show. `scripts/mutants.sh <base> --list` lists the mutants, with the file in the name of each one. Test the chosen files in one run, so that one log holds the summary: `LOG=<file> scripts/mutants.sh <base> --file <a> --file <b>`. A diff of more than 300 mutants still fails before pass 1 with `mutation-test: FAIL: N mutants, more than 300`. When one file alone has more than 300, ask the user. Set `MUTANTS_MAX=<n>` to test all of the diff only when the user asks for it.
Run it when asked or when a skill workflow calls for it; it is not a default step on every diff. In a plan, the controller runs it once per stage, alongside the final review of the stage. An executor never runs it, so it never blocks a task.
The script mutates the diff from where the branch left `main`. On a branch stacked on another stage, pass that stage's tip as the base, so earlier stages stay out. Arguments after the base go to `cargo mutants`:

```console
$ make mutation-test                        # pass 1 (unit tests) since main
$ make mutation-test BASE=feat/m3-writes    # changes since the stage below
$ make mutation-test ARGS=--pass2           # add pass 2 (whole suite) on misses
$ scripts/mutants.sh HEAD~1 --list          # list the mutants, test none
```

Commit first: the script refuses uncommitted Rust changes with
`mutation-test: FAIL: uncommitted Rust changes`, because a review takes the
log of a commit only.
Change no Rust file and commit nothing in the worktree while the run goes on.
The script writes the diff once. A change of a Rust file fails the run before
pass 2, and again before the whole-suite group, with
`mutation-test: FAIL: a Rust file changed during the run`. The line gives the
counts of pass 1, and the old and new HEAD when HEAD moved. A commit that
changes no Rust file does not stop the run.

The script runs `cargo mutants` under `nice -n 19`, 2 mutants at a time, with
`NEXTEST_PROFILE=mutants`. `-j` or `CARGO_MUTANTS_JOBS` sets another job count.
`.cargo/mutants.toml` sets `timeout_multiplier = 4.0` to widen cargo-mutants'
pass-1 wait under load. `[profile.mutants]` in `.config/nextest.toml` widens
nextest's 1-2 s per-test kills so concurrent review load does not fail the
baseline or hide a survivor. Pass 2 (`--pass2`) passes `--timeout 600`.
`MUTANTS_PASS2_TIMEOUT` sets another number of seconds. A `--timeout`, `-t` or
`--timeout-multiplier` of yours replaces it.

The reason: cargo-mutants sets its wait from a baseline run. With 2 mutants at
a time, the whole suite took 99 s to 131 s for a mutant. The wait was about
2 x a 41 s baseline. So mutants that every test passes showed as timeouts and
counted as caught. After 600 s, a timeout in pass 2 is a hang.

The last line is the summary: `mutation-test: PASS` or `mutation-test: FAIL`,
then `N caught, N unviable, N missed, N timeouts`, then `(HEAD <sha>)`. PASS needs no missed mutant; a mutant that hangs the tests until
the timeout counts as caught. A mutant proven equivalent goes into
`exclude_re` in `.cargo/mutants.toml`, with the proof in a comment, so later
runs skip it. A diff that changes no `.rs` file passes at once, with nothing
run. A run that writes no new `mutants.out` (for example, `--in-diff` finds no
mutant) passes with `no mutant tested`; cargo-mutants leaves the old
`mutants.out` alone, and the script does not read it.
An argument that tests no mutant (`--list`, `--list-files`, `--check`) ends
with `mutation-test: NOT RUN` and the exit status of cargo-mutants. The summary
reads `./mutants.out`, so the script passes `--output .`, which beats the
variable `CARGO_MUTANTS_OUTPUT` and the `output` key of a config file. It
refuses `-o`, `--output`, `-d`, `--dir` and `--manifest-path`, which move the
output or the tree.

`make mutation-status` prints the pass of the running `make mutation-test`, how
many of its mutants are done, and the time left at the rate of that pass. Quote
that line for the time of a run: pass 1 costs seconds for each mutant and pass 2
minutes, and the size of pass 2 is known only when pass 1 ends. While the
lib-only group runs, the line also gives the whole-suite group after it. The
first figures of a pass are high, because the rate holds the baseline run.

One `make mutation-test` runs at a time in a worktree; a second one prints
`mutation-test: FAIL: another make mutation-test is running in this worktree`
and stops. `LOG=<file>` or `--log <file>` writes the whole output to that file,
opened only once the run holds the lock. Use it instead of a shell redirect,
which would empty a running log before the second run could refuse.
`--pass2` (or `MUTANTS_PASS2=1`) opts into pass 2 on misses or timeouts.
`--pass1-only` (or `MUTANTS_PASS1_ONLY=1`) keeps pass 2 off and overrides `MUTANTS_PASS2=1`.
CLI flags override the environment variables, and the last flag wins.

`make test`, `make form-matrix`, `make memory-safety`, `make coverage`, `make miri`, `make fuzz`,
`make fuzz-coverage`, `make fuzz-gaps`, `make bench`, `make compile-speed` and `make scaling`
hold one lock for all the worktrees of the clone. `make test`, `make form-matrix` and
`make memory-safety` compile test binaries before they take the lock, so other worktrees do not
wait on `rustc`. The lock is `.git/sisu-heavy-run.lock`
(`scripts/heavy-run.sh`). Two such runs at the same time link hundreds
of programs at once, and then the disk stops for every other process. So a
second run prints `heavy-run: waiting for this run to end: <command> in
<worktree>` and waits for the first. `make mutation-test` holds its own clone lock (`.git/sisu-mutants.lock`, via
`SISU_HEAVY_LOCK_NAME`). Two mutation runs still wait for each other, while
faster targets such as `make test` run freely. `make fuzz` and `make form-matrix` take
`sisu-mutants.lock` too (`SISU_HEAVY_EXTRA_LOCKS=sisu-mutants.lock`), so neither runs alongside
`make mutation-test`. `heavy_lock` takes all locks in byte order with `sisu-heavy-run.lock` last.
That order stops deadlocks and leaves the main lock free while a run waits on extra locks. A second `make mutation-test` in the same
worktree still fails at once. `scripts/heavy-run.sh --status` prints `free`, or
`held:` and the run that holds the lock; the file alone does not tell, because
its text stays after the run ends. When the lock cannot be taken (no `flock`,
no Git directory, a read-only `.git`), the run warns and goes on with no lock.
`SISU_HEAVY_LOCK=skip` runs a target with no lock on purpose. Each
mutant of a mutation run tests 8 tests at a time. `NEXTEST_TEST_THREADS` sets
another number.

## Coverage and performance

`make coverage [BASE=<base>]` runs the tests under `cargo-llvm-cov` and prints
a `Coverage:` line, then two lists, or three when it measures branches.
First, "Uncovered regions touching changed code" names regions that a changed
line touches. When it measures branches, "Missed branches on changed lines"
comes next. Then, "Other uncovered regions in changed files (advisory)" names
the rest of those files. It also names any region on an `unreachable!` or
`panic!` line, whose message states an invariant no test should reach. It also
names a region on an `assert!`, `assert_eq!` or `assert_ne!` line that ran (or a
`debug_` one): such a region is the message, which runs only when the assert fails.
When a changed line has a gap, `Lines to justify (path:line):` comes last. Test code is left out:
`crates/*/tests/`, and unit-test modules in their own file, `src/**/tests.rs`
or under `src/**/tests/`. With the nightly toolchain, the `#[cfg(test)]`
modules and functions are left out too (see below). The `Coverage:` line comes again as the last line,
so the end of a long log gives the figures. The report never fails on low
coverage.

The run also measures branches. The `--branch` flag of `cargo-llvm-cov` is
unstable, so the run uses the nightly toolchain that
`scripts/coverage-toolchain` names, with its `rustc` and the pinned `cargo`.
`make setup` installs it; by hand:
`rustup toolchain install $(cat scripts/coverage-toolchain) --profile minimal --component llvm-tools-preview`.
When that toolchain is not installed, or has no `llvm-tools-preview`, the run
prints one warning line with this command and measures lines and regions only.
A run with branches adds `branches X.X%` to the `Coverage:` line and prints
"Missed branches on changed lines" between the two region lists. It gives one line for each changed line that has a branch
outcome which no test took: `path:line: missed N of M: <source>`. M is the
number of outcomes of the line (two for each condition, such as an `if` or a
side of `&&` or `||`). The list leaves out `assert!` lines and `unreachable!` or
`panic!` lines. The region lists keep such regions, with the rules above. A
string or a comment on one line with such a word does not count. A string or a
`/* */` comment that runs over several lines is not removed, so a word in it
can leave out a line. It also leaves out these lines:
the other lines of a multi-line `assert!`; a line that ends in `else {` and
whose next line is such a panic; the lines of an inline `#[cfg(test)] mod` in the same
file. The region lists keep their own rules for these. It says `(none)` when no
line qualifies. A run with lines only skips that list. The nightly `Coverage` job
of CI measures branches too and prints `Branch coverage (exact)`. It fails when
line coverage is below 98.0%, when branch coverage is below 95.0%, or when the
branch figure is missing. The figures are of product code. Each `#[cfg(test)]`
module and function also has `#[cfg_attr(coverage_nightly, coverage(off))]`,
so the nightly toolchain does not instrument it. A test module holds branches
that no passing test takes, such as the failing side of an `assert!`. The
`coverage-off` hook (`scripts/coverage_off.py`) fails on a `#[cfg(test)]`
module or function without the attribute. A `#[cfg(test)]` statement, such as
a step counter, cannot have the attribute, so its branches count. `make setup` installs the nightly toolchain, so a
local `make coverage` measures branches. To change the nightly toolchain, edit
`scripts/coverage-toolchain`: both the script and the job read it. Commit new files, or
`git add -N` them, so the diff sees them. Before the report, the output has a
line `coverage: measured (HEAD <sha>)`. It adds `with uncommitted changes` when the
tree is not clean or HEAD changes during the run. An untracked file makes the tree not clean. The review
script (`diff_brief.py --coverage`) refuses coverage of uncommitted changes. It
accepts an earlier commit of the range only when later commits touch no
coverage-relevant file.

The run uses the nextest `ci` profile, unless `NEXTEST_PROFILE` names another
one. The kills of the `ci` profile in `.config/nextest.toml` are sized for
coverage. After writing the reports, a normal run deletes `.profraw` files
under `target/llvm-cov-target` to save disk space; `NO_CLEAN=1` keeps them.

Programs that the tests compile link an uninstrumented runtime, whose two
archives are built in `target/llvm-cov-runtime` and copied next to the
instrumented `sisu`. When `base` differs from `HEAD`, `FILTER` is unset, and
no `.rs` file changed, `scripts/coverage.sh` skips the instrumented run and
prints `changed lines: none`. It honors `CARGO_TARGET_DIR` for both the
coverage output and the uninstrumented runtime directory. Runtime
coverage therefore comes from the runtime's own unit tests. One of them,
`print_panics_when_standard_output_cannot_be_duplicated`, is excluded under
coverage: it exhausts file descriptors, and the profiler's error breaks its
exact stderr check.

The `Coverage` workflow runs the script each night on `main` and by hand.
It writes the totals to the job summary. Its gates are in the text on branches
above. A pull request gets no coverage comment; `make coverage` gives the
coverage of a branch's changes.

Run `python3 scripts/coverage_report.py --gaps target/llvm-cov/coverage.json target/llvm-cov/lcov.info`
to compare `coverage.json` line and branch totals to `.github/workflows/coverage.yml` gates.
It also ranks per-file missed branches from `lcov.info` `BRDA` records, not monomorphized
`coverage.json` branches. For fast inner-loop checks, run
`FILTER=... NO_CLEAN=1 make coverage`. That mode prints
`coverage: partial (FILTER/NO_CLEAN; not for review)` and is not valid for
review.

CodSpeed measures Sisu against itself in simulation mode. The benchmarks are
in `codspeed.yml`:

- the `fib`, `sieve`, `binary_trees`, `quicksort`, `nbody`, `mandelbrot` and
  `fannkuch_redux` programs, at reduced inputs;
- the `strings`, `enum_match`, `shared_arrays`, `slice_keep`, `slice_loop`,
  `str_split`, `compare`,
  `tree_rewrite`, `interp`, `interfaces`, `any_shapes` and `show` programs from
  `bench/features/`;
- the lexer in Sisu: `selfhost_lexer` runs the `-O2` build of
  `selfhost/lexer.sisu` on `bench/features/selfhost_lexer/input.sisu`, and
  `build_selfhost_lexer` is an `-O2` build of `selfhost/lexer.sisu`.
  The compiled binary reads standard input (`< <file>`), not a file path argument;
- the compiler on `bench/hello` (an `-O2` build), on `bench/binary_trees`
  (`check` and an `-O2` build) and on a generated 200-section input that uses
  most of the language.

The `-O2` build of that input comes in two sizes:
20 sections on every run (`build_large_20`) and 200 sections on pushes to
`main` only (`build_large`, in `codspeed-main.yml`). Pull request reports show
`build_large` as skipped, with its result from the baseline run.
`check_large` and `make callgrind` keep the 200-section input.
`scripts/codspeed-prep.sh` builds them and checks every program's output
first. The `CodSpeed` workflow runs on pushes to `main` and on pull requests
that touch the code, the benchmarks or their tooling. It never turns a pull
request's check red. On a push to `main`, a step that fails, such as a prep
that no longer builds, fails the run, so the benchmarks cannot stop running
unnoticed. The bench step's time is its duration in the GitHub Actions run of
the `CodSpeed` workflow, or in its job log. Agents read results through the
CodSpeed MCP tools and do not run CodSpeed locally. To compare a change before
pushing, count the instructions of
`target/release/sisu check target/codspeed/large/main.sisu` under callgrind,
as `make callgrind` does.

For any other command, `scripts/count_instructions.py` counts the instructions
of the base and of the working tree. It exports the base to a temporary
directory and builds it into `target/count-base/`, and it builds the working
tree into `target/`. The base is by default where HEAD left `origin/main`:

```console
$ python3 scripts/count_instructions.py --base 5e50e545 -- check selfhost/lexer.sisu
```

Set these once in the CodSpeed UI: "Informational Status Checks on Failure"
on, PR comment mode "On Change", threshold 10%. Do not make the check
required.

CodSpeed comments on a pull request only when a change passes the threshold.
A pull request that changes `codegen`, the runtime or ownership is merged
only after someone has read its CodSpeed report, including changes below the
threshold. Any regression that is kept is explained in the description.

`make rc-calls` compares `sisu_rc.*` call counts in raw IR against a base
commit. By default, `BASE` is where `HEAD` left `origin/main`. Pass
`BASE=<commit>` to compare against another commit. When a head count rises and
the optional `rc-calls.allow` file in `scripts/` has no line for it, `make
rc-calls` exits with code 1. Each line of that file is a leak fix with its
Valgrind case: `program`, `function`, and `helper`, separated by tabs. Run
`make bounds-report` to count surviving `sisu_panic_bounds` calls in `-O2` IR
across the benchmarks and `selfhost/lexer.sisu`. For each non-zero program, it
lists counts by function and source location.

`make footprint` checks stripped binary size, peak resident set size (RSS), and
`hello` startup instructions against `scripts/footprint-baseline.json`. It
builds `hello`, `binary_trees`, and `selfhost_lexer` with `--allocator system`,
plus `hello` with the default `mimalloc` allocator. Then
`scripts/footprint_gate.py` runs `strip`, `/usr/bin/time`, and `valgrind`, prints
a table, and writes `target/footprint/table.md`. Each limit is the baseline plus
the larger of `percent` of the baseline and `min_delta`. The check exits with
code 1 when any metric exceeds its limit.

When a change grows a metric on purpose, copy the measured value into
`scripts/footprint-baseline.json` in the same pull request. If a metric falls,
lower its baseline.

### The nightly compile-speed job

The `Compile speed` workflow (`.github/workflows/compile-speed.yml`) runs
every night at 03:41 UTC, and by hand with `workflow_dispatch`. It builds
`sisu` and both runtimes in release mode, and installs `valgrind` and Go.
Then it runs four scripts:

1. `scripts/compile_speed.py --check-only` builds the smallest size of the
   compile-speed program in each language and compares the output of the
   four programs. It times nothing.
2. `scripts/scaling.py` runs the scaling sweep
   (`docs/benchmarks.md`, "The scaling sweep"). A failed check in step 1 does
   not skip it.
3. `scripts/footprint_gate.py --sisu target/release/sisu` checks stripped
   binary size, peak RSS, and `hello` startup instructions against
   `scripts/footprint-baseline.json`. It runs after the sweep whenever the
   build succeeds.
4. `scripts/rc-calls.sh --bounds target/release/sisu` counts surviving
   `sisu_panic_bounds` calls in `-O2` IR for the benchmark programs and
   `selfhost/lexer.sisu`. It groups non-zero counts by function and source
   location. This report is informational, and the step never fails on a count.
   It runs after the footprint step whenever the build succeeds.

The job fails when a check fails or when a footprint metric exceeds its limit.
It also fails when a stage is superlinear without a `KNOWN` row in
`scripts/scaling.py`, or when a row looks fixed. A known case is a line on
stdout and a warning annotation on the run. It does not fail the job. The job
never fails on a measured time.

The summary of the run holds the scaling table, the footprint table, and the
bounds-check report. The artifact `scaling` holds `table.md`, `counts.json`,
and the program of each shape at each size. A sweep that stops early still
writes the shapes that it measured, then a line `scaling: <message>`. Run
`make scaling` for the sweep, `make footprint` for footprint, and
`make bounds-report` for bounds checks. In the job, the three Python scripts
each have a total time bound. The job gives `--time-bound 300` to step 1,
`--time-bound 3600` to the sweep, and `--time-bound 300` to the footprint
check. Step 4 has a 5-minute step timeout. A script that runs over its time
bound exits with code 1. These limits guard against a hang. In a local `make
scaling`, the sweep uses the 3600-second default of `scripts/scaling.py`. The
build before it has no bound.

The scheduled run starts only from the default branch. After a change to the
workflow, start it once by hand from the Actions tab. GitHub disables a
`schedule` trigger as the fuzz job below says.

## Fuzz the front end

The fuzz target, `fuzz/fuzz_targets/front_end.rs`, feeds arbitrary bytes to
`sisu check`. It renders the report as text and as JSON, and asserts that
every span and every fix edit is well formed, and that no fix shown leaves the
source lexing or parsing worse. It also applies each safe fix
alone and checks the result: the fix deletes no comment, removes its
diagnostic, and adds no syntax error (ADR 0054). It may remove or shift
another diagnostic in a multi-error file. An input that checks
clean is printed as a typed tree and compiled, without and with `--rc-checks`,
and LLVM must verify both modules; nothing is optimized or linked. A panic, a
stack overflow, a timeout or running out of memory is a failure. The target lives in `fuzz/`,
its own Cargo workspace, and runs under cargo-fuzz without a sanitizer.
Install cargo-fuzz once:

```console
$ cargo install --locked cargo-fuzz@0.13.2   # or make setup
```

`scripts/fuzz.sh` holds every libFuzzer flag:

```console
$ make fuzz [SECS=<seconds>]         # fuzz for 1800 s by default
$ scripts/fuzz.sh --replay <input>   # run one input
$ scripts/fuzz.sh --against origin/main <input>   # run it here and on main
$ scripts/fuzz.sh --tmin <input>     # minimize one failing input
$ scripts/fuzz.sh --cmin             # shrink fuzz/corpus/front_end in place
```

A fuzz run starts from the corpus in `fuzz/corpus/front_end` and the `.sisu`
files under `crates/sisuc/tests`, with `fuzz/front_end.dict` as its
dictionary. It runs in fork mode with at least two jobs. It writes
`fuzz/artifacts/fuzz.log`, `run.txt` (the commit and tool versions) and
`summary.md`, and puts each failing input in `fuzz/artifacts/front_end/`,
named `crash-`, `timeout-` or `oom-` and its hash. The script exits 1 when
this run left such a file, and otherwise with cargo-fuzz's status. Files
from an earlier run do not count. `--tmin` writes a `minimized-from-` file
to the same directory.

`--against <commit>` replays one input in this checkout and in an export of
`<commit>` under `target/against/`, and says which of the two fail. It exits
1 only when the input fails here and not at `<commit>`, so the checkout
brought the failure. It exits 2 on a bad argument or a failed build, and
does not export when the input passes here. A later run on the same commit
uses the same export. It takes `--target program` too, and the replay of the
export writes its dump to `<input name>.dump.against/`.

When you fix the cause of an input that panics, add the input as a row of
`front_end_should_pass_on_an_input_it_failed_on` in
`crates/sisuc/src/fuzz.rs`. The test runs the fuzz target on each row and
names each row that panics, so do not write a new test for the input. A
timeout or an out-of-memory input cannot be a row, because it stops the
whole test.

Three limits of fork mode:

- The log keeps no detail of a timeout or an out-of-memory failure, because
  fork mode drops the child's report. The input is still saved, and
  `scripts/fuzz.sh --replay <input>` reproduces it.
- A crash on a corpus input, during fork mode's first pass over the corpus,
  leaves no panic message in the log: that pass discards the children's
  output. So after the run the script replays the first 3 new `crash-`
  inputs once, each for up to 130 s (`timeout -k 10 120`), and appends their
  output, with the panic message and backtrace, to `fuzz.log`. A run with
  more crashes says in the log and the summary how many it left out; replay
  those with `--replay`. The replays change neither the exit status nor
  which inputs count. The summary gives, under each replayed crash, the
  panic location and the first line of the panic message. So you do not have
  to search `fuzz.log`, which holds binary bytes (`grep -a`). The message is
  cut to 300 bytes and shown in a code span.
- A stack overflow leaves a `crash-` file only on a best-effort basis:
  libFuzzer's crash handler is not async-signal-safe. It dies by a fatal
  signal, with no panic message and no Rust backtrace. A crash with no panic
  message is a stack overflow or another fatal signal; replay it to confirm.

### The nightly job

The `Fuzz` workflow (`.github/workflows/fuzz.yml`) runs every night at
02:23 UTC, and by hand with `workflow_dispatch`. It restores the corpus from
the newest `fuzz-corpus-` cache entry, fuzzes for 30 minutes and saves the
corpus under a new key. The first run starts from the test programs alone.

When the fuzz step fails, the job:

1. Uploads `fuzz/artifacts/` as the artifact `fuzz-failure`: the raw input,
   the log, the run record and the summary.
2. Minimizes the first failing input, preferring a crash to a timeout and a
   timeout to an OOM, for at most 15 minutes. Each step that shrinks the
   input writes a new `minimized-from-` file. All of them are uploaded as
   `fuzz-minimized`, and the summary names the newest, which is the
   smallest.

Every run then writes `summary.md` to the run's page and shrinks the corpus
with `--cmin`, for at most 10 minutes, before it saves it. A failed or
killed shrink leaves the corpus as it was. Only a failed merge logs
`Failed to minimize corpus`. A shrink stopped at the time limit shows as
exit code 124 in the log of the "Minimize the corpus" step, or 137 if it
ignored the first signal. After setup, only the fuzz step decides whether
the job fails.

The summary gives the seconds fuzzed, the executions in processed jobs and
each failing input with its replay command. Its paths are those of the CI
run's checkout.

When the fuzz job of a scheduled run fails, or GitHub stops it at its time
limit (the job then ends `cancelled`), the `report` job runs
`scripts/fuzz_issue.sh`. It opens a GitHub issue with the title
`Nightly fuzz failure: front_end` and the labels `needs-triage`, `bug` and
`fuzz`, or, when an open issue with that label and title exists, adds a
comment to it. The text is the summary and the run's URL. The script adds no
severity label: the maintainer who triages the issue adds it, and writes the
text again in the usual form. A run that you start by hand opens no issue.
The `report` job is the only job with `issues: write`.

GitHub disables a `schedule` trigger in a public repository after 60 days
without activity in it. That stop sends no failure email: the only sign is a
missing nightly run. Re-enable the workflow on the Actions tab.

GitHub starts a scheduled run late. From 2026-10-24 to 2026-11-06, the scheduled
runs of this repository started 4.5 to 8 hours after their cron times. Treat a
nightly run as missing only when it has not started by 12:00 UTC.

### Fix a fuzz failure

Download `fuzz-minimized`, or `fuzz-failure` when minimizing failed, and
replay the input with `scripts/fuzz.sh --replay <input>`. The artifacts
unpack without the `fuzz/artifacts/` prefix: `fuzz-failure` holds
`front_end/crash-…` next to `fuzz.log`, and `fuzz-minimized` holds a bare
`minimized-from-…`. Pass the downloaded file by its own path; `--replay`
resolves it from your directory before it moves to the repository root.
Then:

- Fix the root cause in the compiler, never in the fuzz entry point.
- If the input now reports a diagnostic, add it as a
  `crates/sisuc/tests/diagnostics` case.
- If the input now compiles, add a checker or parser unit test.
- Either way, the minimized input becomes a test that fails before the fix.

## Fuzz generated programs

The second fuzz target, `fuzz/fuzz_targets/program.rs`, turns each input's
bytes into a Sisu program that is well typed by construction, the standard
input it reads, and a rewritten copy that must print the same
([ADR 0033](adr/0033-every-language-feature-has-a-generator-rule.md)). The
generator lives in `crates/sisuc/src/generate/`, and the runner that judges
the program in `crates/sisuc/src/fuzz_program.rs`. Both compile only in tests
and under the `fuzz` feature, never into the released `sisu`. Each program
must pass eight properties. Each one has the name of its check:

1. The clean check. It checks clean. Warnings are allowed.
2. The verify check. Its mir builds and certifies, and LLVM verifies its module,
   without and with `--rc-checks`.
3. The exit check. It runs four builds: O0, `-O2` (one codegen unit),
   `--rc-checks` and `-O2 --codegen-units 4`. Each build exits 0 or 101, never
   by a signal or past 10 s. They agree on stdout, stderr and exit code. The
   `--rc-checks` build reports no count fault, and no leak when it exits 0: a
   panic exits at once, before the leak check.
4. The rewrite check. The rewritten copy runs as the program does. Panic
   locations and the `<file>:<line>:<col>: ` that starts each `dbg` line are
   left out of the comparison; the text and the value of a `dbg` line are
   compared. So no rewrite changes the argument of a `dbg`.
5. The answer check. The program prints the integer answers the generator worked
   out itself, or panics with the overflow or division by zero it expects. Each
   method that the generator writes for an interface with an `i64` or `string`
   result returns a value that no other method returns. A `T` result counts too,
   when the argument of the conformance is one of them. Each call of such a
   method in `shapes`, or in a generic function that it calls, prints a line
   `@d<n> <value>`. An interface can also hold a requirement with a `mut`
   parameter of `i64`. Each method that meets it writes a value of its own to
   that parameter. Each such call in `shapes`, or in a generic function that it
   calls, passes a place and prints it after the call as `@d<n> <value>`. The
   calls through `any` and through generic functions that take a `mut` parameter
   print their lines in the same way. A requirement can also take `mut self`. A
   struct or an enum meets it with `mut self` or with plain `self`. A generic function calls it on a `let mut` copy of its
   parameter. These lines are, in order, a prefix of the
   values that a correct dispatch reaches; a `main` that returns before the
   calls prints none.
6. The bound check. A broken bound gives E0154 and nothing else. A bound site is
   an argument of a call of a bounded generic function or struct. Its parameter
   is a bare type parameter, and no earlier argument names that type parameter.
   For each bound site, a copy of the program has that argument replaced by a
   value that does not conform to the bound. The copy also ends with
   `struct NoBound {}`. The checker, alone, with no build, reports at least one
   error. Each error is E0154, and each starts at the replaced argument. Any
   other error is a cascade, as in issue #283. The bound check runs after the
   clean check, before the builds.
7. The single-mistake check. One injected mistake reports its expected errors
   (`GLOSSARY.md`). The generator records the places where it knows the
   errors of one edit, and picks at most one of each kind for each program. The
   checker, alone, with no build, must report these errors for a copy of the
   program with that one edit:
   - `literal`: a literal at a declared `let`, a parameter, a field or a return
     becomes a literal of another type. The error is E0032 at the literal.
   - `callee`: the name of a function call becomes an unknown name. The error
     is E0052 at the name.
   - `local`: a read of a local becomes an unknown name. The error is E0033 at
     the name.
   - `argument`: the last argument of a call with positional arguments is
     removed. The error is E0053 at the call.
   - `declaration`: a local with a use is declared with another name. There is
     one E0033 at each use.
   - `duplicate`: a top-level function, struct, enum, interface, constant or type
     alias is written again before itself. The error is E0034 at the name of
     the original, which is now the second definition. No control holds this
     kind: a use of a name that is defined twice gets no checks, so the other
     mistake can lose its error.

   An error matches an expected error with its code that starts at its offset,
   or at a run of `(` that ends there. The checker starts an E0033 or an E0053
   at the first parenthesis that wraps the expression. Then comes the control.
   The first two mistakes of two different functions, together, must give the
   errors of both. So a checker that goes quiet after one error fails. Extra
   errors are allowed ([ADR 0054](adr/0054-diagnostics-focus-on-first-error-repair.md)).
   The single-mistake check runs after the bound check, before the builds.
8. The join-order check. The order of the members of a join does not change the
   check result. The swap reads the syntax tree of the program, which checks
   clean, and swaps the members of each join in it. The forms are:
   - the two blocks of an `if` that has an `else` block;
   - the first and last elements of an array literal;
   - the first and last arms of a `match` that has no guard;
   - the first and last `break` values of a loop;
   - the first and last argument of a generic call, at the places of one type
     parameter;
   - the operands of `+`, `*`, `==` and `!=`;
   - the two sides of `??`, when both are optionals of one type.

   An `if let` keeps its order. So do `-`, `/`, `%`, a comparison, `&&`, `||`
   and `is`. The checker, alone, with no build, must report no error for the
   swapped program. A `??` reads its left side first. So it swaps only when a
   probe checks clean. The probe holds `a ?? b` in a block. The block binds `b`
   alone, so `b` must have a type of its own. It also assigns the result of
   `a ?? b`, and then `a`, to one variable, so both sides must be optionals of
   one type. The probes of one depth of nested `??` go in one program. The join-order check runs after the
   single-mistake check, before the builds. The generator also writes the joins
   of `gap_forms` in both orders (`JOIN_ORDERS` in `generate/coverage.rs`).

Name the target with `--target`, before the other arguments:

```console
$ make fuzz TARGET=program [SECS=<seconds>]
$ scripts/fuzz.sh --target program --replay <input>
$ scripts/fuzz.sh --target program --tmin <input>
$ scripts/fuzz.sh --target program --cmin
$ scripts/fuzz.sh --target program --coverage
$ make fuzz-gaps                     # scripts/fuzz.sh --target program --gaps
```

To check one seed of the series that the unit tests generate from, with the
clean, verify and exit checks, name it in `SISU_FUZZ_SEED`. A failure of the
clean check shows only the errors, and W0010 or W0011, not the warnings that the
clean check allows:

```console
$ SISU_FUZZ_SEED=72 cargo nextest run -p sisuc --lib seed_from_env --run-ignored only
```

To run the single-mistake check over the 128 seeds of the fuzz run, run the test
below. It prints the mistakes of each kind, the programs with a control and the
time. It lists every failure, not only the first:

```console
$ cargo nextest run -p sisuc --lib single_mistake_check_should_hold_for_the_fuzz_seeds --run-ignored only --no-capture
```

The join-order check over the 128 seeds of the fuzz run is a test that
`make test` runs. It takes about 7 seconds in a debug build. The fuzz judge runs
the check on every program too. To see each seed that fails, with its first
error, run the test alone:

```console
$ cargo nextest run -p sisuc --lib join_order_check_should_hold_for_the_fuzz_seeds --no-capture
```

The script first builds the runtime archive in release mode and points
`SISU_RUNTIME` at it, since the builds link it. The target's corpus is
`fuzz/corpus/program`, its failing inputs go to `fuzz/artifacts/program/`,
and it has no dictionary. It starts from the corpus and from 128 seeds, the
inputs `seed(0)` to `seed(127)` of the unit tests. `scripts/fuzz_seeds.py`
writes them as full-size inputs of 4096 bytes. At about one execution a
second, the fuzzer cannot grow an input to that size by itself. Its limits are
`-max_len=4096 -timeout=300 -len_control=0`. With them, libFuzzer tries
full-length inputs at once, since a short input runs out of bytes and gets a
small program. After a run, the script replays up to 3 new `crash-` inputs
for up to 340 s each.

Expect about 1 program a second per core when the machine is busy. Each input
is built eight times, the program's four builds and its copy's four, and
most of that time is `cc` linking. Fork mode runs one job per core, so the
rate scales with the cores: a runner with few cores fuzzes far fewer programs
than a 32-core machine. Before `-len_control=0`, when the programs were
smaller, the rate was about 2 a second per core when busy and 5 on an idle
core, where one input took about 0.2 s on one thread, nine tenths of it
linking.

On Linux, `fuzz_program` passes `-fuse-ld=lld` to `cc` when the `lld` probe
succeeds, and uses `cc`'s default linker when the probe fails. For `program`,
`scripts/fuzz.sh` appends `.llvm/23/bin` to `PATH` when `ld.lld` is executable
there.

A replay prints the failure to stderr: the failed check as
`<check>: <what disagreed>`, such as `the exit check: ...`, or `compiler panic`.
Then come the program, the rewritten copy and the standard input, each under a
`==> <name>` line, then each build's exit status, stdout and stderr. It also
writes `program.sisu`, `rewritten.sisu`, `stdin.txt` and `failure.txt` to
`fuzz/artifacts/program/<input name>.dump/`. A failure of the bound check or the
single-mistake check also writes `broken.sisu`, the broken copy that failed. Run
`sisu check` on it to see the checker's diagnostics. A checker panic during one
of these two checks also writes `broken.sisu`: the program that the checker
panicked on. The replays after a fuzz run write the same directories.

`--coverage` works for either target. It runs `cargo fuzz coverage` over the
target's corpus and seeds, then prints the line coverage of each compiler
stage (lexer, parser, check, mir, codegen) and how many inputs reach codegen.
`make fuzz-coverage [TARGET=program]` runs it, for `front_end` by default. A
program input that the checker rejects is a crash, never a corpus entry, so
every program input, seeds included, reaches codegen.

### The generator gaps

`--gaps` works for the program target only. It finds the functions that a valid
program reaches and the generator's fixed seeds do not: the generator gaps
(`GLOSSARY.md`). It runs `cargo fuzz coverage` twice. The first run is
`program` over the 128 seeds alone, with no corpus. So the result depends on
the commit and not on what a night kept. The second run is `front_end` over the
`.sisu` files of `crates/sisuc/tests/run` and `crates/sisuc/tests/run-fail`.
`tests/diagnostics` holds invalid programs and stays out. Then
`scripts/fuzz_gaps.py` compares the two exports with `fuzz/known_gaps.txt`.
`make fuzz-gaps` runs it. A cold run takes about 4 minutes when the builds are
warm. `scripts/fuzz.sh` caches the `seeds` and `valid` exports in
`target/fuzz-gaps/` by their full source and toolchain hash, skipping broken
exit-2 runs. Set `SISU_FUZZ_GAPS_NO_CACHE=1` to bypass the cache.
The check reads function names with `c++filt -s rust` from GNU binutils. A
`c++filt` that is missing, or that cannot read Rust names, gives exit 2.

The check names a function by its file below `crates/sisuc/src/`, its first line
and its name. The name has no crate hashes and no generic arguments, so the
instances of a generic function merge. A closure counts for its enclosing
function. The check leaves out `generate/`, `fuzz.rs`, `fuzz_program.rs`,
`report.rs`, `diagnostic/json.rs` and `diagnostic/render.rs`. The comparison
prints a section `## Generator gaps`, and `--gaps` appends it to
`fuzz/artifacts/summary.md`. `--gaps` exits 0 when no gap is new and no key is stale. It exits 1 when a
gap is new or a key is stale. It exits 2 when it cannot trust a measurement. A directory with no program
stops the script with exit 2. A failed `find`, build, `cargo fuzz coverage` or
`llvm-cov` stops it with the status of that tool. In both cases it stops before
the comparison and writes no section. On CI the step then writes a section that
says the check did not finish. A broken measurement is never a pass.

When a gap is new, do one of two things. Add a generator rule or a fixed form
that makes the seeds reach the function
([ADR 0033](adr/0033-every-language-feature-has-a-generator-rule.md)). Or add
its key to `fuzz/known_gaps.txt` under a reason. The list has sections. A
section is a line `## <reason>`, and then one key on each line: the file, a
TAB, and the name, as the check prints it. A key has no line number, so an edit
above a function does not change it. A key before the first section, or
a section with an empty reason, gives exit 2. A key that matches no gap exits 1, and you remove it. A key that matches two definitions gives exit 2:
remove it and add a generator rule.

After a change to the generator or to `tests/run`, run `make fuzz-gaps`, and
remove each stale key that it reports. On a pull request, CI runs the check only
with a `fuzz-program` label. `review-sisu` runs it on the final diff of a branch.
A nightly tells you otherwise. The `architecture` test also checks each key in
`fuzz/known_gaps.txt` against `crates/sisuc/src/`. Moving or renaming a listed
function fails fast in `prek` and CI.

The check has three limits:

- It works for each function. A branch that is missed in a function that the
  seeds reach stays hidden.
- Only what `tests/run` and `tests/run-fail` reach can be a gap. A valid
  construct with no case in those directories is invisible.
- The reference compiles at O0 through whole-module IR. Code that only the O2
  and multi-unit builds reach is outside the check, and every run of the
  program target still reaches it.

### Add a new expression operator

When you add a new expression operator, check these four sites:

- `Expectation::Member` propagation in `join_operands` (`crates/sisuc/src/check/operator.rs`).
- Composite `holds_infer()` rejection in `integers` and `equal_parts` (`crates/sisuc/src/check/operator.rs`).
- E0156 walks in `mentions_ambiguous_method` (`crates/sisuc/src/check/generic.rs`).
- `Lets::value` in `crates/sisuc/src/generate/coverage.rs`.

### Add a rule for a new language feature

A language feature is an AST, `tir` or type variant, an operator, a prelude
function or a built-in method. It needs a drawn rule: the bytes of the input
choose it, so it combines with the other rules and can find bugs.
`every_variant_should_be_generated` fails `make test` until a seed's program
holds the feature. That test reads `plain`, which has no form of `gap_forms`,
so a fixed form cannot pass it. Do these steps in this order:

1. Add a case that holds the feature to `crates/sisuc/tests/run`.
2. Write the rule in `crates/sisuc/src/generate/`. Use `expr.rs` for an
   expression of a wanted type, `stmt.rs` for a statement and `item.rs` for an
   item. Use `generic.rs` for a generic form and `mut_call.rs` for a `mut` call.
3. Keep choice 0 the smallest valid choice, because every choice is 0 when the
   bytes run out.
4. A draw moves what each later part of a seed writes. When a pinned test must
   stay on its seed, draw from another stream, as `mut_pick` does. Or gate on
   the whole input, as `leaves` does. Do not loosen a test to fit a moved seed.
5. Teach the walkers of `generate/coverage.rs` the feature. `universe()` reads
   each variant of the enums in `ast.rs`, `tir.rs` and `types.rs`. A new variant
   needs an arm in the walker of its enum, such as `ast_expr`, `ast_stmt`,
   `ast_pattern`, `tir_expr`, `tir_block`, `tir_pattern` or `ty`. Those matches
   have no `_` arm, so the build asks for the arm. A built-in method that lowers to an
   existing variant can have a row in `RECEIVERS`. With a row, each receiver
   must be generated. With no row, the bare variant must still appear, but no
   receiver is demanded. `universe()` also reads `CONVERSIONS` and `TEXT`. A
   method in `prelude.sisu` or in `METHODS` of `check/number.rs` needs no row,
   because `universe()` reads it.
6. When the feature adds a capability that no variant shows, add a key to
   `REACH` (`generate/coverage.rs`) and mark it in `Walk`. A variant that no
   valid program holds goes into `EXCLUDED`, with its reason.
7. Run `make test` and `make fuzz-gaps`. When a gap stays, because no drawn rule
   reaches the function within the seeds, use the steps in the next section.

### Add a fixed form for a generator gap

A fixed form makes the seeds reach a function. It always writes the same text,
so it finds fewer bugs than a drawn rule. Use it only for a gap. Do these steps
in this order:

1. Add a case that holds the construct to `crates/sisuc/tests/run`. The
   reference then reaches the function, so the check can see a gap.
2. Write the construct in `Gen::gap_forms` (`crates/sisuc/src/generate/item.rs`).
   An item goes into `GENERIC_GAP_ITEMS`, `ANY_GAP_ITEMS` or
   `LOWERING_GAP_ITEMS`, or into the text at the top of `gap_forms` when it fits
   none of them. A statement goes into the list of lines in `gap_forms`. Add it
   to the comment above `gap_forms`.
   Use fixed text and draw no byte from the seed, because a draw moves what each
   later part of a seed writes. The coverage test leaves this text out, so the
   form cannot hide an older key.
3. Call `reached` at the decision in `crates/sisuc/src/check/`, and put
   `#[cfg(test)]` on the call, because `reached` exists only in tests. Add the
   point to `GAP_POINTS` (`generate/coverage.rs`). A search of the program's text
   only guesses at that decision, and a near form passes it. A module that cannot
   call `check` keeps a counter, as `RESOLVE_ALL_CALLS` does. `Walk::program`
   resets the counter and turns its count into a point. A point in `mir`, `lang`
   or codegen is a counter too. Use a needle in the IR only when no text of the
   program can write it. Add the point to `LOWERING_POINTS`, and make `lowered`
   mark it.
4. Add a row to `gap_point_keys_should_mark_what_the_checker_did`, or to
   `lowering_points_should_mark_what_the_compiler_did` for a point of lowering:
   a whole program that reaches the point. Add a near program that does not
   reach it.
5. Run `generated_programs_should_reach_each_gap_rule` and
   `generated_programs_should_reach_each_lowering_rule`. They read only the
   seeds that the nightly reads. Remove the form for a moment: the test must fail.
6. When the form prints a line, update the line-count pin in
   `a_budget_program_should_finish_within_the_limit` (`crates/sisuc/src/fuzz_program.rs`).
   Update the counts in its comment too.
7. Remove the key from `fuzz/known_gaps.txt`. `make fuzz-gaps` must exit 0.

A mark must prove that the function ran. A counter does. A needle in the IR
must not match text of the program, such as a string constant. It must not
match a name that the program chooses, such as a user function or a type.
`lowered` matches a line of one kind: a `define` line, a block label at the
start of a line, or an indented `call` line. A near program that spells the
needle must not set the mark. A near program also tests that the form takes the path you
expect. For example, `"a" < "b" < "c"` goes to `check::string_chain` and never
reaches `lang::compare`, so that chain needs a generic function.

When the form finds a compiler bug, fix the bug in the same work, with its own
case in `tests/run`.

### The nightly program job

The `Fuzz programs` workflow (`.github/workflows/fuzz-program.yml`) runs
every night at 03:53 UTC for 60 minutes. It then measures `--coverage` (30
minutes at most) and `--gaps` (15 minutes at most). It works as
[the front-end job](#the-nightly-job) does, with its own corpus cache,
`fuzz-program-corpus-`, and its own concurrency group per ref, so neither job
waits for the other. On a failure it uploads `fuzz/artifacts/` as
`fuzz-program-failure`, with the `.dump` directory of each replayed crash, and
the minimized inputs as `fuzz-program-minimized`. When a scheduled run fails
or is stopped at its time limit, its `report` job opens an issue titled `Nightly fuzz failure: program`, or
comments on the open one, as for the front end. A failed `plan` job opens one
too. Nothing blocks a merge.

Program inputs are slow. Fork mode first runs each restored corpus input and
each of the 128 seeds once, one at a time. `-max_total_time` does not stop
that pass. The pass also counts toward the fuzz time. With 500 corpus inputs,
it took 16 and 18 minutes in the runs of 2026-11-06 and 2026-11-07. Those runs
fuzzed for 30 minutes, which left about 12 minutes for new inputs, so the job
now fuzzes for 60. New finds are mutants of the full-size seeds, so the pass
can get longer as nights pass. So after the restore, the "Sample the corpus" step keeps 500 inputs
at random and removes the others. Each run then starts with at most 500
corpus inputs and the seeds.
The run saves the corpus inputs and its new finds, and the next run samples
them again. A removed input is lost; the fuzzer can find its coverage again. The
summary's executions count only the fuzzing after the first pass. The summary
also gives the time of that pass. It warns when the pass took over half of the
run, because such a run tried few new inputs. It also says when no job finished,
because the number of new inputs is then not known. The job
summary also gives the corpus size before and after cmin and whether cmin
finished within its 2400 s. A cmin that does not finish leaves the corpus as it
was and puts a warning on the run, because the run stays green.

A first job, `scripts/fuzz_program_plan.py`, decides how long to fuzz and
whether to measure coverage, and sets the time limits of the fuzz step and of
the job from that. A fuzz step that passes its limit fails, and the later steps
still run, so its log and the corpus are kept. The run then fails, and a
scheduled run opens or comments on the `Nightly fuzz failure: program` issue.
The `Generator gaps` step runs only after a fuzz step that passed. On the
nightly, a new gap fails the step and so the run, and a check that did not
finish does too. The step appends its section to the job summary and uploads
`fuzz/artifacts/summary.md` as `fuzz-program-failure`, so the issue holds the
gap list or the reason. In any other run the step cannot fail the job. A run
by hand with `workflow_dispatch` takes the seconds to fuzz, 60 to 13,200, and
whether to run `--coverage` and `--gaps`. GitHub offers that only for a
workflow already on `main`.

A run by hand measures no coverage unless you ask for it. To run what the
nightly runs:

```console
$ gh api --method POST repos/sisu-lang/sisu/actions/workflows/fuzz-program.yml/dispatches \
    -f ref=main -f 'inputs[seconds]=3600' -f 'inputs[coverage]=true'
```

Then read the `Generator gaps` section of the job summary. With a new gap, the
run and the step still show success.

To fuzz a branch, open a pull request and add one label `fuzz-program`
(2 hours), `fuzz-program <n>m` or `fuzz-program <n>h`, such as
`fuzz-program 45m`. The run starts when the label is added and again on each
push, which cancels the run in progress. Removing the label stops later
pushes from starting runs; cancel a run in progress from the Actions tab. Any
`<n>m` or `<n>h` from 1 minute to 220 minutes works, which leaves the job inside
GitHub's 6-hour limit. Each label must first exist in the repository. A
pull request with two such labels fails the plan, and adding any other label
starts nothing. A labeled run always ends with `--coverage`, and with `--gaps` when the fuzz
step passed. It puts its stage lines in the job summary, and its gap section
when `--gaps` ran. It restores the
newest corpus of its own earlier runs or of `main`, and the corpus it saves
stays with the pull request. GitHub runs no workflow for a pull request with a merge conflict, so
resolve it first.

### Fix a program fuzz failure

1. Minimize the input with `--tmin`, then replay the newest
   `minimized-from-` file with `--replay` for its dump. Fewer bytes mean fewer
   generator choices and a smaller program.
2. Decide which side is wrong. A program that does not check, or a rewrite or
   known answer that is wrong by the language's rules, is a generator bug.
   Anything else is a compiler or runtime bug.
3. For a compiler or runtime bug, `program.sisu` becomes a `run/` or
   `run-fail/` case, and `stdin.txt`, when it is not empty, its `<name>.in`.
   Check its `.out` by hand, as `CODING_STANDARDS.md` asks, see the case fail,
   then fix the root cause. A runtime fix also runs `make miri`. For the bound
   check, the case is `broken.sisu`, cut down to the call: it becomes a case of
   `crates/sisuc/tests/diagnostics/`, and the checker's output must be the one
   E0154 at the replaced argument.

   For the single-mistake check, run `sisu check` on `broken.sisu`, then use
   step 2 to decide. A failure "reports no error" or "misses" is a checker bug
   when the source states the error there, because the checker went quiet. It
   is a generator recording bug when the expected offset or site is wrong.
4. For a generator bug, add a test in `crates/sisuc/src/generate/coverage.rs`
   that fails on it, then fix the generator. Never steer the generator around
   a compiler bug.

## The nightly build

The `Nightly build` workflow (`.github/workflows/nightly-build.yml`) builds
`sisu` for x86-64 Linux, ARM64 Linux and ARM64 macOS from the newest `main`
commit whose `ci.yml` push run passed. It publishes the builds as a GitHub
release `nightly-<YYYY-MM-DD>-<short SHA>`, marked latest. The release holds
the three tarballs, `install.sh`, `welcome.sisu` and `SHA256SUMS`. The install
line runs `install.sh` from `releases/latest/download/`. The term for a
published build is "nightly build" (`GLOSSARY.md`).

The workflow runs at 02:17 UTC, by hand with `workflow_dispatch`, and on a
pull request that changes its files (see "Dry run"). GitHub can delay the 02:17
run by hours (see [the nightly job](#the-nightly-job)). The logic that needs the
GitHub API is in `scripts/nightly_build.py`. It has four commands: `pick`,
`publish`, `prune` and `report`. The jobs run in this order:

| Job | What it does |
| --- | --- |
| `pick` | Chooses the commit. It takes the newest `main` commit that has a successful `ci.yml` push run. That commit must be newer than the commit of the newest `nightly-*` release. Its `.github/workflows/` tree must equal the one at the head of `main`. It writes the answer to the job summary. |
| `build` | Builds, checks and packs one tarball for each of the three targets. |
| `checksums` | Writes `SHA256SUMS` with three lines. It uploads that file, `install.sh` and `welcome.sisu`. |
| `clean-machine` | Runs `install.sh` and the site's programs on eight clean systems. |
| `installer-tests` | Runs the installer tests that need a broken or an unsupported machine. |
| `publish` | Creates a draft release, uploads the six files and publishes the draft. |
| `live-check` | Runs the install line against the real URLs. |
| `prune` | Deletes the nightly builds beyond the 14 newest. |
| `report` | Opens or updates the issue `Nightly build failure`. |

A run that finds no new green commit ends with success, and its job summary
says `no new green commit`. A run that fails before the last step of `publish`
publishes nothing, and the old nightly build stays latest. The next run picks
the newest green commit again. A failed `live-check` or `prune` comes after the
publish, so the new nightly build stays latest. The next `publish` deletes a
draft that a failed or killed `publish` leaves.

GitHub disables a `schedule` trigger after 60 days without activity in the
repository (see [the nightly job](#the-nightly-job)).

### Dry run

A pull request that changes a file on the `paths` list of the workflow runs
it. A run by hand on a branch other than `main` does the same.

Both are dry runs. A dry run builds the head commit of the branch or the pull
request and runs `pick`, `build`, `checksums`, `clean-machine` and
`installer-tests`. It skips `publish`, `live-check`, `prune` and `report`, so
it publishes nothing and opens no issue. `pick` also asks the question that
`main` would ask, and the job summary shows `main would: <answer>`. The
tarballs stay as artifacts for 7 days.

Start a dry run by hand with the Actions tab, or with
`gh api --method POST repos/sisu-lang/sisu/actions/workflows/nightly-build.yml/dispatches -f ref=<branch>`.
A run by hand on `main` is not a dry run: it can publish. A new push to a pull
request cancels the run in progress.

A dry run of a pull request behind `main` can fail with no fault in the pull
request (see "Read a failure").

### Read a failure

Find the first red job. A job that GitHub skipped is not a failure: a run with
no new commit opens no issue.

- `pick` fails when a `gh` call fails. Its other answers end with success.
- These `build` steps have rules that are not obvious:
  - `nightly_check.py version`: `sisu --version --verbose` must print a
    `commit:` line with the first 7 characters of the picked commit, and print
    nothing to stderr. A commit `unknown` means that the build had no `git`, or
    that `git` did not trust the checkout.
  - `nightly_check.py linux`: the highest strong `GLIBC_` reference is at most
    2.35, the highest `GLIBCXX_` is at most 3.4.30, and `NEEDED` holds only
    `libm`, `libz`, `libzstd`, `libstdc++`, `libgcc_s`, `libc` and the loader.
    A new library needs a decision. It does not pass by itself.
  - `nightly_check.py macos`: `otool -L` lists only `/usr/lib/` and `/System/`
    paths. `codesign -v` passes. The `minos` of one member of
    `libLLVMSupport.a` and of `libzstd.a` is at most 15.0. A rise of the macOS
    floor of 15 is the maintainer's decision.
  - `cargo about --fail`: for example, a crate has a license that
    `.config/about.toml` does not accept. The same step fails when the
    toolchain has no `share/doc/rust/COPYRIGHT-library.html`. The third-party
    file also holds the notices of LLVM's embedded code
    (`.config/notices/LLVM-EMBEDDED.txt`) and those of Rust's standard
    library. On macOS, the step that appends the `zstd` license fails when
    Homebrew has no `LICENSE` for `zstd`.
  - `nightly_check.py pack`: the tarball must hold exactly the directory
    `sisu/` with `sisu`, both runtime archives, `LICENSE` and
    `THIRD-PARTY-LICENSES.txt`. A `._` file is an error.
- `checksums` fails when `SHA256SUMS` does not have three lines.
- `clean-machine` fails in `install.sh`, in the commit check, or in
  `scripts/nightly_smoke.sh`. The commit check runs `sisu --version --verbose`
  from `~/.sisu/bin`. It prints no text when the commit differs. The smoke
  script runs each program of `site/programs/run` that has an `.out` file,
  with both allocators. Each run must exit with 0, print nothing to stderr and
  print the `.out` file. The failure line names the program and the allocator.
- `installer-tests` fails in `scripts/test_install.py` or in
  `scripts/nightly_installer_real.py`.
- `publish` ends with success and `published=false` when its own check of the
  commit fails. The job summary then says
  ``the commit is not newer than the newest nightly build``, or
  ``the newest green commit has other workflow files than `main` ``. The job
  fails when an artifact is missing: the error names the files. The job also
  fails when two artifacts hold one file name. That check comes before any
  write to the releases. The error names the file and both paths.
- `live-check` fails when an install line fails, or when the output of
  `welcome.sisu` differs from `site/programs/run/welcome.out`. It almost always
  means a URL or upload problem. It does not roll back. The nightly build stays
  published.
- `prune` fails when a `gh release delete` call fails. It names the tag on
  stderr and goes on with the other tags. A kill in `prune` is safe, because
  the next `prune` continues.
- `report` needs the label `nightly-build`.
- `pick` and `publish` fail when the newest `nightly-*` release has a tag that
  does not end with a seven-character short SHA. The error names the tag. Delete
  that release, or give it a correct tag.

`publish` and `prune` have no time cap of their own. The `timeout-minutes` of
each job is the limit.

Three failures have no bad build behind them:

- A by-hand re-run of a failed `live-check` after a newer nightly build is
  published compares the new asset with the old `welcome.out`.
- A pull request behind `main` runs the merged workflow of `main` on the head
  of the pull request. Update the branch to end it. A run by hand on a branch
  runs the file of that branch.
- A "re-run all jobs" can take the artifacts of an earlier attempt, because
  artifact ids are not in creation order. `clean-machine` then stops on the
  commit or the checksum. An exit 1 with no text from its commit check means
  that the tarball comes from another commit. A new run clears it: a run by
  hand, the next scheduled run on `main`, or a new push to a pull request.

#### The issue

When a job of a scheduled run fails or is cancelled, `report` opens the issue
`Nightly build failure` with the labels `needs-triage`, `bug` and
`nightly-build`. When an open issue with that title and label exists, it adds
a comment. The text names the run's URL and the failed jobs. A run by hand and
a dry run open no issue. A successful run does not close the issue: the
maintainer closes it. A red `main` opens no issue: `pick` skips a red commit.

#### After a failed prune

`prune` runs `gh release delete --cleanup-tag`. That call deletes the release
first and the tag second. When the tag delete fails, no later `prune` lists the
tag, because `prune` lists releases. After a failed `prune`, look for a tag
with no release. Compare the output of `git ls-remote --tags origin 'nightly-*'`
with the output of
`gh api --paginate 'repos/sisu-lang/sisu/releases?per_page=100' --jq '.[].tag_name'`.
Delete such a tag with
`gh api --method DELETE repos/sisu-lang/sisu/git/refs/tags/<tag>`.

### A bad nightly build

A commit can pass CI and every check and still have a serious bug. There is no
skip list. Marking the previous nightly build as latest moves new installs
back. `pick` does not publish the bad commit again, because it compares with
the newest `nightly-*` release. But any newer green commit that still has the
bug gets published. So:

1. Merge a revert or a fix to `main`.
2. When CI passes, run the workflow by hand on `main`.
3. If the fix takes longer and installs must not get the bad build, do these
   steps in this order:
   1. Disable the workflow:
      `gh api --method PUT repos/sisu-lang/sisu/actions/workflows/nightly-build.yml/disable`.
      A disable does not stop a run in progress.
   2. On the Actions tab, cancel each queued run and each run in progress on
      `main`. Wait until they stop.
   3. Mark the newest nightly build without the bug as latest:
      `gh release edit <tag> --repo sisu-lang/sisu --latest`.
   4. When the fix merges, enable the workflow:
      `gh api --method PUT repos/sisu-lang/sisu/actions/workflows/nightly-build.yml/enable`.
   5. When CI passes, run the workflow by hand on `main`.

### The gap between the two downloads

`install.sh` gets `SHA256SUMS` and the tarball in two requests. If a new
nightly build is published between them, the two files come from different
builds. This gap is a few seconds long and opens once a day. Sisu accepts it:

- The checksum finds the mismatch. The install stops before anything changes,
  and a second run of the install line works.
- An older `install.sh` that gets a newer tarball with another layout also
  stops safely. It checks that the three files are there before it moves them.

To close the gap, `publish` would write the tag into `install.sh`. Then the
published file would differ from the file that `clean-machine` ran. `fetch` in
`install.sh` holds a `shortcut:` comment for the gap. If users report this
mismatch, write the tag into the installer.

### Two installs at the same time

`install.sh` takes the lock `~/.sisu/install.lock` before it changes anything.
The lock is a symbolic link, and its target is the PID of the run. A second run
that starts while the first run is alive stops at once. It prints that another
install is running, and it changes nothing. The lock of a run that was killed
does not stop the next run. The next run sees that the PID is not alive. It
removes the lock and goes on. Without the lock, two runs would share
`~/.sisu/tmp` and could delete the compiler.

### Pruning

`prune` keeps the 14 newest nightly builds. It counts every published release
whose tag starts with `nightly-`, also one with a malformed tag, and orders
them by `published_at`. It deletes the others with their tags. It reads only
`nightly-*` tags, so it cannot touch another release. It runs only after
`live-check` succeeds, so a run that publishes nothing prunes nothing.

### The tests

- `scripts/test_install.py`, `scripts/test_nightly_build.py`,
  `scripts/test_nightly_check.py` and `scripts/test_nightly_workflow.py` run in
  the `python-tests` hook. The tests of `nightly_build.py` use a fake `gh` and
  stored API replies. The tests of `install.sh` use fake system commands.
  `SISU_TEST_SH` names another shell for them, such as `bash --posix`. The
  workflow test reads `nightly-build.yml` as text.
- `scripts/nightly_installer_real.py` needs a real machine: Docker on Linux,
  macOS on a Mac. Its name does not match `test_*.py`, so no hook runs it. The
  `installer-tests` job runs it with `SISU_ARTIFACTS=<dir>`. The directory holds
  the tarball of the host, `install.sh` and `SHA256SUMS`.
- The end-to-end tests of `crates/sisuc/tests/cases.rs` do not run against a
  release `sisu`. They find the binary with `CARGO_BIN_EXE_sisu` at compile
  time. The eight `clean-machine` rows run the site's programs with
  `scripts/nightly_smoke.sh`.

## The growing proof program

`selfhost/lexer.sisu` is Sisu's lexer, written in Sisu. It is the first
version of the growing proof program (see [the roadmap](roadmap.md#the-growing-proof-program)).
It reads standard input and prints tokens in the format of
`sisu build --emit tokens`. Multiline string tokens span multiple lines, with
`\r\n` normalized to `\n`. It follows the clean path only: on input that has
a lexer error, its output is not defined, and it can panic.

The program has two passes. The first pass reads each line with `read_line`
and walks its `chars()` once. It keeps every token of the input in an array.
The second pass judges each run of `;` as `separate` and `judge` in
`crates/sisuc/src/lexer/mod.rs` do, and prints the tokens.

Run it by hand on a file:

```console
$ target/debug/sisu run selfhost/lexer.sisu < crates/sisuc/tests/run/fib.sisu
```

The check is a set of tests:

- `cases.rs` has one `selfhost_lexer` case for each `.sisu` file under
  `crates/sisuc/tests/`, for each file under `selfhost/`, and for the two
  compiler sources `prelude.sisu` and `lang.sisu`. `sisu build --emit tokens`
  runs once on the file. If it exits 0, the plain, the `-O2` and the
  `--rc-checks` build of the lexer must print the same tokens, byte for byte.
  If it exits 1 with a diagnostic code on standard error, the file has a lexer
  error and is excluded. Any other result fails the case with the exit status
  of `sisu`.
- `selfhost_corpus_should_compare_a_file_from_each_directory` in `programs.rs`
  names files that must be compared, with the lexer run on each, and a file
  that must be excluded. An excluded case passes, so this test makes sure that
  the check cannot pass with nothing compared.
- `all_tokens.sisu` in `crates/sisuc/tests/tokens/` holds every kind of token,
  every reserved word and each rule of the lexer. A unit test in the lexer fails
  when a kind has no token in it.
- The four `selfhost_valgrind_` tests run the plain and the `-O2` build of the
  lexer under Valgrind on `all_tokens.sisu` and on `lexer.sisu`.

`support::selfhost` builds the lexer once for a test run and keeps the builds
in `target/tmp/selfhost`.

A change to the rules of the lexer changes `selfhost/lexer.sisu` in the same
pull request, because the check fails when the two lexers differ. For
example, when a top-level `type` makes a `;` run behave as `const` does, the
change goes into `separate` and into the program together.

CodSpeed has two benchmarks of the lexer. `selfhost_lexer` runs the `-O2`
build once on `bench/features/selfhost_lexer/input.sisu`.
`scripts/codspeed-prep.sh` fails when its output differs from the tokens that
`sisu build --emit tokens` prints for that file. `build_selfhost_lexer` is an
`-O2` build of the lexer. The input is fixed: do not change it, so that the
numbers compare between commits.

## Compile and run a program

`sisu build` takes a source file and writes the executable, named after the file
without its extension, in the current directory; `-o` names it:

```console
$ cargo build --workspace
$ target/debug/sisu build crates/sisuc/tests/run/fib.sisu
$ ./fib
832040
```

`sisu run` caches clean executables (builds with no warnings) for files and
inline programs. On a miss, it builds in a staging directory inside the cache,
moves the executable into place, and runs it. When a build has warnings, or
caching is disabled or unavailable, it builds in a private temporary directory. The cache lives in `$SISU_CACHE_DIR/run`, else in
`$XDG_CACHE_HOME/sisu/run` when `XDG_CACHE_HOME` is absolute, else in
`~/Library/Caches/sisu/run` on macOS or `~/.cache/sisu/run` on Linux.
`SISU_CACHE_MAX_SIZE` sets the LRU size cap (default 1 GiB) and accepts
`unlimited`, `0`, bytes, binary suffixes (`K`/`KiB`–`T`/`TiB`), or decimal
suffixes (`KB`–`TB`). `--no-cache` bypasses lookup and storage once without
replacing a stored entry. `-v` or `--verbose` logs cache decisions to stderr
and conflicts with `--format json`. Because the cache key omits `cc` and `PATH`,
an external `cc`, libc, or `libasan` upgrade can leave a broken cached entry.
Delete the cache directory, or set `SISU_CACHE_DIR` to a new directory, to
clear stale entries.

The program shares `sisu`'s stdin, stdout and stderr. It gets everything
after the file as its arguments (a `--` there is not passed on). Its exit code
is `sisu`'s, or 101 on a panic. `sisu`'s own flags go before the
file. A program that does not compile does not run, and `sisu` exits with 1:

```console
$ target/debug/sisu run crates/sisuc/tests/run/fib.sisu
832040
$ target/debug/sisu run -O2 wc.sisu words.txt
```

`-e` gives an inline program in place of the file, to `build`, `run` and
`check`. The text is a whole program, and diagnostics and panics name the
source `<inline>`. `build -e` needs `-o`, because there is no file name to
take the output name from. After `run -e code`, every argument except a
first `--` is the program's:

```console
$ target/debug/sisu run -e 'fn main() { let x = 2; print(x * 21) }'
42
$ target/debug/sisu check -e 'fn main() { print(1 }'
$ target/debug/sisu build -e 'fn main() { print(1) }' -o one
```

`sisu --version` prints `sisu <version>`. With `--verbose` (`-vV`), it adds the
commit, the host and the LLVM version. A bug report needs them because each
nightly build prints the same version. A wrong command line exits with 2, so it
differs from a program that does not compile (1). When stderr cannot take the
report, for example on a full disk, `sisu` exits with 1. `build` still writes
its output, and `run` does not start the program. A reader that stops early, as
in `sisu check a.sisu 2>&1 | head -1`, is not an error. `sisu help` and `sisu`
alone print the usage.

`sisu` links every program with `libsisu_runtime_mimalloc.a`, or with
`libsisu_runtime_system.a` for `--allocator system`, which it looks for next to
its own executable. `cargo build --workspace` puts both archives and `sisu`
there, and so does an install from a nightly build. `cargo build -p sisuc`
does not build the runtime.

When a program breaks a rule, `sisu` prints a diagnostic to stderr and exits
with code 1. Take this `bad.sisu`:

```
fn main() {
    let x: bool = 1
}
```

```console
$ target/debug/sisu build bad.sisu
error[E0032]: expected `bool`, found `i64`
 --> bad.sisu:2:19
  |
2 |     let x: bool = 1
  |            ----   ^
  |            |
  |            declared as `bool` here

sisu: 1 error
sisu: for more on a code, run `sisu explain <code>`: E0032
```

When a compiled program fails at runtime, for example by dividing by zero,
it prints a panic to stderr and exits with code 101:

```console
$ target/debug/sisu build crates/sisuc/tests/run-fail/div_zero.sisu
$ ./div_zero
sisu: panic at crates/sisuc/tests/run-fail/div_zero.sisu:2:5: division by zero
```

`print` writes into a buffer that the runtime owns, as C stdio does: a line
at a time when standard output is a terminal, in blocks of 8 KiB otherwise.
The runtime flushes the buffer when `main` returns, before every Sisu panic
message, and before the `--rc-checks` exit message, so a panic's stdout lines
come out before its stderr line. A program that an outside signal kills, such
as a stack overflow, loses what is still in the buffer.

A `print` or the final flush that cannot write to standard output is a panic
too, for example when the disk is full:

```console
$ ./program >/dev/full
sisu: panic: standard output could not be written: No space left on device (os error 28)
```

A pipe with no reader is the exception, as in C: writing to it kills the
program with SIGPIPE. A panic ignores SIGPIPE on its way out, so it exits with
code 101 even when nothing reads standard error.

## Build the site

The website is built from `site/` and the docs by one script. Its one
prerequisite is [uv](https://docs.astral.sh/uv/); it needs no Rust and no LLVM.

```console
$ make site   # tests the build, then builds site/_site
```

CI runs the same target. The `Site` workflow (`.github/workflows/pages.yml`)
deploys `site/_site` to `sisu-lang.org` on Cloudflare Workers Static Assets
(`wrangler.jsonc`). It runs on pushes to `main` touching `site/**` or
`docs/**`, and on manual dispatch.

The language reference is in `docs/reference/`, one Markdown page for each
construct. `site/data/reference.toml` gives the order of the pages and a
description for each. The build fails when a page is not in that file or the
file names a page that does not exist. The test binary `reference`
(`crates/sisuc/tests/reference.rs`) makes one test for each example on a page.
What the test does depends on the kind of example:

- An error example: the test runs `sisu check` and compares the diagnostics
  with the markers on the page. It does not build the example.
- A pending example: the test runs `sisu check` and makes sure that the
  example does not compile yet.
- A `no-run` example: the test builds the example and does not run it.
- All other examples: the test builds and runs the example and compares its
  output with the page.

Each warning from an example that builds must have a warning marker on its
line.

`make test` runs these tests.

### Rule IDs

A page that has joined gives each rule an ID, and a test names the ID. A page
joins when the text of one of its list items starts with `{#`. The index,
`README.md`, never joins. A page that has not joined needs no ID and no test.

A rule is one top-level item of a list of rules: a bullet list after a label
that is only bold text (`**Rules**`), with at most one more paragraph between
the label and the list. A nested item belongs to its parent item. A bullet in any
other list is not a rule.

To add a rule to a joined page:

1. Start the item with the ID in braces, with no character before it. Write one
   space after it. Write the text of the rule on the same line. Example:
   ``- {#strings.text.null} A string can hold the null character `\0`.`` The
   site hides the prefix.
2. Name the ID `<page>.<section>.<name>`. It has two or more parts that are
   lowercase letters, digits and single hyphens, and each part starts with a
   letter. The first part is the file name of the page, without `.md`. An ID is
   unique on its page, and it does not change when the wording of the rule
   changes.
3. Run `make test`. The `reference::<page>::rules` trial fails. Its message is
   `` `<id>` has no test. Add `r[verify <id>@<hash>]` to a test that proves it. ``
   The message gives the marker with the right hash.
4. Put the marker in a comment line of the test that proves the rule, alone on
   its line. A `.sisu` case in `crates/sisuc/tests/run` puts it in its header
   comment. A Rust test puts it in its doc comment. One test can name many rules,
   one marker line for each rule. Do not put a marker in `site/programs/`, which
   the site shows. A comment line that starts with `r[` is read as a marker, so a
   GIVEN line does not start with `r[`.

The site and the check must read a rule in the same way. A test makes rule
pages from parts and writes the check's verdict on each to
`crates/sisuc/tests/reference_checker/rule_ids.json`. `make site` builds each
page of it and compares the IDs. After a change to how the check reads
rules, rewrite the file with `SISU_BLESS=1 cargo nextest run --test reference_checker`
and read its diff.

A rule in a section that holds a `sisu pending` example needs an ID but no test.
A section starts at a `##` or `###` heading. It ends at the next heading of any
level. A pending example under a `####` heading puts no rule in development. A
section that holds a `sisu pending` example and a plain `sisu` example is a
fault. Put the pending part under its own heading.

When the text of a rule changes, its hash changes. The trial then fails with
this message, followed by the file and line of each marker:
``the text of `<id>` changed. Its hash is now @<hash>. Read these tests again, then change each marker's hash:``
Read each test again. Check that it still proves the rule. Then change the hash in
each marker. No command changes the hashes for you. A rename of the section or a
change of a link target does not change the hash.

The `reference::markers` trial reads each `.rs` and `.sisu` file under `crates/`.
It fails with ``no rule has the ID `<id>`.`` for a marker whose ID is on no joined
page. It fails with ``this marker has a bad form`` for a marker line that does not
parse. Delete or move the markers of a rule that you remove.

To convert a page:

1. Give each rule an ID, in one change. A page cannot join in part.
2. Move each bullet that no test can prove into the prose of the page. For
   example, a bullet about how the compiler is built tells nothing about what a
   program does.
3. Split a section that holds a pending example and a plain example.
4. Add the markers, with `make test` as the list of what is missing.

Each later page joins in its own pull request. `docs/reference/strings.md` is the
first.

## Look inside the compiler

These flags run the pipeline up to one stage and stop there.
[Architecture](architecture.md) describes the stages.

| Command | Prints |
| --- | --- |
| `sisu build --emit tokens file.sisu` | The lexer's tokens |
| `sisu build --emit ast file.sisu` | The parser's syntax tree |
| `sisu build --emit tir file.sisu` | The checker's typed tree, `tir`, after `mono` has copied each generic function, struct and enum once per list of type arguments, such as `first<i64>`; it also shows each prelude function that the program reaches, such as `[i64].sum`. Its first line, `// mono: fast path` or `// mono: instantiated`, says which path `mono` took |
| `sisu build --emit mir file.sisu` | The mid-level IR, `mir`, after parameter inference, the reuse pass, the ownership pass, the hoist, elaboration and pair removal: every copy, move and release is a statement, a borrowed parameter is marked `borrow`, a slice that reads its base in place prints no `move`, a `match` arm that takes its scrutinee apart prints `take_apart` and `free`, and a construction that builds into a freed box prints `into [..]`; it also shows each prelude function that the program reaches |
| `sisu build --emit ir file.sisu` | The LLVM IR, before and after `always-inline,mem2reg` |
| `sisu build -O2 --emit ir file.sisu` | The LLVM IR, before and after LLVM's `default<O2>` pipeline |
| `sisu build -O3 --emit ir file.sisu` | The same, with the `default<O3>` pipeline |
| `sisu build --emit ir-raw file.sisu` | The LLVM IR before any pass, as one module that LLVM's `opt` reads |
| `sisu build --rc-checks --emit ir-raw file.sisu` | The same, with the count checks of `--rc-checks` built in |
| `sisu build --timings file.sisu` | The time of each stage, one `timings:` line each, on stderr after the diagnostics. It also works with `--emit <output>`, which times only the stages that make it, and on `sisu check` |
| `sisu build --codegen-units 1 file.sisu` | One LLVM module, optimized as a whole, as before codegen units; the default splits a large program into at most 8 units ([ADR 0045](adr/0045-codegen-units-split-by-default.md)). With `--emit ir` or `--emit ir-raw` and more than one unit, `sisu` prints each unit under a `; codegen unit` header; one unit prints with no header |
| `sisu check file.sisu` | Only diagnostics; exits with code 1 if any is an error |
| `sisu test [OPTIONS] file.sisu [FILTER]` | Builds one test binary and runs each matching `@test` function in its own child process (`--list`, `--filter`, `-j`, `--timeout`, `--nocapture`, `--format json`, `-e`) |
| `sisu verify [OPTIONS] file.sisu` | Runs six verification gates with `--rc-checks`, ASan on Linux (`--no-asan` disables it), and diff-scoped coverage (`--since`, `--all-coverage`, `--min-coverage`, `-j`, `--timeout`, `--format json`, `-e`) |
| `sisu explain E0001` | The explanation of a diagnostic code, in any case; unknown codes exit with code 1 |

`--timings` does not stop the pipeline early: it only adds the `timings:` lines.
It ends with an `other` line and a `total` line. `total` is the wall time from
the start of the command to the end of its work. `other` is the rest of
`total`: reading the file, printing the diagnostics and the emitted output, and
the time between stages. In a split build, the `codegen`, `optimize` and
`object` lines give the slowest unit, a `codegen units:` line gives the count,
and the stage times can add up to more than `total`, because the units run on
several threads. This is `sisu check --timings selfhost/lexer.sisu`, on a release build:

```text
timings: lex           0.4 ms   15.2%  946 lines  2.2M lines/s  4779 tokens  11.1M tokens/s
timings: parse         0.8 ms   28.0%  946 lines  1.2M lines/s
timings: prelude       0.1 ms    2.3%
timings: check         1.4 ms   48.6%  946 lines  687.3k lines/s
timings: other         0.2 ms    5.9%
timings: total         2.8 ms  100.0%
```

- The line and token counts are those of your file only. The prelude is not
  counted.
- Tokens are the lexer's tokens without `Newline` and `Eof`. This token count
  is not the token count of the compile-speed comparison.
- The `prelude` line is the lex and parse of the prelude. The `check` line
  includes the check of the prelude.
- A rate is `-` when its time or its count is zero.
- When the lex stops, as it does on `print(1]`, the lex line has no
  throughput.
- `--timings` does not work with `--format json`, and `sisu run` does not take
  it.

`--format json` writes JSON Lines. `build`, `run` and `check` write
diagnostics, tool errors and a closing summary to stderr. `test` and `verify`
write all JSON Lines to stdout and leave stderr empty. `explain` does not take
it. [Diagnostic codes](diagnostics/README.md#json-output) describes the objects.

`-O2` or `-O3` works with `--emit ir` and when building an executable:
`sisu build -O2 file.sisu`.

`sisu build --linker lld file.sisu` links with `ld.lld` instead of `cc`'s
default linker; `bfd`, `gold` and `mold` work the same way. `sisu` passes the
name to `cc -fuse-ld=`. On Linux, `sisu` first runs
`cc -fuse-ld=<name> -Wl,--version`, so a linker that `cc` cannot find stops the
build before the compile. When that check or the link fails and `ld.<name>`
(`ld64.<name>` on macOS) is not on `PATH`, the error names it, where gcc names only `ld`. `--linker` works only
when building an executable.
`scripts/install-llvm.sh` puts `ld.lld` in `.llvm/23/bin`; the tests put that
directory on `PATH`, or in gcc's `COMPILER_PATH`, for the `--linker lld` tests.
On macOS, Apple's clang has no `bfd`, and for `lld` it runs `ld64.lld`, which
`.llvm/23` does not have, so the tests that link with `--linker` run only on
Linux.

`sisu build --allocator system file.sisu` links the runtime on the System
allocator, where a program otherwise allocates with mimalloc. Valgrind and ASan
track `malloc` and see no block that mimalloc hands out, so a program you run
under Valgrind by hand needs this build; `--sanitize address` selects it for
you. `--allocator` works only when building an executable, and `sisu run`
takes it too.

`sisu build --sanitize address file.sisu` builds an executable that AddressSanitizer
checks: it reports a memory error, and a leak at exit, and then fails.
`sisu run` takes the flag too. The compiler runs LLVM's ASan pass on the module.
The link adds `-fsanitize=address`, so the C compiler that `cc` runs must have
its ASan runtime. With GCC, a missing `libasan` shows as the `cc failed`
error. ASan sees only blocks from `malloc`.
So the flag selects the System allocator when you give no `--allocator`, and
`--allocator mimalloc` with it is a usage error. `--sanitize` works only on
Linux and only when building an executable. A panic keeps exit code 101 and
prints no ASan report, unless LeakSanitizer finds a leak. A leak report sets
another exit code at any `-O` level. For example, an unreachable cycle that
exists when the panic runs is a leak. At `-O2`, the last pointer to a live
object can be dead when the panic runs. To run a sanitized build by hand, set
`ASAN_OPTIONS=fast_unwind_on_malloc=0:detect_stack_use_after_return=1`, as the
harness does (Build and test). `make test` builds every `run/` case this way on
Linux.

`sisu build --rc-checks file.sisu` builds an executable that checks its
reference counts. Before each retain or release, it checks that the count is
at least 1. Before each read of a string, box or array local, it checks the
reference. A compiler bug could have moved it out.
At a normal exit, it checks that no object is still allocated.
A failed check prints a line that starts with `sisu: rc check:` and exits
with code 102. `--rc-checks` works only when building an executable or with
`--emit ir` and `--emit ir-raw`, which then print the module with the checks
built in. A use after free often goes unseen: the
freed memory may still hold a count of 1 or more. Valgrind and ASan find those.

## Add a diagnostic code

Every code ships complete in one change. A new code takes the next free
number in its series, `E` for errors and `W` for warnings.

1. Write `docs/diagnostics/<CODE>.md` in the shape that
   [the README](diagnostics/README.md#explanations) describes, and add its
   row to the README table. The `codes!` table `include_str!`s the file, so
   the crate does not build without it.
2. In `crates/sisuc/src/diagnostic/registry.rs`, add a row to the `codes!`
   table, which is where the number is chosen. `codes!` generates
   `DiagnosticKind::code`; a variant that reports an existing code joins that
   code's row, as `Mismatch | PatternMismatch` does. Add a `DiagnosticKind`
   variant and its arm in `From<DiagnosticKind> for Diagnostic`, with the
   message, labels, help and fixes. A fix is safe only when applying it
   removes the diagnostic and adds no lexer or parser error (ADR 0054).
   Every other fix is an unsafe fix. An idiom fix is safe
   only if the edited source also checks cleanly. When in doubt, it is unsafe.
   A rule need not look for comments or stray characters inside the text its
   fix deletes: `front_end::sound_fixes` makes that fix unsafe for it.
3. Report the variant from the lexer, parser or checker.
4. Add the fixture `crates/sisuc/tests/diagnostics/<CODE>.sisu` with leading
   `// GIVEN`, `// WHEN` and `// THEN` lines, and a `<CODE>-<case>.sisu` for
   each other shape. Create the `.err` and `.json` files empty, then fill them
   with `SISU_BLESS=1` as above and read them.
5. Add unit tests that assert the code and its `(line, col)`. A safe fix
   also gets a test that applies it to an input other than the explanation's
   example and checks that the code is gone.

The tests in `diagnostic/explanations.rs` fail when a code lacks its
explanation, its README row or its fixture, or when a Broken program does not
report exactly its code. They also run every Fixed program, and every Broken
program with its safe fixes applied, through the checker, so the checker
must accept any syntax those programs use.

## Repository layout

| Path | What it is |
| --- | --- |
| `crates/architecture` | `sisu-architecture`, the static-rule and module-layer tests for `sisuc`. |
| `crates/sisuc` | The compiler: lexer, parser, checker, codegen and linking. |
| `crates/sisuc/tests/run`, `run-fail`, `diagnostics` | End-to-end cases, each with the output it must print. |
| `crates/sisuc/tests/programs` | The programs the small-stack tests run. |
| `crates/runtime` | `sisu-runtime`, the runtime's code: a Rust library with a C ABI. |
| `crates/runtime-mimalloc`, `crates/runtime-system` | `sisu-runtime-mimalloc` and `sisu-runtime-system`, the static archives that link it, on mimalloc and on the System allocator. Every compiled program links one. |
| `bench` | The benchmark programs, under `features/` the Sisu-only ones for CodSpeed, and under `compile/` the compile-speed units and the saved counts that the tests of `scripts/scaling.py` read. |
| `selfhost` | The lexer in Sisu, `lexer.sisu`, which the tests check against `sisu build --emit tokens` (see [The growing proof program](#the-growing-proof-program)). |
| `codspeed.yml`, `codspeed-main.yml` | The CodSpeed benchmark lists: `codspeed.yml` on every run, `codspeed-main.yml` on pushes to `main` only. |
| `.greptile/` | The settings of the Greptile pull request review. Its findings are advice; CI is the merge gate. A `@greptileai` comment starts a review again. |
| `.github/workflows/claude-review.yml` | The Claude review of a pull request. It runs only when a comment on the pull request holds `@claude review`, on the Claude subscription of the `CLAUDE_CODE_OAUTH_TOKEN` secret. It uses Opus 5.5 at medium effort and writes inline comments. Its findings are advice. GitHub runs the workflow from `main` only, so a change to it takes effect after the merge. |
| `fuzz` | The fuzz targets, `front_end` and `program`, in their own Cargo workspace, run by `scripts/fuzz.sh`. |
| `ruff.toml`, `pyrefly.toml` | The rules for each tracked Python file: Ruff for lint and format, Pyrefly for types. The Python hooks of `prek.toml` run them (see `CODING_STANDARDS.md`, Python). |
| `Makefile` | The entry point for the commands; `make help` lists its targets. |
| `scripts` | `install-llvm.sh`, `mutants.sh`, `coverage.sh`, `codspeed-prep.sh`, `fuzz.sh`, `fuzz_program_plan.py`, which plans each run of the program fuzz workflow, `fuzz_seeds.py`, which writes the program fuzzer's 128 seeds, `fuzz_gaps.py`, which finds the generator gaps, `text_limits.py`, which checks the sentence, comment and banned-phrase limits on changed text or on a whole file such as a pull request body, `watch_pr.py`, which waits for the next review with text, comment from someone other than you, or check result of a pull request (and reports whether a review is pending when checks pass), `pr_threads.py`, which lists the review threads of a pull request, open ones first, `diag_diff.py`, which compares the diagnostics of two `sisu` builds for a review and, with `--apply`, checks each safe fix that only one of them gives, `golden_diff.py`, which checks that a re-bless only reworded expected files, `count_instructions.py`, which counts the instructions of one `sisu` command on a base commit and on the working tree, `scaling.py`, which finds the shapes of program for which a compiler stage is superlinear, `open_pr.py`, which opens a pull request from a title and a body file, `merge_pr.py`, which squash-merges a pull request once its checks pass (`--cleanup` removes the worktree of one merged in the UI), and the scripts prek hooks run, such as `check-expect-messages.sh` and `slow_tests.py`. |
| `scripts/footprint_gate.py` | Checks stripped binary size, peak RSS and `hello` start-up instructions against `scripts/footprint-baseline.json` (`make footprint`). |
| `scripts/nightly_build.py` | The steps of the nightly build workflow that use the GitHub API: `pick`, `publish`, `prune` and `report`. |
| `scripts/nightly_check.py` | The checks of the nightly build: the binary's commit, its Linux and macOS libraries, and the tarball's names. |
| `scripts/nightly_smoke.sh` | Runs each site program that has an `.out` file with both allocators, on a clean machine of the nightly build. |
| `scripts/nightly_installer_real.py` | The installer tests that need a real machine, which `SISU_ARTIFACTS` points at. |
| `site` | The website's pages, data and build script (`make site`). |
| `install.sh` | The installer, which the nightly build publishes as a release asset (see [The nightly build](#the-nightly-build)). |
| `.config/about.toml` | The settings of `cargo-about`, which writes the third-party license file of a nightly build's tarball. `about.hbs` and `notices/` sit beside it. |
| `docs` | Architecture, roadmap, decisions (`adr/`) and agent guides (`agents/`). |
