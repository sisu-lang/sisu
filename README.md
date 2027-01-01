<p align="center">
  <img src="docs/images/sisu-logo-readme.jpeg" alt="Sisu hero: a brushed metallic S folded from blue to orange rising from dark basalt stone" width="640">
</p>

<h1 align="center">Sisu</h1>

<p align="center">
  A small, statically typed language that compiles to native code. Simple to write, fast to run, easy to verify.
</p>

<p align="center">
  <a href="https://sisu-lang.org">sisu-lang.org</a> ·
  <a href="https://sisu-lang.org/tour.html">Tour</a> ·
  <a href="https://sisu-lang.org/reference/index.html">Reference</a> ·
  <a href="https://sisu-lang.org/diagnostics.html">Diagnostics</a>
</p>

<p align="center">
  <a href="https://github.com/sisu-lang/sisu/actions/workflows/ci.yml"><img src="https://github.com/sisu-lang/sisu/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

> [!NOTE]
> Sisu is an early, experimental one-person project built largely with coding
> agents ([CONTRIBUTING.md](CONTRIBUTING.md)). Syntax, semantics, and
> diagnostics can change without notice. See
> [selfhost/lexer.sisu](selfhost/lexer.sisu) for Sisu's lexer written in Sisu,
> and [Status](#status) for what works today.

<!-- GitHub has no Sisu grammar; Rust's is the closest, so the examples use it. -->

```rust
interface Stage {
    fn mass_ratio(self) -> f64?
    fn isp(self) -> f64
}

struct Booster: Stage {
    wet_kg: f64
    dry_kg: f64
    isp_s: f64

    fn mass_ratio(self) -> f64? {
        if 0.0 < self.dry_kg <= self.wet_kg { self.wet_kg / self.dry_kg } else { None }
    }
    fn isp(self) -> f64 { self.isp_s }
}

fn mission_dv<T: Stage>(stages: [T], min_isp: f64) -> f64 | string {
    let mut total = 0.0
    for s in stages.filter(s => s.isp() >= min_isp) {
        let ratio = s.mass_ratio() ?? fail "invalid stage mass"
        total += s.isp() * 9.80665 * ratio.ln()
    }
    total
}

fn main() -> unit | string {
    let rocket = [
        Booster(wet_kg: 549_000.0, dry_kg: 138_000.0, isp_s: 282.0),
        Booster(wet_kg: 111_500.0, dry_kg: 19_000.0, isp_s: 348.0)
    ]
    let dv = mission_dv(rocket, 250.0)?
    print("delta-v: {dv:.0} m/s")    // delta-v: 9858 m/s
}
```

*Preview: `T | E` with `?` is on the [roadmap](docs/roadmap.md). Every example
in [A Quick Tour](#a-quick-tour) compiles and runs today.*

## Why Sisu?

People and coding agents now write software together. Reading and verifying
code matters more than typing fewer words. Sisu takes Python's readable syntax,
Rust's strict checks, and Swift's value semantics and reference counting
([ADR 0004](docs/adr/0004-python-syntax-rust-semantics-swift-memory-model.md)).

Sisu's target is fast, small, reliable native software above the OS kernel.
The roadmap grows through four capability horizons before any stability freeze
([ADR 0027](docs/adr/0027-what-sisu-is-for.md)). *Sisu* is Finnish for grit.

## Values and core features

Sisu's goal is reliable native software that is simple to write, pleasant to
use, and easy to verify for people and agents. Four values serve that goal, in
priority order ([ADR 0006](docs/adr/0006-values-correctness-simplicity-readability-performance.md)):

1. **Correctness.** A program never gives a silent wrong answer. There is no
   null (`T?`, `?.`, `??`) and no implicit numeric conversion. Every `match` is
   exhaustive, and integer overflow panics with the source line.
2. **Verifiability.** A reader can judge a line from that line and the
   signatures it uses. Value semantics prevent hidden aliasing, and `mut` and
   `move` arguments show at the call site. Diagnostics carry stable codes,
   plain-word explanations, and structured JSON fixes.
3. **Simplicity.** Few concepts, rules without special cases, and one obvious
   way to do a thing. Code reads top to bottom with compiler-managed reference
   counting and copy-on-write. Sisu leaves out a borrow checker, classes,
   macros, and a garbage collector.
4. **Performance.** Fast native LLVM 23 binaries on x86-64/ARM64 Linux and
   ARM64 macOS, fast compile-and-check loops, and predictable memory without
   lifetime ceremony. Optimizations never change what a program means.

Sisu also leaves out inheritance and function overloading. The
[roadmap](docs/roadmap.md#deliberately-avoided) explains why.

## Getting Started

Sisu runs on x86-64 and ARM64 Linux (glibc 2.35 or newer) and ARM64 macOS 15 or
newer. It links compiled programs with `cc`, so a C compiler must be on `PATH`.

Install the newest nightly build and run a program:

```console
$ curl -fsSL https://github.com/sisu-lang/sisu/releases/latest/download/install.sh | sh
$ export PATH="$HOME/.sisu/bin:$PATH"
$ sisu run -e 'fn main() { print(2 * 21) }'
42
```

Try the welcome program, or build and check your own file:

```console
$ curl -fsSLO https://github.com/sisu-lang/sisu/releases/latest/download/welcome.sisu
$ sisu run welcome.sisu
$ sisu build hello.sisu && ./hello
$ sisu check hello.sisu
$ sisu explain E0166
```

<details>
<summary>Updates, checksums, PATH, and building from source</summary>

- Run the install command again to update Sisu.
- The installer verifies the tarball against the release `SHA256SUMS`. This
  checks file integrity within the release, not the publisher's identity.
- Add `export PATH="$HOME/.sisu/bin:$PATH"` to your shell start-up file to keep
  `sisu` on `PATH`.
- Include `sisu --version --verbose` in bug reports.
- To build Sisu from a clone, see [Developing Sisu](docs/development.md).

</details>

## A Quick Tour

> [!NOTE]
> This tour highlights core features, not the whole language. For every rule
> with compiler-tested examples, see the
> [Language reference](docs/reference/README.md).

### Bindings, loops, and checked arithmetic

`let` is immutable, `let mut` marks a variable, statements end at line breaks,
and comparisons chain naturally:

```rust
fn main() {
    let limit: u64 = 100
    let mut count = 0
    for c in "Hello, Sisu!".chars() {
        if 'a' <= c <= 'z' { count += 1 }
    }
    print("lowercase: {count} / {limit}")    // lowercase: 7 / 100
}
```

Integer arithmetic never wraps silently. Overflow and division by zero stop the
program and name the exact source line:

```rust
fn main() {
    let mut b: u8 = 250
    b += 10
    print(b)
}
```

```console
$ sisu run overflow.sisu
sisu: panic at overflow.sisu:3:5: integer overflow
```

### Value structs and explicit mutation

Every struct and array is a value, shared by copy-on-write until modified.
Changing a copy never changes the original. Callers mark `mut` arguments, while
`mut self` methods declare mutation in their signature:

```rust
struct Task {
    title: string
    done: bool

    fn finish(mut self) {
        self.done = true
    }
}

fn add_task(mut list: [Task], title: string) {
    list.push(Task(title: title, done: false))
}

fn main() {
    let original = [Task(title: "Write docs", done: false)]
    let mut draft = original
    draft[0].finish()
    add_task(mut draft, "Ship release")

    print("{original[0].title}: {original[0].done}")    // Write docs: false
    print("{draft[0].title}: {draft[0].done}")          // Write docs: true
    print(original.len())                               // 1
    print(draft.len())                                  // 2
}
```

### Optionals, with no null

A value that may be missing has type `T?`. `?.` reads through it, `??` provides
a fallback or early exit, and conversions that can fail return an optional:

```rust
struct User {
    name: string
    manager: User?
}

fn as_port(n: i64) -> u16 {
    u16(n) ?? return 8080
}

fn main() {
    let ada = User(name: "Ada", manager: None)
    let bob = User(name: "Bob", manager: ada)
    print(bob.manager?.name ?? "none")    // Ada
    print(ada.manager?.name ?? "none")    // none
    print(as_port(3000))                  // 3000
    print(as_port(99999))                 // 8080
}
```

### Enums and exhaustive `match`

Enums carry typed payloads, support recursion without manual boxing, and have
methods. `match` checks every case at compile time:

```rust
enum Expr {
    Num(i64)
    Var(string)
    Add(Expr, Expr)
    Mul(Expr, Expr)

    fn show(self) -> string {
        match self {
            Num(n) => "{n}"
            Var(name) => name
            Add(a, b) => "({a.show()} + {b.show()})"
            Mul(a, b) => "{a.show()} * {b.show()}"
        }
    }
}

fn simplify(e: Expr) -> Expr {
    match e {
        Add(Num(0), x) | Add(x, Num(0)) => simplify(x)
        Mul(Num(1), x) | Mul(x, Num(1)) => simplify(x)
        Mul(Num(0), _) | Mul(_, Num(0)) => Expr.Num(0)
        other => other
    }
}

fn main() {
    let e = Expr.Add(Expr.Mul(Expr.Var("x"), Expr.Num(1)), Expr.Num(0))
    print("{e.show()} is {simplify(e).show()}")    // (x * 1 + 0) is x
}
```

### Move-only structs (`NoCopy`)

A struct that conforms to `NoCopy` cannot be copied. Ownership transfers use
`move`, and the checker rejects uses after move without lifetimes or a borrow
checker. Today, drop frees only memory; user drop blocks are not built yet, so
callers still call `close()` explicitly:

```rust
struct Handle: NoCopy {
    path: string

    fn name(self) -> string {
        self.path
    }

    fn close(move self) {
        print("closed {self.path}")
    }
}

fn finish(move h: Handle) {
    h.close()
}

fn main() {
    let h = Handle(path: "report.csv")
    print("reading {h.name()}")    // reading report.csv
    finish(move h)                 // closed report.csv
    // Using `h` again is a compile error (E0184).
}
```

### Generics and interfaces

Interfaces bound generic parameters for monomorphized dispatch, and `any I`
holds heterogeneous conforming values with dynamic dispatch:

```rust
interface Shape {
    fn area(self) -> f64
}

struct Circle: Shape {
    r: f64
    fn area(self) -> f64 { f64.pi * self.r * self.r }
}

struct Rect: Shape {
    w: f64
    h: f64
    fn area(self) -> f64 { self.w * self.h }
}

fn total_area<T: Shape>(xs: [T]) -> f64 {
    let mut sum = 0.0
    for x in xs { sum += x.area() }
    sum
}

fn main() {
    let circles = [Circle(r: 1.0), Circle(r: 2.0)]
    let mixed: [any Shape] = [Circle(r: 1.0), Rect(w: 2.0, h: 3.0)]
    print("{total_area(circles):.2}")    // 15.71
    print("{total_area(mixed):.2}")      // 9.14
}
```

### Diagnostics that show the fix

Every diagnostic carries a stable code, points at the cause, and offers a fix
when it can:

```rust
fn invite(mut guests: [string], name: string) {
    guests.push(name)
}

fn main() {
    let mut guests = ["Aino"]
    invite(guests, "Eino")
    print(guests)
}
```

```console
$ sisu check invite.sisu
error[E0166]: the parameter `guests` of `invite` is `mut`, so its argument needs `mut`
 --> invite.sisu:7:12
  |
7 |     invite(guests, "Eino")
  |            ^^^^^^ needs `mut`
  |
 ::: invite.sisu:1:15
  |
1 | fn invite(mut guests: [string], name: string) {
  |               ------ declared `mut` here
  |
help: add `mut`
  |
7 |     invite(mut guests, "Eino")
  |            +++

sisu: 1 error
sisu: for more on a code, run `sisu explain <code>`: E0166
```

Run `sisu explain E0166` for a broken and fixed program. Pass `--format json`
for JSON Lines with fixes marked safe or unsafe for editors and coding agents.

## Status

Sisu is written in Rust and uses LLVM 23 for native code generation. Nightly
builds target x86-64 Linux, ARM64 Linux, and ARM64 macOS.

**Works today:**

- Eight integer types (`i8`..`i64`, `u8`..`u64`), `f32`, `f64`, `bool`, `char`, UTF-8
  `string`, and `unit`
- Value structs with methods, `mut` parameters, and move-only `NoCopy` structs
  with `move`. Function types (plain, `mut`, `move`), copy-capturing closures,
  optionals (`T?`), and recursive enums with payloads
- Arrays, copy-on-write slices (`xs[a..b]`), comparison chains, string
  interpolation, and format specs
- Generics, interfaces, `extend` blocks (including `extend I` interface
  extensions), associated types and bindings, `any I` interface values, and type
  aliases
- `Iterator`, `Iterable`, `Range<T>`, and `for` over iterators. Lazy methods are
  `map`, `filter`, `take`, `take_while`, and `filter_some`. Eager methods are
  `count`, `any`, `all`, `find`, `fold`, `to_array`, and `sum`
- Exhaustive `match` with nested, alternative, guarded, and range patterns
- `main(args)`, `read_line()`, `print`, `eprint`, `dbg`, `panic`, `assert`,
  `@test` functions, and the CLI commands `run`, `build`, `check`, `explain`,
  `test`, and `verify` (with diff-scoped coverage)

**Proof points:**

- [selfhost/lexer.sisu](selfhost/lexer.sisu) implements Sisu's lexer for valid
  source in Sisu using generics, interfaces, closures, and `Iterator`. It
  matches `sisu build --emit tokens` byte-for-byte in CI.
- Small single-threaded benchmarks ([Benchmarks](docs/benchmarks.md), commit
  `6d7902c91` on 2026-12-29): Sisu led `fannkuch_redux` (0.113 s vs C 0.120 s).
  It beat C on `sha256` (0.030 s vs 0.031 s) and `binary_trees` (0.529 s at
  37.8 MiB vs C 0.673 s and Rust 0.772 s). It matched C and Rust on `raytrace`
  (0.075 s) and `quicksort` (0.548 s), and trailed Rust on `fib` (0.313 s vs
  0.173 s). Small programs built in 25 to 51 ms.

**Coming next:** ergonomics and agent tools, `Result` with `?`, modules and a
standard library, and `sisu fmt`. See the [Roadmap](docs/roadmap.md).

## Start here

| You want to | Read |
| --- | --- |
| Install Sisu and run a program | [Getting Started](#getting-started) |
| Look up a language construct or rule | [Language reference](docs/reference/README.md) |
| Browse every compiler error and warning | [Diagnostic codes](docs/diagnostics/README.md) |
| Build Sisu from a clone | [Developing Sisu](docs/development.md) |
| See how the compiler is put together | [Architecture](docs/architecture.md) |
| See what is planned | [Roadmap](docs/roadmap.md) |
| Compare Sisu's speed, memory, and binary size | [Benchmarks](docs/benchmarks.md) |
| Change the code | [Contributing](CONTRIBUTING.md) |
| Look up a term | [Glossary](GLOSSARY.md) |
| Read why a design choice was made | [Decisions](docs/adr) |

## License

Sisu is licensed under the [MIT License](LICENSE).
