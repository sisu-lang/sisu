# The command line

The `sisu` compiler builds, runs, checks, tests and verifies Sisu programs, and explains diagnostic codes.

```sh
sisu run hello.sisu
sisu build -O 2 hello.sisu -o hello
sisu check hello.sisu
sisu test hello.sisu
sisu verify hello.sisu
sisu explain E0001
```

## Commands

| Command | Action |
| --- | --- |
| `sisu build [OPTIONS] <FILE \| -e CODE>` | Compile a program into an executable, or print one compiler stage with `--emit` |
| `sisu run [OPTIONS] <FILE \| -e CODE> [ARGS...]` | Compile a program, run it with `ARGS`, and exit with its exit code |
| `sisu check [OPTIONS] <FILE \| -e CODE>` | Report diagnostics without building an executable |
| `sisu test [OPTIONS] <FILE \| -e CODE> [FILTER]` | Build and run matching `@test` functions ([Testing and verification](testing.md#sisu-test)) |
| `sisu verify [OPTIONS] <FILE \| -e CODE>` | Run all six verification gates and coverage checks ([Testing and verification](testing.md#sisu-verify)) |
| `sisu explain <CODE>` | Print the explanation of a diagnostic code, such as `E0001` or `W0004` |
| `sisu -V`, `sisu --version` | Print the compiler version. Add `-v` or `--verbose` for the commit, host and LLVM version |
| `sisu -h`, `sisu --help` | Print usage help. Pass `--help` to any subcommand for its flags |

## Program input

Every command except `explain` accepts either a source file path or `-e CODE` for inline source on the command line.

For `sisu run`, all arguments after the file path (or after `-e CODE`) go to the program's `main(args: [string])`. A leading `--` separates `sisu`'s flags from program arguments that start with `-`.

```sh
sisu run -e 'fn main(args: [string]) { print(args) }' -- -x --flag
```

## Build flags

`build`, `run` and `test` share these compilation flags:

| Flag | Values | Meaning |
| --- | --- | --- |
| `-O <LEVEL>` | `2`, `3` | Optimize generated code at level `-O2` or `-O3` (default: unoptimized) |
| `--rc-checks` | — | Build in run-time checks of every reference count |
| `--allocator <NAME>` | `mimalloc`, `system` | Choose the runtime allocator (`mimalloc` by default; `system` for Valgrind and ASan) |
| `--sanitize <NAME>` | `address` | Enable AddressSanitizer on Linux (implies `--allocator system`) |
| `--linker <NAME>` | `bfd`, `gold`, `lld`, `mold` | Link with `ld.<NAME>` in place of `cc`'s default linker |
| `--codegen-units <N>` | `1` to `64` | Split code generation into at most `N` units built in parallel (`1` gives whole-program optimization) |
| `--format <FORMAT>` | `text`, `json` | Print diagnostics as text (default) or JSON Lines ([JSON output](../diagnostics/README.md#json-output)) |

**Rules**

- `--sanitize address` works only on Linux and conflicts with `--allocator mimalloc`.
- `check` and `verify` also accept `--format text|json`.

## Flags for `run`

| Flag | Meaning |
| --- | --- |
| `--no-cache` | Bypass the cache once without replacing a stored entry |
| `-v`, `--verbose` | Print cache status lines to stderr (conflicts with `--format json`) |

`sisu run` caches compiled executables for unchanged files and inline programs without warnings. The cache key omits `cc` and `PATH`. If an external `cc`, libc, or `libasan` upgrade breaks a cached binary, `--no-cache` bypasses the cache once without replacing the stored entry. Delete the cache directory, or point `SISU_CACHE_DIR` at a new directory, to clear stale entries.

## Flags for `build` and `check`

| Flag | Command | Meaning |
| --- | --- | --- |
| `-o <PATH>` | `build` | Write the executable to `PATH` (default: the input stem in the current directory; conflicts with `--emit`) |
| `--emit <STAGE>` | `build` | Print one compiler stage to stdout instead of linking: `tokens`, `ast`, `tir`, `mir`, `ir` or `ir-raw` |
| `--timings` | `build`, `check` | Print the duration of each compiler stage to stderr (conflicts with `--format json`) |

## Flags for `test` and `verify`

| Flag | Commands | Meaning |
| --- | --- | --- |
| `-j`, `--jobs <N>` | `test`, `verify` | Run at most `N` tests at once (default: available processors) |
| `--timeout <SECS>` | `test`, `verify` | Default per-test timeout in seconds (default: `10`) |
| `--filter <SUBSTR>` | `test` | Run only tests whose name contains `SUBSTR` (also accepted as a positional argument) |
| `--list` | `test` | Print matching test names without building or running |
| `--nocapture` | `test` | Print captured stdout and stderr for passing tests too |
| `--since <REV>` | `verify` | Git base revision for diff-scoped coverage (default: `HEAD`; conflicts with `--all-coverage` and `-e`) |
| `--all-coverage` | `verify` | Check coverage across the whole file instead of only changed lines |
| `--min-coverage <PCT>` | `verify` | Minimum required coverage percentage from `0` to `100` (default: `100`) |
| `--no-asan` | `verify` | Disable AddressSanitizer on Linux |

`verify` also accepts `--linker` and `--codegen-units`. See [Testing and verification](testing.md) for full details and sample reports.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success (all checks, tests or verification gates passed, or `main` returned) |
| `1` | Compile error, tool error, failing test, failing verification gate, unknown diagnostic code or a program whose `main` returned a failure |
| `2` | Invalid command-line flags or usage error |
| `101` | A running program panicked ([panic](functions.md#panic)) |

`sisu run` exits with `1` or `2` when compilation fails, and otherwise exits with the compiled program's own exit code.

## Environment variables

| Variable | Meaning |
| --- | --- |
| `NO_COLOR` | Disable coloured diagnostic output on stderr |
| `SISU_CACHE_DIR` | Override the `sisu run` cache root (stores entries in `$SISU_CACHE_DIR/run`) |
| `SISU_CACHE_MAX_SIZE` | Set the `sisu run` cache size cap (default: `1 GiB`; accepts `unlimited`, `0`, bytes, binary `K`/`KiB`–`T`/`TiB`, or decimal `KB`–`TB`) |

Without `SISU_CACHE_DIR`, `sisu run` uses `$XDG_CACHE_HOME/sisu/run` when `XDG_CACHE_HOME` is absolute. Otherwise it uses `~/Library/Caches/sisu/run` on macOS and `~/.cache/sisu/run` on Linux.
