# Testing and verification

Sisu puts tests beside the code that they check. A test is an ordinary top-level function marked with [`@test`](attributes.md). The built-in `assert` checks conditions and prints both sides of a failing comparison.

```sisu
fn add(a: i64, b: i64) -> i64 {
    a + b
}

@test
fn adds_two_numbers() {
    assert(add(2, 3) == 5)
}

fn main() {
    print(add(2, 3))             // 5
}
```

`sisu build` and `sisu run` check every `@test` function and keep it as live code, then leave it out of the executable. `sisu test` runs each test in its own child process. `sisu verify` runs strict checks and diff-scoped coverage.

## `@test`

Place `@test` on its own line above a top-level function. A `@test` function takes no type parameters, takes no parameters, and returns `unit` (or omits the return type).

```sisu
@test
fn checks_addition() -> unit {
    assert(2 + 2 == 4)
}

@test(timeout: 5, panic: "overflow")
fn rejects_overflow() {
    let big = 9223372036854775807
    let _x = big + 1
}

@test(skip: "waiting for later work")
fn skipped_check() {
    assert(false)
}

fn main() {}
```

- `timeout` is an optional integer in seconds, from `1` to `4294967295`. [E0178](../diagnostics/E0178.md)
- `panic` is an optional non-empty, single-line printable string. The test passes when it panics (exit code 101) and the runtime panic message contains that text. [E0178](../diagnostics/E0178.md)
- `skip` is an optional non-empty, single-line printable string that explains why the test does not run. [E0178](../diagnostics/E0178.md)
- `main` cannot carry `@test`. [E0192](../diagnostics/E0192.md)
- Type parameters, value parameters, and non-`unit` return types on `@test` are errors. [E0193](../diagnostics/E0193.md)
- Calling a `@test` function directly is an error. [E0194](../diagnostics/E0194.md)
- Only top-level functions take `@test`. Methods, types, constants, interfaces and `extend` blocks reject it. [E0180](../diagnostics/E0180.md)
- `@test` functions and the helpers that they call stay live in `sisu check`, `sisu build` and `sisu verify`. [W0012](../diagnostics/W0012.md)
- In `sisu check`, `sisu test` and `sisu verify`, a file with at least one `@test` needs no `main`. In `sisu build` and `sisu run`, `main` is still required. [E0028](../diagnostics/E0028.md)

## assert

`assert` is a prelude function with two forms: `assert(condition)` and `assert(condition, message)`. It returns `unit` and stays active at every optimization level.

```sisu
fn main() {
    assert(1 < 2)
    assert("a" == "a", "strings match")
}
```

When a condition is `false`, `assert` panics with exit code 101 and names its source location.

```sisu panics
fn main() {
    let total = 41
    assert(total == 42)
}
```

```stderr
sisu: panic at example.sisu:3:5: assertion failed: total == 42
  left:  41
  right: 42
```

**Rules**

- `condition` has type `bool`. A `never` expression is an error. [E0043](../diagnostics/E0043.md)
- The optional `message` has type `string`. It runs only when `condition` is `false`.
- `assert` takes one or two positional arguments. A wrong argument count is [E0053](../diagnostics/E0053.md). A label is [E0055](../diagnostics/E0055.md). A `mut` argument is [E0167](../diagnostics/E0167.md).
- A 2-operand comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`) on a copyable type evaluates each side once and prints `left:` and `right:` on failure. Strings and characters are quoted. Structs and enums show through `Display`.
- Non-comparison conditions, comparison chains (`a < b < c`), and move-only comparisons print only `assertion failed: ...`.
- `assert` cannot be shadowed at top level. Locals, parameters, fields and methods may use the name. [E0034](../diagnostics/E0034.md)
- `assert` cannot run in a `const` initializer. [E0086](../diagnostics/E0086.md)
- `assert` on an optional comparison, such as `assert(opt == None)`, emits no optional-print warning ([W0015](../diagnostics/W0015.md)).
- Calls to `assert_eq` and `assert_ne` report [E0052](../diagnostics/E0052.md) with help text that points to `assert(a == b)` and `assert(a != b)`.

## `sisu test`

`sisu test` builds one test binary and runs each matching `@test` function in its own child process.

```sh
sisu test math.sisu
sisu test math.sisu adds
sisu test --filter adds math.sisu
sisu test --list math.sisu
sisu test -j 4 --timeout 5 --nocapture math.sisu
sisu test --format json math.sisu
sisu test -e '@test; fn ok() { assert(true) }'
```

Sample output:

```text
running 2 tests (math.sisu)
  ok   adds_two_numbers (10 ms)
  skip skipped_check (waiting for later work)

sisu test: 1 passed, 0 failed, 1 skipped (76 ms)
```

**Rules**

- Results print in declaration order, even when tests run in parallel with `-j`.
- `-j` defaults to the number of available processors.
- Each child starts with closed standard input (`read_line()` returns `None`).
- `--timeout` sets the default per-test timeout in seconds (default `10`). `@test(timeout: N)` overrides it for one test.
- `--nocapture` prints captured stdout and stderr for passing tests too.
- `--list` prints matching test names without building or running.
- `sisu test` exits `0` when all matching tests pass, `1` when any test fails or times out, and `2` on usage errors.
- When a non-empty filter matches zero tests, `sisu test` exits `1`.
- On a file with no `@test` functions and no filter, `sisu test` exits `0`.
- `sisu test` also accepts the shared build flags: `-O`, `--rc-checks`, `--sanitize`, `--allocator`, `--linker`, `--codegen-units` and `--format json` ([The command line](cli.md)).
- With `--format json`, all JSON Lines write to stdout and stderr stays empty ([JSON output](../diagnostics/README.md#json-output)).

## `sisu verify`

`sisu verify` is a strict acceptance gate with six gates. The text report writes hyphenated names (`tests-present`, `no-skipped`), and the JSON report writes underscores (`tests_present`, `no_skipped`):

1. `check`: zero compile errors, zero warnings and zero `todo`.
2. `tests-present` (`tests_present`): at least one `@test` function exists.
3. `no-skipped` (`no_skipped`): no test carries `@test(skip: ...)`.
4. `tests`: every non-skipped test passes with `--rc-checks` enabled, plus AddressSanitizer on Linux unless `--no-asan` is set.
5. `assertions`: every passing non-panic test executes at least one `assert`.
6. `coverage`: required coverage points meet `--min-coverage` (default `100`).

```sh
sisu verify math.sisu
sisu verify --since origin/main math.sisu
sisu verify --all-coverage --min-coverage 90 math.sisu
sisu verify --format json math.sisu
```

Sample output:

```text
sisu verify: math.sisu (asan=enabled, rc-checks=on, min-coverage=100%)
  check          PASS (0 errors, 0 warnings, 0 todo)
  tests-present  PASS (1 test)
  no-skipped     PASS (0 skipped)
  tests          PASS (1/1 passed)
  assertions     PASS (1/1 non-panic tests asserted)
  coverage       PASS (100.0% — 1/1 coverage points, need 100%)

sisu verify: PASSED (73 ms)
```

**Rules**

- `sisu verify` builds at `-O0` with compiler-native coverage instrumentation.
- It tracks function and method entries and control-flow outcomes in user code. It excludes `prelude.sisu`, `lang.sisu`, compiler-generated conformances, `@test` bodies, `main`, and expressions inside `assert`.
- By default, coverage scopes to `git diff` against `HEAD`. Clean, untracked, non-git, or `-e` inputs fall back to whole-file coverage.
- `--since <REV>` checks coverage against another Git revision. It conflicts with `--all-coverage` and `-e`.
- `--no-asan` disables AddressSanitizer on Linux. On macOS, `asan` is recorded as `"unsupported"`.
- `sisu verify` also accepts `-j`, `--timeout`, `--linker` and `--codegen-units` ([The command line](cli.md)).
- `sisu verify` rejects test filters.
- It exits `0` when every gate passes, `1` when any gate fails or a tool error occurs, and `2` on usage errors.
- With `--format json`, all JSON Lines write to stdout and stderr stays empty ([JSON output](../diagnostics/README.md#json-output)).
