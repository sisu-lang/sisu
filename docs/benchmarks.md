# Benchmarks

These numbers compare Sisu with C, Rust, Go, Java and Python on small
single-threaded programs. They show where Sisu stands, not how fast it will
be. Each program uses the same algorithm in every language, written plainly,
with no per-language tuning.

## Results

All ran at commit 6d7902c91 on 2026-12-29, on an Intel Core i9-14900K under
Linux 7.0.0-44-generic, with Sisu built at `-O2 --codegen-units 1`. Each table
reports the min and median of 5 ABBA-interleaved timed runs (1 warmup
discarded) pinned to P-core CPU 2; `*` marks a spread over 3%. Each table runs
from fastest to slowest min wall time, with Sisu in bold.

### hello

Stdout SHA-256: `c98c24b677eff44860afea6f493bbaec5bb1c4cbb209c6fc2bbb47f66ff2ad31`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| C | 0.001 | 0.001 | 0.00 | 1.4 | 14 | 0.036 * |
| Go | 0.001 | 0.002 * | 0.00 | 1.9 | 1483 | 0.027 * |
| Rust | 0.001 | 0.001 | 0.00 | 1.9 | 329 | 0.048 * |
| **Sisu** | **0.001** | **0.002** * | **0.00** | **5.8** | **454** | **0.025** * |
| Python | 0.007 | 0.007 * | 0.00 | 11.0 | - | - |
| Java | 0.015 | 0.015 * | 0.00 | 38.9 | - | 0.435 * |

### fib

Stdout SHA-256: `a9c936c441fe6280cabd79ab1abac782a93ac7ad3495f87b8040d653a046ff36`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 0.170 | 0.173 * | 0.17 | 1.9 | 329 | 0.050 * |
| C | 0.174 | 0.179 * | 0.17 | 1.6 | 14 | 0.039 * |
| Java | 0.274 | 0.277 * | 0.26 | 39.4 | - | 0.455 * |
| Go | 0.302 | 0.308 * | 0.30 | 1.9 | 1483 | 0.028 * |
| **Sisu** | **0.309** | **0.313** * | **0.31** | **5.8** | **462** | **0.025** * |
| Python | 4.723 | 4.892 * | 4.88 | 11.0 | - | - |

### sieve

Stdout SHA-256: `6e5a0e1022ab5153d5b283023cb3fcdd76e46d0f3a91b2930393f69279d3d2d2`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Sisu** | **0.225** | **0.285** * | **0.27** | **53.8** | **466** | **0.028** * |
| C | 0.266 | 0.297 * | 0.29 | 49.1 | 14 | 0.041 |
| Go | 0.267 | 0.312 * | 0.30 | 49.9 | 1483 | 0.024 * |
| Rust | 0.268 | 0.272 * | 0.26 | 49.4 | 329 | 0.061 |
| Java | 0.325 | 0.398 * | 0.38 | 90.0 | - | 0.444 * |
| Python | 2.354 | 2.607 * | 2.60 | 392.5 | - | - |

### binary_trees

Stdout SHA-256: `d51a1b9ec0ed89b599a7fbbb9941f661666df309b829b92ab3cd74875b38f6f2`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Java | 0.376 | 0.380 * | 0.36 | 401.3 | - | 0.993 * |
| **Sisu** | **0.520** | **0.529** * | **0.52** | **37.8** | **466** | **0.036** |
| C | 0.668 | 0.673 * | 0.66 | 33.6 | 14 | 0.044 * |
| Rust | 0.760 | 0.772 * | 0.76 | 33.9 | 331 | 0.063 * |
| Go | 1.362 | 1.400 * | 1.39 | 48.2 | 1487 | 0.024 * |
| Python | 17.853 | 18.306 * | 18.27 | 107.6 | - | - |

### quicksort

Stdout SHA-256: `e269fcfb243e7658ee2c515b3296b5fe5c5059bc778fca6288af222b644cec2d`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| C | 0.536 | 0.546 | 0.53 | 77.7 | 14 | 0.045 * |
| **Sisu** | **0.546** | **0.548** | **0.53** | **83.8** | **466** | **0.032** * |
| Go | 0.557 | 0.558 * | 0.55 | 78.4 | 1487 | 0.025 * |
| Rust | 0.567 | 0.570 * | 0.56 | 77.9 | 330 | 0.068 |
| Java | 0.655 | 0.675 * | 0.66 | 119.8 | - | 0.437 * |
| Python | 12.562 | 12.880 * | 12.86 | 393.7 | - | - |

### nbody

Stdout SHA-256: `a209785651d3f855b56ffcac6bce1eda49dff67124f34418aedd4ddb91c384c8`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 0.117 | 0.119 * | 0.11 | 1.9 | 358 | 0.075 |
| **Sisu** | **0.140** | **0.141** * | **0.13** | **5.8** | **486** | **0.040** |
| C | 0.141 | 0.145 * | 0.14 | 1.7 | 14 | 0.053 |
| Go | 0.235 | 0.240 * | 0.23 | 1.9 | 1495 | 0.022 * |
| Java | 0.237 | 0.242 * | 0.23 | 45.7 | - | 0.478 |
| Python | 11.293 | 14.418 * | 14.31 | 11.5 | - | - |

### mandelbrot

Stdout SHA-256: `7ac98d4c3f11711b43c1c9da27f1e688f77cc241bc7621fa74bac45bb5bb7d26`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 0.585 | 0.585 | 0.58 | 1.9 | 329 | 0.049 * |
| C | 0.586 | 0.586 | 0.58 | 1.6 | 14 | 0.035 |
| Go | 0.590 | 0.590 | 0.58 | 1.9 | 1483 | 0.023 * |
| Java | 0.603 | 0.608 * | 0.59 | 40.3 | - | 0.419 * |
| **Sisu** | **0.603** | **0.603** | **0.60** | **5.8** | **462** | **0.025** * |
| Python | 17.138 | 17.159 * | 17.14 | 11.0 | - | - |

### fannkuch_redux

Stdout SHA-256: `26f4debed9b9f8db7609e17f35756a3f72c1d85d40977a4377a1ef34ffc4d4c8`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Sisu** | **0.113** | **0.113** | **0.11** | **5.8** | **466** | **0.037** |
| C | 0.120 | 0.120 | 0.11 | 1.6 | 14 | 0.045 |
| Go | 0.120 | 0.120 * | 0.11 | 1.9 | 1495 | 0.022 * |
| Rust | 0.122 | 0.122 | 0.12 | 1.9 | 331 | 0.076 |
| Java | 0.165 | 0.172 * | 0.16 | 42.3 | - | 0.446 |
| Python | 2.737 | 2.744 | 2.73 | 11.2 | - | - |

### log_aggregate

Stdout SHA-256: `812fac36f8c284f7086af4e2e13a34219fd36b50d12e84d7934bbe530b6b09ba`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| C | 0.046 | 0.046 * | 0.03 | 1.6 | 14 | 0.052 |
| Go | 0.088 | 0.089 * | 0.08 | 6.6 | 1520 | 0.020 * |
| Rust | 0.111 | 0.112 * | 0.10 | 1.9 | 339 | 0.102 |
| **Sisu** | **0.115** | **0.116** | **0.10** | **5.8** | **470** | **0.051** |
| Python | 0.363 | 0.366 | 0.35 | 12.4 | - | - |
| Java | 0.387 | 0.397 * | 0.38 | 134.2 | - | 0.528 |

### sha256

Stdout SHA-256: `8b3bec53973cd8c700bf64c5894c524ddb3dc26ddd1339cce8fab9aa9ef4e20c`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 0.027 | 0.027 * | 0.02 | 1.9 | 331 | 0.060 * |
| **Sisu** | **0.029** | **0.030** * | **0.02** | **5.7** | **462** | **0.046** |
| C | 0.030 | 0.031 * | 0.02 | 1.6 | 14 | 0.045 * |
| Go | 0.033 | 0.033 * | 0.03 | 1.9 | 1495 | 0.023 * |
| Java | 0.087 | 0.089 * | 0.07 | 42.5 | - | 0.511 * |
| Python | 10.921 | 11.134 * | 11.12 | 11.5 | - | - |

### raytrace

Stdout SHA-256: `88230a50b3bf0a4bcbc7e5e51d20559a315ffddd597103a198748142745313e3`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 0.066 | 0.067 * | 0.06 | 1.9 | 335 | 0.070 |
| C | 0.071 | 0.071 | 0.06 | 1.7 | 14 | 0.051 |
| **Sisu** | **0.075** | **0.075** | **0.07** | **5.8** | **466** | **0.041** |
| Go | 0.079 | 0.079 * | 0.07 | 1.9 | 1503 | 0.022 * |
| Java | 0.179 | 0.182 * | 0.17 | 110.0 | - | 0.535 |
| Python | 10.227 | 10.625 * | 10.61 | 14.5 | - | - |

### json_scan

Stdout SHA-256: `e7bbded32ff4db6ff78f1192992eb6b4f6583f523be7c1b6e0bec4672310b5ce`

| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| C | 0.064 | 0.064 | 0.06 | 1.6 | 14 | 0.043 |
| Rust | 0.077 | 0.078 * | 0.07 | 1.9 | 331 | 0.058 |
| **Sisu** | **0.131** | **0.136** * | **0.13** | **5.8** | **466** | **0.039** * |
| Go | 0.187 | 0.192 * | 0.18 | 1.9 | 1495 | 0.024 * |
| Java | 0.187 | 0.203 * | 0.18 | 68.5 | - | 0.485 * |
| Python | 6.434 | 6.476 | 6.46 | 11.2 | - | - |

Toolchains: `sisu build -O2 --codegen-units 1` (LLVM 23), Ubuntu clang 18.1.3 with `-O2`, rustc
1.101.0 with `-C opt-level=3`, Go 1.27.5, OpenJDK 27.0.1.1 (Temurin), Python
3.14.5.

## The programs

| Benchmark | What it does | What it measures |
| --- | --- | --- |
| [fib](../bench/fib) | Computes `fib(40)` by naive recursion | Function calls and integer arithmetic |
| [sieve](../bench/sieve) | Counts the primes up to 50 000 000 with a sieve of Eratosthenes | Array indexing in a tight loop |
| [binary_trees](../bench/binary_trees) | The [binary-trees](https://benchmarksgame-team.pages.debian.net/benchmarksgame/description/binarytrees.html) program of the Benchmarks Game, depth 18 | Allocating and freeing many small objects |
| [hello](../bench/hello) | Prints `Hello, World!` | The time from source to output: build and startup |
| [quicksort](../bench/quicksort) | Sorts 10 000 000 pseudo-random integers with a textbook quicksort, then prints a checksum that depends on their order | Element writes, and in Sisu whether an array passed and returned is written in place |
| [nbody](../bench/nbody) | The [n-body](https://benchmarksgame-team.pages.debian.net/benchmarksgame/description/nbody.html) program of the Benchmarks Game, 5 000 000 steps | `f64` arithmetic and `sqrt`, and field writes on structs in an array |
| [mandelbrot](../bench/mandelbrot) | Counts the points of a 4000 by 4000 grid that stay in the Mandelbrot set for 50 iterations, the test of the Benchmarks Game's [mandelbrot](https://benchmarksgame-team.pages.debian.net/benchmarksgame/description/mandelbrot.html) without its bitmap output | `f64` arithmetic in a tight loop |
| [fannkuch_redux](../bench/fannkuch_redux) | The [fannkuch-redux](https://benchmarksgame-team.pages.debian.net/benchmarksgame/description/fannkuchredux.html) program of the Benchmarks Game, n = 10 | Reads and writes of small arrays, with short loops |
| [log_aggregate](../bench/log_aggregate) | Aggregates a generated 50 MiB UTF-8 log stream from stdin by level, service, 5xx status and payload byte length | Streaming line I/O, space splitting, string matching and UTF-8 byte lengths |
| [sha256](../bench/sha256) | Compresses 200 000 deterministic 64-byte blocks with pure scalar SHA-256 (FIPS 180-4) | `u32` bitwise ops, rotations and wrapping arithmetic |
| [raytrace](../bench/raytrace) | Traces a 1280 by 960 scene of six spheres with shadows and reflections | Inline value structs (`Vec3`, `Sphere`) and `f64` math |
| [json_scan](../bench/json_scan) | Scans a JSON document 1 200 000 times into tokens and counts each token kind | Byte scanning, `enum` values and `match` dispatch |

## What the numbers mean

The bullets below describe the `scripts/bench.sh` run above.

- **Min** and **Median** are wall time to the millisecond (`$EPOCHREALTIME`),
  after 1 warmup run. Timed runs execute in ABBA order across languages to
  limit drift. An odd `RUNS` count leaves the final forward round unpaired, so
  drift balance is approximate. **CPU** and **Peak RSS** come from `/usr/bin/time`. **CPU**
  adds user and system time, so garbage collector or JIT threads count too.
- A `*` next to **Median** or **Build** marks a spread `(max - min) / min`
  over 3%.
- **Stdout SHA-256** is the hash of the immutable `reference.stdout` saved
  from the Sisu warmup run. Every later run checks its stdout against that file.
- **Peak RSS** is the most memory the process held at once.
- **Binary** is the size of the stripped executable. Java and Python have none:
  they need their runtime installed. A Sisu binary links the runtime
  (`libsisu_runtime_mimalloc.a`, written in Rust, with mimalloc inside)
  statically, which accounts for most of its size.
- **Build** is the median wall time to compile and link one file, to the
  millisecond, after 1 warmup build. `taskset` pins each build to one CPU and
  slows multi-threaded toolchains (`javac`, `go build`).
- Every process runs whole, so startup counts. Java pays for JVM startup and
  JIT warm-up, Python for interpreter startup.
- `taskset` pins each run to one CPU. Go and the JVM therefore see a single
  CPU, and the JVM picks its serial garbage collector.
- The checks differ. Sisu checks both integer overflow and array bounds. Rust,
  Go and Java check bounds but not overflow; C checks neither.
- Default programs keep constant inputs in source. Benchmarks with
  `gen_input.py`, such as `log_aggregate`, read a generated stdin fixture. No
  compiler folds a program to its answer.

Java is the fastest on binary_trees, because its collector allocates by
bumping a pointer and frees short-lived objects in bulk. It pays for that with
more than ten times the memory Sisu holds (401.3 MiB against 37.8 MiB).

## Where binary_trees spends its time

Sisu took 1.4 times as long as C on binary_trees at commit 7c8d29e, and 1.2
times as long at 95cc196. At 8d96d34 it takes 0.79 times as long (0.49 s
against 0.62 s in the table above), because it now allocates with mimalloc
where C calls glibc's `malloc`. A run at 7d4d6d0 on a busy machine read 0.56
times, but C's time has since fallen from 0.98 s to 0.62 s with no change to
its program, so the load caused most of that gap. Callgrind counted the
instructions in each function, and each suspect was then removed by hand from
the program's IR (`sisu build -O2 --emit ir`) and the result timed. Each
bullet names the state it measured.

- **The allocators differ.** Both programs make 68.3 million allocations and
  as many frees. Sisu allocates with mimalloc
  ([ADR 0031](adr/0031-compiled-programs-allocate-with-mimalloc.md)), and C
  calls glibc 2.39's `malloc` and `free`. At commit 7d4d6d0 and `-O2`,
  callgrind counted 16.1 billion instructions for C, 12.4 billion of them
  (77%) in glibc's allocator, 181 for each allocation and free. Sisu runs 11.2
  billion, 4.7 billion of them (42%) in mimalloc and 2.3 billion (20%) in the
  runtime's `sisu_alloc` and `sisu_free`, 102 for each allocation and free
  together. Outside the allocator, Sisu runs 4.2 billion instructions to C's
  3.8. A Sisu node is 24 bytes, its count and two fields, against C's 16.
  Peak memory is about twice C's: 65.8 MiB against 33.6 MiB. The larger node
  explains at most 1.5 times. The rest has not been measured; mimalloc is the
  likely cause, because it holds 4.6 MiB more than glibc even in `hello`
  (6.0 MiB against 1.4 MiB).
- **A locked live count, now gone.** The runtime counted live objects for
  `--rc-checks` with an atomic add and subtract. On x86-64 each is a locked
  instruction and a full memory barrier, paid on every allocation and free.
  That was a quarter of the run: Sisu took 1.10 s before the runtime switched
  to a plain load and store.
- **`self` was passed owned.** Before `self.left?.check()` the caller adds 1
  to the child's count, and `check` subtracts 1 from `self` when it returns.
  No count reaches 0 there, but each call writes two nodes and calls
  `sisu_rc.release.Node`. With `self` borrowed instead, the run took 0.75 s
  instead of 0.84 s. Skipping the add is safe here because `left` and `right` are not `mut`:
  the node holds its children for as long as the caller holds the node.
  [ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md) borrows it,
  and binary_trees took 0.72 s with glibc's allocator. It takes 0.49 s at 8d96d34.
- **`?.` and `??` build an optional.** `self.left?.check() ?? 0` makes an
  `i64?` and then picks from it, where C branches once. With the counting
  removed, `check` still runs 1.8 times C's instructions, but they are
  register operations that the CPU predicts well.
- **The runtime wraps the allocator.** `sisu_alloc` validates the layout and
  calls Rust's allocator, and Rust's allocator calls mimalloc. `sisu_free` calls
  Rust's deallocator and updates the live count. With glibc, a wrapper that
  called `malloc` directly ran no faster, so link-time optimization with the
  runtime (roadmap) looked like a small gain then. With mimalloc, callgrind
  counted 28 instructions a call in `sisu_alloc` and 5 in `sisu_free`, 20% of
  the program's instructions at commit 7d4d6d0. At commit 7fccb69, an experiment
  edited the `-O2` IR by hand to call `mi_malloc` and `mi_free` instead of
  `sisu_alloc` and `sisu_free`. LLVM 23 `clang -O2` compiled both IR modules,
  and `cc` linked each with `libsisu_runtime_mimalloc.a`. Both binaries printed
  the same output as the `sisu`-built binary. Direct `mi_malloc` and `mi_free`
  skip the layout checks, the zero-size and null aborts, the live count in both
  wrappers, and the Rust allocator layer. Because `MiMalloc` calls
  `mi_malloc_aligned`, direct `mi_malloc` also skips mimalloc's alignment
  checks. Alignment 8 is below mimalloc's 16-byte guarantee, so the swap is
  valid. That extra work explains why callgrind instructions fell 31.8%, from
  11.03 billion to 7.52 billion. That saving is about 51 instructions per pair,
  against 33 in the wrappers. The `sisu`-built binary ran 34 thousand more
  instructions than the clang baseline, so the clang rebuild is a fair baseline.
  `taskset -c 2` pinned both binaries to CPU 2, and `hyperfine` timed 15 runs
  after 5 warmups. Minimum wall time fell 21.3%, from 510.3 ms to 401.5 ms. Mean
  wall time fell from 541.7 ± 68.1 ms (max 739.6 ms) to 412.3 ± 6.1 ms. Other
  work loaded the 32-CPU host, with a 1-minute load average of 16.66 before and
  14.19 after. Because load spikes inflated the baseline mean, read the minimum
  wall time and callgrind counts. With mimalloc, the wrapper and allocator
  layers cost up to a third of the instructions. Link-time optimization or a
  checked direct call can recover part of that cost.

Sisu is now ahead of C on this program, because mimalloc's allocation and free
take fewer instructions than glibc's. What Sisu pays that C does not is the
counting itself and the runtime allocator wrapper. Counting adds a store when an
object is made, and a load, subtract and store when it is released. ADR 0005
accepts the counting cost.

## quicksort on an array value

The `quicksort` benchmark does not use a `mut` parameter (ADR 0043). It
takes the array and returns it (ADR 0007), and recurses with
`a = quicksort(a, lo, i - 1)`. Last use hands the array over, so each call
holds the only reference and every element write happens in place. Peak
memory shows it: Sisu holds 83.7 MiB, against C's 77.6 MiB for its one array
of 10 000 000 `i64`. The extra 6 MiB is what a Sisu process holds before it
does any work: `hello` holds 6.0 MiB where C's holds 1.4 MiB. A copy per call would add 80 MB.

Each element write checks the index against the bounds and the array's
count against 1, and each addition checks for overflow. To find what each
check costs, each kind was removed by hand from the program's IR
(`sisu build --emit ir-raw`), and the result built with the same `default<O2>`
pipeline. hyperfine timed every build in one session, pinned to one CPU, as
the mean of 15 runs, and callgrind counted the instructions. "Before" is
commit c75ef2d; "after" is 3dbda29, which adds the change described below.

| Build | Mean (ms) | Times C | Instructions (billions) |
| --- | ---: | ---: | ---: |
| C, for comparison | 542 | 1.00 | 2.82 |
| Before | 688 | 1.27 | 6.44 |
| Before, overflow checks removed | 709 | 1.31 | 6.25 |
| Before, count checks removed | 628 | 1.16 | 5.07 |
| Before, bounds checks removed | 628 | 1.16 | 4.35 |
| Before, all three removed | 545 | 1.01 | 2.95 |
| Before, TBAA tags only | 682 | 1.26 | 6.28 |
| Before, reordered `unique` only | 685 | 1.26 | 6.68 |
| After | 622 | 1.15 | 4.82 |
| After, count checks removed | 582 | 1.07 | 3.99 |
| After, bounds checks removed | 586 | 1.08 | 3.57 |

A later session, on a busy machine, measured loop hoisting (ADR 0021). Its ms
do not compare with the rows above, so it has its own table and its own C
baseline. Each binary ran 40 times in turn, pinned to CPU 2 with `taskset`.
The mean and the median swung by 30% under the load, so the minimum is the
figure to read; the instruction counts come from callgrind and do not vary.

| Build | Min (ms) | Median (ms) | Mean (ms) | Times C (min) | Instructions (billions) |
| --- | ---: | ---: | ---: | ---: | ---: |
| C, for comparison | 610 | 760 | 958 | 1.00 | |
| Before loop hoisting (552dbac) | 690 | 870 | 1078 | 1.13 | 4.82 |
| After loop hoisting (cf07f6d) | 640 | 790 | 988 | 1.05 | 4.04 |

552dbac is main before loop hoisting, and cf07f6d is the commit that adds
it. The timings were taken on the same changes before they were rebased
onto 552dbac. The counts reproduce on the rebased branch: callgrind counts
4,822,781,453 instructions at 552dbac and 4,043,218,655 at 92bec34, with
the same checksum. 4.82 billion is also the "After" row above.

The checks are the whole gap to C. The overflow checks cost no measurable
time: without them the program ran fewer instructions but no faster.

Some checks were redundant. In the swap `a[i] = a[j]` then `a[j] = t`, the
second write checked the count and the length of the array the first write
had just made unique. LLVM kept those checks for two reasons:

- It could not tell that storing an element leaves the count and the length
  alone.
- On the copy path of `sisu_rc.unique`, the old block's count was written
  after the copy's header. LLVM could not prove that the old block was not
  the copy, so it could not prove that the copy's count was still 1.

Codegen now tags the count and the length apart from the elements (TBAA,
type-based alias analysis), and `unique` releases the old block before it
allocates the copy. Either change alone keeps those checks and gains no
time. Together they remove them: quicksort takes 622 ms instead of 688, and
runs 25% fewer instructions. Marking `sisu_alloc`'s result `noalias` in place
of the reorder removes none of them.

Two costs remained: the count checks, which removing by hand would have
taken the time from 622 to 582 ms, and the bounds checks. A loop now makes
its written arrays unique once before it starts (ADR 0021). The count check
had made the array's pointer a phi in the loop (the helper may store a new
block into the local), so LLVM could neither hoist the check nor the length
load. With the check outside the loop, the quicksort benchmark runs 4.04
billion instructions in all, not 4.82, and its fastest run takes 640 ms
instead of 690 (C: 610 ms, in the same session). In the `-O2` IR of `quicksort`, one count check is
left in each call, before the partition loop. The writes in the loop and the
writes after it run without one.

What remains are the bounds checks, which LLVM cannot remove: `lo` may be
negative, so nothing shows `j` is below the length. Removing them by hand
took the time from 622 to 586 ms before the change above. Proving a range
fact about the loop is a roadmap entry.

## Where a hello build spends its time

The Build column of hello is the time from source to a program, and every
program then starts in under a millisecond. hyperfine timed the steps on
commit 4690caa, pinned to one CPU, as the mean of 50 runs after 5 warm-up
runs (`taskset -c 2 hyperfine -N -w 5 -r 50 ...`):

| Command | Mean (ms) |
| --- | ---: |
| `sisu check main.sisu` | 1.4 |
| `sisu build -O2 main.sisu -o main` | 27.6 |
| `cc main.o libsisu_runtime.a -lm -o main`, the link step alone | 21.9 |
| `./main` built by `sisu` | 0.2 |
| `./main` built by `clang` | 0.2 |
| `python3.14 main.py` | 5.3 |

- Lexing, parsing and checking take 1.4 ms.
- The link through `cc`, which `sisu` runs as its last step, takes about
  22 of the 28 ms. A faster edit-to-output loop starts there, not in the
  compiler.
- The Build column in the 8d96d34 tables does not compare directly with these
  figures. It comes from a later commit and from `--codegen-units 1`, before
  `scripts/bench.sh` pinned or warmed up its builds. Now `scripts/bench.sh`
  pins builds to one CPU and discards 1 warmup build.

## Where Sisu pays more

Zero-cost abstractions are a non-goal in
[ADR 0027](adr/0027-what-sisu-is-for.md). Sisu pays for reference counting
and run-time checks to stay correct. The compiler removes only the checks and
counts that it proves unnecessary. The sections above and
[ADR 0046](adr/0046-structs-replace-classes.md) show six places where Sisu
pays more. The first three bullets compare a Sisu program with its C
version. The next two come from the ADR 0046 spike compiler with
`--allocator system` and compare two Sisu forms of one program. The last
bullet describes snapshots under value semantics.

- **A fixed start-up cost.** A `hello` binary links the runtime statically
  into a 555 KiB stripped executable, against 14 KiB in C. The runtime is
  written in Rust with mimalloc inside. The running process holds 6.0 MiB
  peak RSS, against 1.4 MiB in C.
- **Larger heap nodes.** A `binary_trees` node takes 24 bytes for its
  reference count and two fields, against 16 bytes in C. Peak RSS reaches
  65.8 MiB, against 33.6 MiB in C. The larger node explains at most 1.5 times
  C's memory. The rest is unmeasured and likely comes from mimalloc.
- **Run-time checks.** Bounds checks and count checks cause the remaining
  `quicksort` gap to C. After loop hoisting, `quicksort` keeps one count
  check per call and the bounds checks. In the [quicksort](#quicksort) table,
  Sisu takes 0.58 s, against 0.53 s in C.
- **Boxed enum trees.** A binary search tree of 20 000 keys took 88.4 M
  instructions as an enum, against 27.4 M instructions as a class. That
  3.2x cost happens because `match` takes apart and rebuilds each level of
  the insert path.
- **Writes through `get` and `set`.** `get` returns a value that the
  container slot still holds. The first write copies it. Repeated updates
  to a growing array in a slot cost 102.8 M instructions at 5 000, and
  1 623 M at 20 000. A direct path cost 1.38 M and 4.83 M instructions at
  those counts.
- **Snapshots across writes.** Value semantics apply to arrays
  ([ADR 0007](adr/0007-arrays-are-values.md)) and structs
  ([ADR 0046](adr/0046-structs-replace-classes.md)), so they cover all named
  data with fields. A snapshot held across a write forces a copy on the first
  write. A loop becomes quadratic when each iteration keeps a new snapshot
  before writing.

## Compile speed

The tables above time the programs. This section times the compilers.
`scripts/compile_speed.py` compiles one program with `sisu`, `rustc`,
`clang++` and `go`, and times five commands on it at three sizes. It shows
where the Sisu compiler stands. It does not show which compiler is better,
because the compilers do different work.

`bench/compile/` holds one unit in each language: the same program. It has
generic structs, an interface with an associated type, a generic function
with a bound, an enum, string interpolation and a `run` function. It also has a
struct of 100 `i64` fields (800 bytes), once. A function `wide` builds the
struct, copies it, writes a field of the copy, reads every field and compares
the two. Each copy of the unit calls `wide` with its own number. The size is the
number of copies of the unit. The script gives each copy its own names and
adds a `main` that prints the sum of the results. Size 1000 is about 143k lines
in Sisu, and 138k to 158k lines in the other languages.

Each copy also has its number in a label string, and the length of the label
goes into the sum. Without it, the copies are the same apart from their
names. At `-O2`, `rustc` then merges them into one function, and its back end
compiles one copy only.

The `main` calls each copy twice. In Sisu and Rust, the `run` function of a
copy is internal. LLVM gives the last call of an internal function a large
inline bonus. With one call, LLVM inlines every copy into `main` at `-O2`.
The time of the optimizer on one huge function grows much faster than the
program: `rustc -O2` took 14 minutes of CPU at size 100. Two calls remove the
bonus. The C++ `run` function is external, so it never had the bonus. The
inliner of Go has no such bonus. The four programs have the same form.

The table below is from before the unit gained the struct. All ran at commit
73860669 on 2026-11-04. Other jobs ran on the machine
during the run, so the times are noisy, most at size 10. The load averages for
1, 5 and 15 minutes were 1.6, 5.6 and 10.2 at the start of the run. They
were 1.7, 6.5 and 10.2 at the end. The machine has 32 CPUs. The run took
about 19 minutes. Each time is the best of 5 runs of the command.

`sisu` splits a large program into codegen units and builds them on several
threads ([ADR 0045](adr/0045-codegen-units-split-by-default.md)). The script
runs `sisu` with its default, so the executable rows build the size 100 program
in 7 units and the size 1000 program in 8. Size 10 is one unit. The `LLVM IR`
row runs `--emit ir-raw` with no `--codegen-units`, so it makes one module at
every size.

- commit: 73860669
- date: 2026-11-04
- cpu: Intel(R) Core(TM) i9-14900K
- kernel: 7.0.0-38-generic
- sisu: sisu 0.1.0
- rustc: rustc 1.99.0 (b940084d7 2026-09-28)
- clang++: Ubuntu clang version 18.1.3 (1ubuntu1)
- go: go version go1.27.2 linux/amd64
- rustfmt: rustfmt 1.10.0-stable (b940084d7e 2026-09-28)
- clang-format: Ubuntu clang-format version 18.1.3 (1ubuntu1)
- gofmt: from go version go1.27.2 linux/amd64
- linker (Sisu): GNU ld (GNU Binutils for Ubuntu) 2.42
- linker (Rust): LLD 23.1.1 (/checkout/src/llvm-project/llvm 1b9c0d5ff9bbe7634aead059efe6b11a7eeba145) (compatible with GNU linkers)
- linker (C++): GNU ld (GNU Binutils for Ubuntu) 2.42
- linker (Go): link version go1.27.2

| Row | Size | Language | Lines | Tokens | Time | Tokens/s | Tokens/s past empty | Lines/s | Instructions/token |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| type check | 10 | Sisu | 1439 | 7435 | 13.9 ms | 535.5k | 1.8M | 103.6k | - |
| type check | 10 | Rust | 1511 | 9661 | 65.2 ms | 148.3k | 297.5k | 23.2k | - |
| type check | 10 | C++ | 1454 | 10323 | 25.2 ms | 409.4k | 894.2k | 57.7k | - |
| type check | 10 | Go | 1600 | 9082 | 14.7 ms | 619.2k | 632.1k | 109.1k | - |
| type check | 100 | Sisu | 14309 | 74215 | 18.3 ms | 4.1M | 8.8M | 783.3k | - |
| type check | 100 | Rust | 15011 | 96331 | 339.2 ms | 284.0k | 314.3k | 44.3k | - |
| type check | 100 | C++ | 13874 | 99423 | 308.0 ms | 322.8k | 337.8k | 45.0k | - |
| type check | 100 | Go | 15820 | 90532 | 116.0 ms | 780.2k | 782.2k | 136.3k | - |
| type check | 1000 | Sisu | 143009 | 742015 | 137.1 ms | 5.4M | 5.8M | 1.0M | - |
| type check | 1000 | Rust | 150011 | 963031 | 3.57 s | 270.1k | 272.6k | 42.1k | - |
| type check | 1000 | C++ | 138074 | 990423 | 1.36 s | 729.7k | 737.2k | 101.7k | - |
| type check | 1000 | Go | 158020 | 905032 | 1.47 s | 615.1k | 615.2k | 107.4k | - |
| type check and mir | 10 | Sisu | 1439 | 7435 | 22.6 ms | 328.9k | 409.7k | 63.7k | - |
| type check and mir | 10 | Rust | 1511 | 9661 | 65.2 ms | 148.3k | 297.5k | 23.2k | - |
| type check and mir | 10 | C++ | 1454 | 10323 | 25.2 ms | 409.4k | 894.2k | 57.7k | - |
| type check and mir | 10 | Go | 1600 | 9082 | 14.7 ms | 619.2k | 632.1k | 109.1k | - |
| type check and mir | 100 | Sisu | 14309 | 74215 | 34.6 ms | 2.1M | 2.5M | 413.0k | - |
| type check and mir | 100 | Rust | 15011 | 96331 | 339.2 ms | 284.0k | 314.3k | 44.3k | - |
| type check and mir | 100 | C++ | 13874 | 99423 | 308.0 ms | 322.8k | 337.8k | 45.0k | - |
| type check and mir | 100 | Go | 15820 | 90532 | 116.0 ms | 780.2k | 782.2k | 136.3k | - |
| type check and mir | 1000 | Sisu | 143009 | 742015 | 363.9 ms | 2.0M | 2.1M | 393.0k | - |
| type check and mir | 1000 | Rust | 150011 | 963031 | 3.57 s | 270.1k | 272.6k | 42.1k | - |
| type check and mir | 1000 | C++ | 138074 | 990423 | 1.36 s | 729.7k | 737.2k | 101.7k | - |
| type check and mir | 1000 | Go | 158020 | 905032 | 1.47 s | 615.1k | 615.2k | 107.4k | - |
| LLVM IR, no optimization | 10 | Sisu | 1439 | 7435 | 22.0 ms | 338.5k | 422.6k | 65.5k | - |
| LLVM IR, no optimization | 10 | Rust | 1511 | 9661 | 107.2 ms | 90.2k | 122.5k | 14.1k | - |
| LLVM IR, no optimization | 10 | C++ | 1454 | 10323 | 36.8 ms | 280.4k | 399.5k | 39.5k | - |
| LLVM IR, no optimization | 10 | Go | 1600 | 9082 | none | - | - | - | - |
| LLVM IR, no optimization | 100 | Sisu | 14309 | 74215 | 171.7 ms | 432.1k | 443.4k | 83.3k | - |
| LLVM IR, no optimization | 100 | Rust | 15011 | 96331 | 734.3 ms | 131.2k | 136.5k | 20.4k | - |
| LLVM IR, no optimization | 100 | C++ | 13874 | 99423 | 601.9 ms | 165.2k | 168.3k | 23.1k | - |
| LLVM IR, no optimization | 100 | Go | 15820 | 90532 | none | - | - | - | - |
| LLVM IR, no optimization | 1000 | Sisu | 143009 | 742015 | 1.78 s | 417.3k | 418.4k | 80.4k | - |
| LLVM IR, no optimization | 1000 | Rust | 150011 | 963031 | 6.93 s | 139.0k | 139.6k | 21.6k | - |
| LLVM IR, no optimization | 1000 | C++ | 138074 | 990423 | 2.74 s | 361.6k | 363.1k | 50.4k | - |
| LLVM IR, no optimization | 1000 | Go | 158020 | 905032 | none | - | - | - | - |
| executable, no optimization | 10 | Sisu | 1439 | 7435 | 75.3 ms | 98.7k | 197.0k | 19.1k | - |
| executable, no optimization | 10 | Rust | 1511 | 9661 | 152.9 ms | 63.2k | 100.1k | 9.9k | - |
| executable, no optimization | 10 | C++ | 1454 | 10323 | 110.5 ms | 93.4k | 170.6k | 13.2k | - |
| executable, no optimization | 10 | Go | 1600 | 9082 | 170.9 ms | 53.1k | 95.8k | 9.4k | - |
| executable, no optimization | 100 | Sisu | 14309 | 74215 | 152.6 ms | 486.3k | 645.0k | 93.8k | - |
| executable, no optimization | 100 | Rust | 15011 | 96331 | 829.3 ms | 116.2k | 124.6k | 18.1k | - |
| executable, no optimization | 100 | C++ | 13874 | 99423 | 1.46 s | 68.0k | 70.4k | 9.5k | - |
| executable, no optimization | 100 | Go | 15820 | 90532 | 904.9 ms | 100.0k | 109.2k | 17.5k | - |
| executable, no optimization | 1000 | Sisu | 143009 | 742015 | 882.9 ms | 840.4k | 877.8k | 162.0k | - |
| executable, no optimization | 1000 | Rust | 150011 | 963031 | 8.64 s | 111.4k | 112.2k | 17.4k | - |
| executable, no optimization | 1000 | C++ | 138074 | 990423 | 6.40 s | 154.7k | 155.9k | 21.6k | - |
| executable, no optimization | 1000 | Go | 158020 | 905032 | 9.60 s | 94.2k | 95.0k | 16.5k | - |
| executable, optimized | 10 | Sisu | 1439 | 7435 | 287.1 ms | 25.9k | 30.2k | 5.0k | - |
| executable, optimized | 10 | Rust | 1511 | 9661 | 278.7 ms | 34.7k | 45.1k | 5.4k | - |
| executable, optimized | 10 | C++ | 1454 | 10323 | 444.5 ms | 23.2k | 26.6k | 3.3k | - |
| executable, optimized | 10 | Go | 1600 | 9082 | 207.2 ms | 43.8k | 68.1k | 7.7k | - |
| executable, optimized | 100 | Sisu | 14309 | 74215 | 608.2 ms | 122.0k | 130.7k | 23.5k | - |
| executable, optimized | 100 | Rust | 15011 | 96331 | 2.26 s | 42.5k | 43.8k | 6.6k | - |
| executable, optimized | 100 | C++ | 13874 | 99423 | 4.10 s | 24.2k | 24.6k | 3.4k | - |
| executable, optimized | 100 | Go | 15820 | 90532 | 1.28 s | 70.6k | 74.9k | 12.3k | - |
| executable, optimized | 1000 | Sisu | 143009 | 742015 | 4.26 s | 174.2k | 175.9k | 33.6k | - |
| executable, optimized | 1000 | Rust | 150011 | 963031 | 22.63 s | 42.6k | 42.7k | 6.6k | - |
| executable, optimized | 1000 | C++ | 138074 | 990423 | 43.08 s | 23.0k | 23.0k | 3.2k | - |
| executable, optimized | 1000 | Go | 158020 | 905032 | 13.51 s | 67.0k | 67.3k | 11.7k | - |

### What the columns mean

- **Row** is the command. The rows are, from the least to the most work:
  `type check`, `type check and mir`, `LLVM IR, no optimization`, `executable,
  no optimization` and `executable, optimized`.
- **Lines** is the number of lines of the input, and **Tokens** is its
  number of tokens. One scanner counts the tokens, the same way for all four
  languages. A word or a number is one token. A string is one token. Each
  other character that is not white space is one token. A comment is none.
  This is not the token count of `sisu build --timings`. The same program
  has a different number of tokens in each language.
- **Time** is the wall time of the process, except for the Go type-check cell
  (see below).
- **Tokens/s** is the tokens divided by the time. **Tokens/s past empty** is
  the tokens divided by the time less the time of an empty program (a `main`
  that returns) in the same row. It removes the start-up cost of the
  compiler, which is large for a small input. **Lines/s** is the lines
  divided by the time.
- **Instructions/token** is the user-space instructions that `perf stat`
  counts for one more run of the command, divided by the tokens. The column
  shows `-` when `perf` cannot read the counters, as on the machine above,
  where `kernel.perf_event_paranoid` is 4. To fill it, set
  `kernel.perf_event_paranoid` to 2 or lower, which allows `:u` events.
- `none` in the Time column means that the language has no such command. Go
  has no step that stops at LLVM IR. `skipped` means that the compiler is not
  on `PATH`.

### What the comparison means

The type-check commands do different work:

| Command | Does |
| --- | --- |
| `sisu check` | type check |
| `sisu build --emit mir` | type check, mono and mir |
| `rustc --emit=metadata` | type check, trait solving, MIR and the borrow check; no monomorphization |
| `clang++ -fsyntax-only` | type check and template instantiation |
| Go `fe:parse` | parse and type check |

The two Sisu rows bracket the others. Go's compiler is built for speed and
does less optimization. So a ratio is an indication of where Sisu is, not a
race. `rustc`, `clang++` and Go have one command for both type-check rows, so
their two rows show the same measurement.

- **The Go type-check cell is Go's own time.** It is the `fe:parse` time that
  `go build -gcflags=-bench` writes, measured inside the compiler process. It
  has no instructions per token. Every other cell is the wall time of the
  whole process.
- **`rustc` and Go ran on one thread, and `sisu` did not.** The script passes
  `-p=1` and `GOMAXPROCS=1` to Go, `-C codegen-units=1` to `rustc`, and one
  thread to the LLD linker. `rustc` and Go are therefore faster than the table
  shows on a machine with many cores. `sisu` uses one thread for each codegen
  unit, as a plain `sisu build` does; `--codegen-units 1` gives one thread.
- The rows with `executable` link a program, so they include the time of the
  linker. Sisu links with GNU ld, `rustc` with LLD, `clang++` with GNU ld and
  Go with its own linker.
- Every compile must give no warning, and every program must print what the
  Sisu program prints. The script stops with exit code 1 otherwise.

### Running it

```sh
make compile-speed                      # all sizes, 5 runs of each command
make compile-speed ARGS='--check-only'  # build and compare the smallest size, time nothing
mise exec go -- make compile-speed      # when mise installs Go
```

The target builds `sisu` in release mode, and the script prints the table
above. It skips a language whose compiler is not on `PATH`. The full run
takes about 18 minutes on the machine above; `ARGS='--sizes 10,100'` runs
less. `make compile-speed` has run on Linux only. Build outputs go to
`target/compile-speed/`. The script checks the
style of the units with `rustfmt`, `clang-format` and `gofmt`, and skips a
check when its tool is not on `PATH`. It needs `perf` for the last column.

### The scaling sweep

`make scaling` finds the programs for which a compiler stage costs more than
a fixed amount for each unit of input. A shape is a kind of program that
grows in one direction, such as more functions, deeper nesting or more match
arms. `scripts/scaling.py` builds each shape in `SHAPES` into an executable at
size 0 and at four sizes that double: n, 2n, 4n and 8n. Each build has one
codegen unit. It counts the instructions of each stage under callgrind: `lex`,
`parse`, `check`, `mono`, `mir`, `codegen`, `optimize` (the LLVM passes) and
`object` (the machine code). The shapes in `O2_SHAPES` are also built at `-O2`,
as the case `<shape> -O2`. A `-O2` case judges only `codegen`, `optimize` and
`object`, because the stages before them do the same work at each level. A
shape in `CHECK_ONLY` tests the path of an error. Each of its programs above
size 0 must give the error code that `CHECK_ONLY` gives for the shape, such as
E0154 for `failed bounds`. Callgrind measures `sisu check` on it, and the
stages after `check` count 0. The count does not depend on the load of the
machine. It also changes a little with the file paths and the C library. Thus
a ratio near a number of the rule can fall on the other side on another machine.
The runner of the nightly job is such a machine. The sweep needs `valgrind`, and
a full run takes about 12 minutes on the machine above.

The script prints one table for each shape. It also writes `table.md` and
`counts.json` to `target/scaling/`. `ARGS='--shapes functions,fields'`
measures only those shapes. `ARGS='--counts FILE'` reads the `counts.json` of
an earlier run and measures nothing. `ARGS='--keep-callgrind'` saves each
size's callgrind profile in its shape directory.

- **Growth** is the count of a stage at one size, less its count at size 0.
  Size 0 takes away the fixed cost, such as the prelude.
- **Ratio** is the growth at one size divided by the growth at half that
  size. A sweep has three: r1 (n to 2n), r2 (2n to 4n) and r3 (4n to 8n). A
  linear stage has ratios near 2.0, and a quadratic stage near 4.0.
- A stage is **judged** when its growth at 8n is positive and at least 1% of
  the growth of its group at 8n. The groups are the six stages
  before `optimize`, and the two LLVM stages. The LLVM stages do much more
  work, so one sum for all eight would hide the stages before them. A stage
  that hardly grows with the shape is not judged. Its counts are noise.
- A judged stage is **superlinear** when r3 > 2.3 and r2 ≥ 2.1, and when
  r3 ≥ r1 − 0.05 or r3 ≥ 3.0. The second test keeps a stage whose ratios
  fall a little toward 4.0.

The rule has two limits. It does not find a small quadratic part under a
large linear part, such as 10000n + n². It also marks a linear stage that has
one step in r2 and a rise in r3.

One shape and one stage that is superlinear for it is a case. The known list
`KNOWN` in `scripts/scaling.py` has one row for each case that has an issue:
the shape, the stage and the issue number. Most of these issues are open.
When the cost is LLVM's, the issue is closed as not planned and its row
stays, as for #612 and #613. A comment above such a row gives the cause.
A known case is a row of `KNOWN` that does not look fixed. A known row can
be linear but just under the rule, when its cause is known. The script exits
with code 0 when every superlinear case has a row and no row looks fixed. It
prints each known case on stdout. It exits with code 1 when:

- a superlinear case has no row. Open an issue and add a row.
- a row looks fixed. Its stage is not judged, has no ratio, has r3 < 2.15, or
  has ratios that fall (r3 < 3.0 and r3 < r1 − 0.15). Remove the row.
- a check or a command fails.

The pull request that fixes a known case removes its row. The gaps between
the numbers keep a row from changing between known and fixed when a change
moves a ratio a little. `KNOWN` has 29 rows. Two rows are for
`filter count chain` (`mono` and `-O2` `optimize`,
#1069, [docs/register.md](register.md)), where nested `filter` adapters grow both
the monomorphized type tree and LLVM's optimization work. Eight are for mut take width,
mut take pairs, safe chain writes, field move and boxed optional reuse
(#502, #612, #687, #999). `field move -O2` (#999) is a dominator-tree cost in
LLVM `GVNPass` after `drop_box` inlining (linear through 400 overwrites, `+12%`
at 800). One is for nested
loop moves (`-O0` `optimize` under #612). One is for shift bitset `-O2`
`object` (#612). Three are for mut exits (#502), in `mir`, `codegen` and
`object`. Owned exits (#502) is now linear in every stage, so its four rows
are gone. Two rows are for `live locals panics` and `live locals matches` in
`mir` ([docs/register.md](register.md)). In both shapes, `k` locals stay live
across `k` branches, so the sum of live blocks grows as `k²`. Skipping drops
into scope-dominated aborting subgraphs keeps `codegen`, `optimize` and
`object` linear in both shapes. In `mut exits`, each `return` writes its own
`SetOut` stores, so n exits and n values give n² statements. Real programs have
few of these: no exit in the benchmark programs or the lexer has more than 4
cleanup statements. The other three rows are LLVM cases.
Each stays. A call with n arguments at -O0 (#612) grows the same way in clang
on a C function with n parameters. This is mut call width and mut returns. The
list scheduler of LLVM's SelectionDAG does it. Float left (#613) is a step,
not a curve: one size of the sweep falls on a one-time step of LLVM's tables.

The other five rows are for the shapes of structs. Struct paths (#686) is a
chain of nested structs. Its `codegen` grows because LLVM's
`StructType::checkBody` grows with the depth of the chain. Its `object` grows
because `ComputeValueVTs` and `DataLayout::getStructLayout` of the instruction
selection do the same. Its `object` gives r3 = 2.29 locally and 2.38 on the CI
runners, so the row keeps the job from failing on the runners. Struct writes at
`-O2` (#687) is a function with hundreds of writes to struct paths. LLVM's
passes grow faster than the writes, in `optimize` and in `object`. Never built is a tree of aliases over `k` structs, with `k` enums and one
struct that hold its root. The `check` stage grows with the product of the enums
and the leaf structs, as the register says ([docs/register.md](register.md)). The
struct adds 1.4% of that growth at 8n, and nothing of its own. The shape struct
fields is linear. The shape struct `==` at `-O2` passes the rule only because its
ratios fall, from 3.1 to 2.7. Its `optimize` stage takes 1.2 billion instructions
at 400 fields, and 48 million at 50.

Two rows are for nested generic `Pair` structs (`type depth` and `open pair
nest`, #686). Their `codegen` grows for the same `StructType::checkBody`
reason as struct paths while `check` stays linear. The two stage 2 body
inference shapes, local array chain and open lets then closes, stay linear in
every stage. `result fallbacks` (`n = 100`, also in `O2_SHAPES`) runs
side-by-side `r ?? d` expressions on `i64 | string` and has no `KNOWN` row.
`question chain` and `questions side by side` (both `n = 250`, also in
`O2_SHAPES`) chain and repeat `?` on `i64 | string`. `questions side by side -O2`
has two `KNOWN` rows (#1089) for `optimize` and `object`, because LLVM `-O2`
scales superlinearly on many early returns in one function.

Each interned `Type` entry stores its type with leading `?` removed. So optional
wrap chain (#835) is linear in `check` and `mir`, and `mono` stays linear
(#825).

Each `tir::Expr` holds its exit flag. The checker sets it once, when it makes
the expression. So array literal depth (#344), type depth, method chain,
generic call depth (#366) and string call depth are linear in `check`. The
checker also keeps the answer of `int_literal` for each operator expression of
a body. So expression depth, float left and string left are linear in `check`
(#367). Array literal depth in `codegen` is linear by the rule, but its ratios
rise to about 2.26. The cause is known and has no row: an array of depth d has
d types, and the name of each release and drop function spells its whole type,
such as `sisu_rc.release.[[[i64]]]`. So the text of the names grows as d². The
nightly job runs the sweep (`docs/development.md`, "The nightly compile-speed
job").

## Benchmarks for CodSpeed only

`bench/features/` holds Sisu-only programs sized for CodSpeed's simulation.
They have no ports to other languages and no place in the tables above. Each
must print values that depend on all of its work, and must scale with its
input.

### What CodSpeed covers

This table lists each feature or path and the benchmark that measures it:

| Feature or path | Benchmark |
| --- | --- |
| Calls, integer arithmetic | fib |
| Array indexing in a loop | sieve |
| Boxed struct allocation and release, `?.` and `??` | binary_trees |
| Writes to an array with one holder, passed and returned | quicksort |
| Copy-on-write of an array with a live copy, and `push` onto an array and onto one with a live copy | shared_arrays |
| A small slice of each of many large arrays kept in a struct field, where the trim pays; slices taken and dropped in a loop, where no trim runs | slice_keep, slice_loop |
| A generic `StrSplit` cursor finding `"needle"` tokens in a heap haystack, both local and returned from a helper, exercising inline quarter trim checks | str_split |
| String `==` on array elements and struct fields that stay live | compare |
| `f64` arithmetic | nbody, mandelbrot |
| Short loops over small arrays | fannkuch_redux |
| String `+=`, interpolation with format specs, `words`, `chars`, `bytes`, non-ASCII text | strings |
| Enum payloads under `match`: inline in an array of optionals, whose `None` is a spare tag, and boxed in a recursive tree | enum_match |
| A match that takes boxes apart and builds new ones of the same enum | tree_rewrite |
| Text scanned from `bytes()` into a boxed tree, rewritten and evaluated | interp |
| Calls through a bound, static at two conforming structs, and an associated type read through a bound | interfaces |
| Calls through the table of an `any Shape` over structs and enums, and the box that each value takes when it converts | any_shapes |
| Printing compound values; `==` through a written `Eq` | show |
| Lexing as a real program does it: `read_line`, `chars()`, an enum of tokens with a generated `Display`, `Stack<T>` over a linked struct, an interface bound, and `push` onto arrays, on a fixed input of `.sisu` source | selfhost_lexer |
| The front end | check_binary_trees, check_large |
| An `-O2` build | build_hello, build_binary_trees, build_selfhost_lexer, build_large_20; build_large on `main` only |

## Structs gate

`make structs-gate` runs `scripts/structs_gate.py` on the six programs under
`bench/structs/`. Each program builds with `--allocator system --codegen-units 1`.
Callgrind counts instructions at 1x and 4x input sizes. All six programs pass,
and both versions print the same bytes on every input.

| Program | Version | 1x | 4x | Ratio | Result |
| --- | --- | ---: | ---: | ---: | --- |
| lexer | class | 32,058,668 | 124,030,226 | 3.87 | - |
| lexer | struct | 41,199,435 | 163,640,623 | 3.97 | pass |
| tree | class | 14,780,065 | 57,771,647 | 3.91 | - |
| tree | struct | 14,596,934 | 55,957,733 | 3.83 | pass |
| server | class | 75,919,576 | 301,558,278 | 3.97 | - |
| server | struct | 56,634,027 | 224,547,515 | 3.96 | pass |
| parser | class | 9,092,130 | 36,353,530 | 4.00 | - |
| parser | struct | 20,088,051 | 78,665,647 | 3.92 | pass |
| board | class | 98,360,732 | 390,348,983 | 3.97 | - |
| board | struct | 107,520,923 | 424,598,787 | 3.95 | pass |
| observer | class | 1,009,677 | 3,326,233 | 3.29 | - |
| observer | struct | 1,221,545 | 4,152,811 | 3.40 | pass |

For `parser`, the counts are `dump` less `lex`. For `observer`, 4x is
20,000 events, well below the 100,000,000 instruction limit.

Migrating `selfhost/`, `bench/`, `site/`, and the tests in ADR 0046 part 7
found 6 writes to a copy. `W0016` caught 1 of them and missed 5. The same
migration found 4 index-only mutation loops.

## Running them

```sh
make bench                       # default benchmarks
make bench BENCH='fib sieve'     # some of them
make bench BENCH='log_aggregate' # streaming 50 MiB stdin benchmark
RUNS=9 BENCH_CPU=4 make bench
ALLOCATORS="mimalloc system" make bench
```

The script builds `sisu` in release mode and then runs each program in every
language whose toolchain is on `PATH`. It saves an immutable reference stdout
from the Sisu warmup run and stops if any run differs. It prints the tables
above with the commit, date, machine and `Stdout SHA-256`. `RUNS` must be a
positive odd integer (default 5). `BENCH_CPU` defaults to 2. The script rejects
Intel E-cores unless you set `ALLOW_ECORE=1`. Set `ALLOCATORS="mimalloc system"`
to also time Sisu with the system allocator (`Sisu (system)`). The script needs
`clang`, `rustc`, `go`, `javac` and `java`, and `python3.14` (or the interpreter
`PYTHON` names). Any missing toolchain is skipped. If a selected benchmark has
`gen_input.py`, the script checks that `PYTHON` is on `PATH` before the cargo
build. If mise installs Go and Java, put them on `PATH` with
`mise exec go java -- make bench`. Build outputs go to `target/bench/`.

The numbers depend on the machine. Rerun the script and replace the tables when
a change to `sisu` or the runtime should move them.

To add a benchmark, create a directory under `bench/` with `main.sisu`. Add
`main.c`, `main.rs`, `main.go`, `Main.java` and `main.py`, all printing the same
output. If the benchmark reads stdin, add `gen_input.py` with
an `--out <path>` flag. The script runs it once before warmup and redirects
that file to stdin. Add the benchmark name to the default list in
`scripts/bench.sh` when you also update the `## Results` tables in this file.

CodSpeed tracks Sisu against itself on every pull request that touches the
code; see [Coverage and performance](development.md#coverage-and-performance).
