# Compile-time evaluation uses `const` and a MIR interpreter

Status: proposed, 2026-12-31; amended 2026-12-31. Amends
[ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md)
(compile-time value failures in `mono`) and
[ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md)
(static sharing across tasks). Supersedes the deferred `@cfg` note in
[ADR 0067](0067-pattern-expressions-let-chains-and-array-patterns.md). Builds on
[ADR 0001](0001-newline-terminated-statements.md),
[ADR 0003](0003-arithmetic-panics.md),
[ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md),
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0010](0010-tasks-share-no-objects.md),
[ADR 0017](0017-floats-follow-ieee-754.md), and
[ADR 0025](0025-mir-holds-every-count.md).
Also builds on
[ADR 0033](0033-every-language-feature-has-a-generator-rule.md),
[ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md),
[ADR 0045](0045-codegen-units-split-by-default.md),
[ADR 0048](0048-a-large-value-stays-in-memory.md),
[ADR 0052](0052-a-join-takes-the-type-of-one-of-its-members.md),
[ADR 0055](0055-attributes.md),
[ADR 0057](0057-move-only-structs.md), and
[ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md).
Further builds on
[ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md),
[ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md),
[ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md), and
[ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md).

Today, `crates/sisuc/src/check/constant.rs` folds only scalar top-level `const`
expressions on TIR.
Horizon 3 needs compile-time functions for lookup tables, generic
`FixedArray<T, N>` and `Simd<T, N>` lengths ([ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)),
and constant-argument struct `where` invariants (`docs/register.md`).
Systems code also needs compile-time target selection without breaking
[ADR 0055](0055-attributes.md)'s rule that attributes never remove declarations.
This record defines `const` declarations (`const NAME = expr`, top-level and
local), `const fn`, top-level `const if`, `const N: T` generic parameters, a
deterministic MIR interpreter, and frozen read-only globals.
Body `const if`, homogeneous `const for`, and static reflection
(`fields_of<T>()`, `variants_of<T>()`) stay in a companion Horizon 3 ADR.
They wait until static interface methods and Milestones 10 and 11 settle
(amended 2026-12-31).

## Decision

1. **One `const` keyword covers constants, `const fn`, and top-level `const if`.**
   Horizon 3 reuses `TokenKind::Const` (`const`) across `const NAME = expr`,
   `const fn`, and top-level `const if`, adding no new keyword (amended
   2026-12-31).
   - **Plain `const NAME = expr` stays for top-level and local constants.**
     `const NAME = expr` and `const NAME: T = expr` declare a compile-time
     constant at module top level (with optional `pub` before `const`) or
     inside a block.
     Keeping `const NAME = expr` avoids a `const let` form and matches Rust,
     TypeScript, and C# habits.
     `const mut` and `const ... else` are syntax errors.
     A `const` binding holds only the pure value types allowed in `const fn`
     (decision 4), excluding `NoCopy`, `any I`, function values, closures, and
     `CPtr<T>`.
     Top-level `const` bindings and type-level `const` arguments resolve in
     dependency order with cycle detection across constants and types (such as
     `struct S { a: FixedArray<u8, { size() }> }` where `size()` constructs `S`).
   - **Concrete and dependent constant expressions.**
     A constant expression is **dependent** when it reaches an outer type
     parameter or a `const` generic parameter.
     That includes transitive references through a local `const`.
     Every other constant expression is **concrete**.
   - **Modifier and attribute order.**
     Attributes sit on lines above modifiers per [ADR 0055](0055-attributes.md),
     followed by optional `pub`, then `const`, then `fn` or `NAME`.
     Top-level `const if` carries no `pub` and no attributes; declarations
     inside its blocks carry their own.
   - **Lexer layout and parser item recovery.**
     Because `Brackets::note` (`crates/sisuc/src/lexer/mod.rs`) and `put`
     (`selfhost/lexer.sisu`) scan one token at a time, both add a pending-`const`
     state for `const fn` and top-level `const if`.
     `Statements::read` sets `s.header` and `s.params` for `const fn`,
     `keep_list_open` accepts `const` for `<const N: T>`, and `Brackets::note`
     sets `self_ending = true` when `if` follows `const`.
     `crates/sisuc/src/parser/item.rs` treats `const NAME` as single-line,
     `const fn` as brace-ended with `header` reading the name at `start + 2`,
     and top-level `const if` through its whole `else` chain.
     `member_lines`, `member`, `enum_line`, and `extend_line` accept `const fn`
     methods on `struct`, `enum`, and `extend` blocks.

```sisu
const TABLE_LEN = pow2(8)

const fn pow2(n: i64) -> i64 {
    let mut acc = 1
    for _ in 0..n {
        acc *= 2
    }
    acc
}
```

2. **Top-level `const if` handles target selection; body `const if` waits for
   static reflection.**
   - **Target facts under `std.target`, with no optimization flags.**
     The compiler provides four target constants: `std.target.os` (`"linux"`,
     `"macos"`, `"windows"`, or `"wasi"`), `std.target.arch` (`"x86_64"`,
     `"aarch64"`, or `"wasm32"`), `std.target.endian` (`"little"` or `"big"`),
     and `std.target.pointer_width` (`32` or `64`, type `i64`).
     Reserving `std` as a root namespace lands in Milestone 11
     ([ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md))
     and is a prerequisite for `std.target.*`.
     Using `std.target.*` avoids colliding with local variables named `target`
     and works before `import` resolution.
     No `debug`, `release`, or optimization-level constant exists, so `-O0` and
     `-O2` keep identical program meaning
     ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).
   - **Top-level `const if` replaces deferred `@cfg`.**
     At module top level, `const if cond { items... }` accepts optional
     `else const if` chains and `else { items... }`.
     Allowed nested items are `import` (including `import unsafe`), `extern fn`,
     `extern struct`, `fn`, `const fn`, `const`, `struct`, `enum`,
     `interface`, `extend`, `type`, and nested `const if`.
     Top-level conditions allow only `std.target.*`, literals, comparisons,
     `&&`, `||`, `!`, and parentheses.
     User `const fn` calls and module constants are forbidden in top-level
     conditions because pruning runs before imports load.
     The parser parses every branch so syntax errors surface on every target.
     Right after parsing each file, the compiler evaluates top-level `const if`
     against the active `--target` triple (or host triple).
     It flattens the taken branch's items into module scope and drops untaken
     branches before imports, name resolution, and capability checks
     ([ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md)).
     This supersedes the deferred `@cfg` note in
     [ADR 0067](0067-pattern-expressions-let-chains-and-array-patterns.md) and
     keeps [ADR 0055](0055-attributes.md)'s rule that attributes never remove
     declarations.
   - **Unused-code warning and safe-fix safety.**
     No unused-code warning or safe fix may ignore a use in a skipped branch.
     A syntactic walk over skipped top-level `const if` branches marks every
     occurring item, field, and variant name as used.
     That covers `W0012` and `W0013`, keeping safe fixes on one target from
     breaking another target.

```sisu
const if std.target.os == "linux" {
    import unsafe
    extern "C" fn getrandom(buf: CPtr<u8>, len: u64, flags: u32) -> i64
    fn entropy_word() -> u64 { linux_entropy() }
} else {
    fn entropy_word() -> u64 { fallback_entropy() }
}
```

3. **Body `const if` and `const for` wait for the static-reflection ADR.**
   Inside a `const fn`, plain `if` and `for` loops already execute at compile
   time in `mir::eval`.
   Deferring body `const if` and `const for` until static reflection lands
   avoids premature unrolling complexity and keeps `mono.rs`'s linear-IR rule
   intact (amended 2026-12-31).
   When static reflection (`fields_of<T>()`, `variants_of<T>()`) lands in its
   companion Horizon 3 ADR, it adds body `const if` and `const for` together.

4. **`const fn` purity rules and `const N: T` generic parameters.**
   - **`const fn` dual use.**
     Calling a `const fn` from a compile-time context runs it in `mir::eval`.
     Calling it from runtime code compiles and runs it as an ordinary function.
     Inside a `const fn`, plain `if`, `while`, `for`, `loop`, and `let mut`
     already run at compile time during `mir::eval`.
     A local `const` inside a `const fn` still cannot read that function's
     runtime parameters, because the same body compiles for runtime calls.
   - **Allowed operations in `const fn` (checked at definition time).**
     Supported types are the ten number types (`i8` to `u64`, `f32`, `f64`),
     `bool`, `char`, `string`, `unit`, and tuples.
     Copyable structs and copyable enums (including recursive boxed enums) are
     also supported.
     `[T]`, `FixedArray<T, N>`, `Simd<T, N>`, `SimdMask<N>`, `Option<T>`, and
     `Result<T, E>` (`T | E`) are also supported.
     Control flow, local `let mut`, `mut` parameters, `mut self`, `match`, `is`,
     and `let`-chains are allowed.
     Array and string slicing, `chars()`, `bytes()`, `string(cs)`, primitive
     interpolation, and calls to other `const fn`s are allowed.
     `assert` and `panic` are allowed and turn a failing run into a compile
     error.
     Exact IEEE 754 float ops are allowed: `+`, `-`, `*`, `/`, unary `-`,
     comparisons, `abs`, `sqrt`, `floor`, `ceil`, `trunc`, and `round`.
     `min`, `max`, `clamp`, `is_nan`, `is_infinite`, and `is_finite` are also
     allowed.
     Float semantics match `crates/sisuc/src/codegen/math.rs`: `round` rounds
     half away from zero (`llvm.round`), and `-0.0` is preserved.
     `min`, `max`, and `clamp` follow IEEE 754-2019 `minimumNumber` and
     `maximumNumber` (`-0.0 < +0.0`, non-NaN wins over NaN, not Rust
     `f64::min`).
   - **Excluded from `const fn` (rejected at definition time).**
     Calls to non-`const` functions, closures, function values, `any I` values
     and dynamic dispatch, and interface requirements are rejected.
     Interfaces have no `const fn` requirements in this ADR.
     All I/O and ambient effects (`print`, `eprint`, `dbg`, `read_line`,
     `std.fs`, `std.net`, `std.env`, `std.process`, `std.time`, `std.rand`) are
     rejected.
     `unsafe` calls, `extern fn`, and `CPtr<T>` are rejected
     ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)).
     Concurrency (`scope`, `spawn`, `channel`;
     [ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md)) is
     rejected.
     `NoCopy` types and `drop` blocks are rejected
     ([ADR 0057](0057-move-only-structs.md),
     [ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
     Non-portable `libm` transcendentals are rejected because rounding varies
     across targets.
     That excludes `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `exp`,
     `ln`, `log2`, `log10`, `pow`, and `hypot`.
     `exp2`, `sinh`, `cosh`, and `tanh` are excluded too if added to `MathOp`
     later.
   - **Generic `const` parameters (`const N: T`).**
     Generic functions, structs, enums, `extend` blocks, and type aliases may
     declare `const` parameters in any order alongside type parameters.
     Allowed `const` parameter types are the eight integer types (`i8` to `u64`),
     `bool`, and `char`, including type aliases resolving to them.
     Floats (`f32`, `f64`), strings, arrays, and structs are rejected as `const`
     type parameters because NaN and structural equality complicate type
     identity.
     This completes [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)'s
     Horizon 3 handoff for generic `FixedArray<T, N>` and `Simd<T, N>`.
     In type annotations, a `const` argument is a literal (including negative
     integers), a `const` identifier, or a braced expression `{ expr }`.
     In expression-position `<...>` lookahead (`crates/sisuc/src/parser/ty.rs`,
     `type_args_follow`), bare non-negative integer literals stay limited to
     `FixedArray`, `Simd`, and `SimdMask`.
     That matches [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md).
     Literal `const` arguments to user generics in expressions require braces
     (such as `pad<{ 8 }>(x)` or `flag<{ true }>(x)`), keeping
     `f(a < 1, b > (c))` two comparisons.
     `scan_type` skips balanced `{ ... }` once under `MAX_DEPTH` without
     re-scanning inner levels.
     Following Rust's `min_const_generics` rule, a type-level `const` argument
     must be a bare `const` generic parameter (`N`) or a **concrete** constant
     expression (decision 1).
     Dependent expressions (including `N + 1` or a dependent local `const` such
     as `const M = N - 1`) are rejected in type positions to avoid a
     dependent-type solver.
     They stay legal in body `const` bindings.
     To keep [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md)
     type checking sound, a signature **proves** every `FixedArray`, `Simd`,
     and `SimdMask` type contained in its parameter or return types.
     That looks through struct fields, enum payloads, and type aliases, so
     wrapper types like `Buf<N>` work cleanly.
     A proven `Simd<T, N>` also proves `SimdMask<N>` and `FixedArray<T, N>`.
     A proven `SimdMask<N>` also proves `FixedArray<bool, N>` (matching
     `mask.to_fixed()` in [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)).
     Every `FixedArray`, `Simd`, or `SimdMask` in a generic body that mentions
     an outer type or `const` parameter must be proven by its own signature.
     Every such proven-type requirement of a callee it calls must be proven by
     that signature too.
     The target of an `extend` block must prove every such type contained in
     its associated type choices.
     Concrete `FixedArray`, `Simd`, and `SimdMask` types naming no outer
     generic parameter check directly at the definition and need no signature
     proof.
     Otherwise the definition fails to compile.
     Local inference infers `const` parameters from call arguments and expected
     types.

```sisu
const fn dot<const N: i64>(a: FixedArray<f64, N>, b: FixedArray<f64, N>) -> f64 {
    let mut sum = 0.0
    for i in 0..N {
        sum += a[i] * b[i]
    }
    sum
}
```

5. **`mir::eval` interprets lowered MIR deterministically across targets.**
   A new `mir::eval` module under `crates/sisuc/src/mir/` interprets lowered
   MIR (before RC, borrow, hoist, and drop passes) on pure Rust value trees,
   ignoring RC statements.
   It replaces the ad-hoc TIR folder in `crates/sisuc/src/check/constant.rs`
   with one evaluator for scalars, aggregates, and `const fn` calls.
   Evaluation uses the target triple's `std.target.*` constants and data layout,
   never host assumptions.
   Newly produced NaNs canonicalize to exact quiet NaN bit patterns
   (`0x7ff8_0000_0000_0000` for `f64`, `0x7fc0_0000` for `f32`) with `-0.0`
   preserved, keeping cross-compilation bit-identical.
   Evaluation runs in two stages without running full-program `mono` twice or
   adding layer back-edges (`crates/architecture/tests/architecture.rs`):
   - **Layer seam:** Because `LAYERS` orders `check`, `mono`, then `mir`,
     `front_end` injects a `const`-evaluator callback into `check` and `mono`
     so neither imports `mir` directly.
   - **Stage A (during `check`):** Demand-driven evaluation handles every
     **concrete** `const` binding (top-level and local), type-level concrete
     `const` arguments, and struct `where` checks (`docs/register.md`).
     Today `mir::lower::lower` lowers a whole post-`mono` `tir::Program`.
     Stage A adds a per-function concrete lowering entry point in `mir::lower`
     and instantiates concrete generic `const fn` calls locally.
     Before lowering any reached `const fn` copy, Stage A evaluates any
     dependent local `const` bindings on that copy and memoizes results.
   - **Stage B (in `mono.rs`):** After instantiating generics with concrete `T`
     and `const` values, `mono.rs` runs `mir::eval` for dependent local `const`
     bindings.
   - **Cycle detection across Stage A and Stage B:** Any constant expression
     that needs a `const fn` copy whose own compile-time forms are still in
     evaluation reports a cycle error instead of looping.
     That covers self-referential local `const` bindings alongside top-level
     `const` and type-level cycles.
   - **Dependency on `sisu check` building MIR:** Today `sisu check` stops
     before `mono` (`docs/architecture.md`).
     Reporting Stage B failures in `sisu check` needs the unbuilt
     `docs/register.md` ruling ("`sisu check` builds the mir", Horizon 3).
     Once that ruling lands, `sisu check` runs `mono` and Stage B.
   - **Named amendment to [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md):**
     Type errors still never come from instantiating a generic body.
     Compile-time value failures in dependent local `const` bindings can still
     fail in Stage B (`mono.rs`).
     That includes overflow, division by zero (such as `100 / N` with `N == 0`),
     bounds errors, `assert`, `panic`, and cap violations.
     Inside a generic instantiation, they report at the instantiating call with
     the `const` call stack.
   Hard deterministic caps bound every root evaluation: a MIR statement step
   budget (default `1_000_000`), a stack depth cap (`256` frames), a memory
   cap, and an output byte cap.
   Exact cap defaults wait for the Horizon 3 implementation spec.

6. **Frozen `const` values emit as LLVM read-only globals with a unified
   `STATIC_COUNT` sentinel.**
   - **Scalars and small inline values** lower to LLVM constant immediates, or
     deduplicated read-only globals when `Codegen::by_memory` applies
     ([ADR 0048](0048-a-large-value-stays-in-memory.md),
     [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)).
   - **Counted aggregates (`string`, `[T]`, and boxed recursive payloads)**
     generalize `STATIC_STRING_COUNT` (`i64::MIN.cast_unsigned()` in
     `crates/sisuc/src/codegen/string.rs`) to a shared `STATIC_COUNT` sentinel.
     Frozen values hold no cycles, no `NoCopy` types, and no `any I` values.
     Codegen serializes each frozen value tree bottom-up into constant LLVM
     structs and arrays (`set_constant(true)`, `UnnamedAddress::Global`) with
     count `STATIC_COUNT` and `len == cap`.
   - **Required RC and `!range` invariants.**
     `Codegen::load_count` in `crates/sisuc/src/codegen/layout.rs` widens its
     `!range` metadata from `[1, 2^63)` to wrapping `[1, STATIC_COUNT + 1)`.
     That matches `load_string_count` so LLVM never optimizes away static
     checks.
     Generalize `branch_if_static_string` so **every** site that writes a count
     (`add_to_count`) or checks a count (`check_count`, `check_loaded_count`)
     on an array or box first branches on `STATIC_COUNT`.
     That covers `rc_retain`, `decrement` (`define_release`, `define_walk`),
     `define_array_unique`, `array_push`, `define_array_pop`,
     `define_array_trim`, `share_filler` (`@sisu_rc.fill.[T]`), `define_unbox`,
     `define_drop_box`, and `define_unique_box`.
     On the shared path of `unique`, `unique_box`, `push`, and `pop`, static
     blocks copy into a fresh heap block without decrementing the static
     header.
     That avoids `.rodata` writes and `--rc-checks` faults.
     Because `define_walk` skips static boxes, `@sisu_rc.drain` never sees one.
     Because `const` forbids `any I`, `any_unique` and `any_release` need no
     guard.
     Amending [ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md),
     all static blocks with `count == STATIC_COUNT` share across tasks in O(1)
     with no deep copy ([ADR 0010](0010-tasks-share-no-objects.md)).
   - **Multi-CGU deduplication ([ADR 0045](0045-codegen-units-split-by-default.md)).**
     The 256-byte threshold measures the backing serialized block or tree, not
     the 24-byte `{ block, data, len }` header.
     Any frozen `const` over 256 bytes is owned by the codegen unit of the
     first reading function (by function index).
     That owning unit emits the global and every nested sub-global it references
     with `Linkage::External`, `GlobalVisibility::Hidden`, and a stable symbol
     name (`crates/sisuc/src/codegen/mod.rs`).
     Other codegen units emit matching hidden external declarations.

7. **Static compile-time reflection stays a separate Horizon 3 ADR.**
   Static reflection covers `fields_of<T>()`, `variants_of<T>()`, structural
   field bounds, and safe partial construction.
   It depends on static interface methods (lifting `MethodNeedsSelf` in
   `crates/sisuc/src/parser/item.rs`), Milestone 10 and 11 details, and future
   library attributes ([ADR 0055](0055-attributes.md)).
   Keeping it separate lets this ADR deliver compile-time evaluation cleanly
   and leaves body `const if` and `const for` for the reflection ADR.

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Interpreting MIR against target constants keeps cross-compilation identical
  across hosts and forbids `libm` rounding drift.
  Overflows and panics fail at compile time with full call stacks.
  Keeping generic type checking at the definition preserves
  [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md)'s
  type guarantees.
  Excluding `debug` and `release` flags from `const if` guarantees `-O0` and
  `-O2` never diverge.
- **Simplicity and one obvious way ([ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md)).**
  One `const` keyword covers `const NAME = expr`, `const fn`, and top-level
  `const if` with zero new keywords and familiar spelling.
  Top-level `const if` eliminates `@cfg` and keeps [ADR 0055](0055-attributes.md)
  attributes purely declarative.
- **Performance.**
  Frozen tables live in `.rodata` with zero startup cost, copy-on-write safety,
  and O(1) cross-task sharing.
  Dead top-level `const if` branches vanish before imports and codegen.
- **Cost to values above performance.**
  Skipping type checks on untaken top-level `const if` branches means a type
  error in a Linux-only branch is caught only when compiling for Linux.
  Widening `load_count`'s `!range` metadata and guarding `STATIC_COUNT` adds
  one cheap branch in generic RC and COW helpers (still outside hoisted write
  loops per [ADR 0021](0021-a-loop-makes-its-written-arrays-unique-before-it-starts.md)).

## Prior art

Checked against primary sources via GitHits on 2026-12-31.

- **Rust `const fn` and `min_const_generics`
  (`github:rust-lang/reference@e88e8314`, `src/const_eval.md:260-289`,
  `src/items/generics.md:125-146`).**
  Rust interprets `const fn` in the target environment in const contexts and
  compiles it normally outside them.
  It restricts type-level const generic arguments to a single const parameter
  or a concrete expression, and requires `{ expr }` braces around non-trivial
  expressions inside `<...>`.
  Sisu adopts all three rules directly.
- **Rust MIR constant evaluator (`github:rust-lang/rust@1ed841bf`,
  `compiler/rustc_const_eval/src/const_eval/machine.rs:174`,
  `compiler/rustc_const_eval/src/interpret/eval_context.rs:31-41`).**
  `rustc_const_eval` interprets MIR inside `InterpCx` with a compile-time
  machine, keeping evaluation independent of host execution.
  Sisu follows the same MIR-interpreter architecture on lowered MIR.
- **Zig `inline for` (`github:ziglang/zig@738d2be9`,
  `doc/langref/test_inline_for.zig:3-16`).**
  Zig unrolls loops over compile-time-known inputs so each iteration binds a
  compile-time constant value.
  The companion static-reflection ADR can adopt this as `const for`, keeping
  generic bodies definition-checked under
  [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md).
- **`inkwell` 0.11.0 (`github:thedan64/inkwell@4da592ef`, pinned in
  `Cargo.lock`, `src/context.rs:1060-1062`, `src/types/array_type.rs:157-159`,
  `src/types/struct_type.rs:434-436`).**
  Provides `add_global`, `set_constant(true)`, `const_struct`, and
  `const_array` for emitting deduplicated read-only constant globals, matching
  `crates/sisuc/src/codegen/string.rs`.

## Considered options

- **Bundle static reflection (`fields_of<T>()`, `variants_of<T>()`, `Fields<I>`,
  `Partial<T>`) into this ADR.**
  Rejected.
  Static reflection depends on static interface methods (`MethodNeedsSelf` in
  `crates/sisuc/src/parser/item.rs`), Milestone 10 and 11 details, and future
  field attributes.
  Splitting it into a companion Horizon 3 ADR keeps both designs sharp.
- **Instantiation-time type checking for generic `const if` and `const for`
  (Zig `comptime` or C++ `if constexpr` templates).**
  Rejected.
  Allows type errors inside generic bodies on valid calls, breaking
  [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md).
  Top-level `const if` already skips dead branches for target selection
  without changing generic type checking.
- **Type-check both branches of top-level `const if` (and add `@cfg` later).**
  Rejected.
  A macOS build would fail on Linux-only `extern fn` calls inside
  `const if std.target.os == "linux"`, forcing a second conditional-compilation
  mechanism that breaks [ADR 0055](0055-attributes.md).
- **Replace `const NAME = expr` with `const let NAME = expr`.**
  Rejected (amended 2026-12-31).
  Adding `let` adds a `const let` form that differs from Rust, TypeScript, and
  C# habits without saving lexer changes needed by `const fn` and `const if`.
- **Ship body `const if` and `const for` ahead of static reflection.**
  Rejected (amended 2026-12-31).
  Plain `if` and `for` inside `const fn` already run in `mir::eval`; unrolling
  loops waits until `fields_of<T>()` and `variants_of<T>()` need it.
- **Evaluate `const fn` by JIT-compiling and running host machine code.**
  Rejected.
  Breaks cross-compilation determinism, makes step and memory caps unsafe, and
  exposes host `libm` rounding differences.
- **Allow arbitrary `N + 1` arithmetic in type-level const arguments.**
  Rejected.
  Requires a type-level algebraic equivalence solver and causes instantiation-time
  overflow errors inside generic signatures.

## Consequences

- `crates/sisuc/src/lexer/mod.rs` (`Statements::read`, `keep_list_open`,
  `Brackets::note`) and `selfhost/lexer.sisu` add rules for `const fn`,
  `const N: T`, and top-level `const if`.
  This grows `docs/register.md` lexer debt row 3 without adding a keyword.
- `crates/sisuc/src/parser/` updates `item.rs` (`const fn`, `header` at
  `start + 2` for `const fn`, top-level `const if` through `else` chains,
  `member_lines`, `member`, `enum_line`, `extend_line`) and `stmt.rs` (local
  `const NAME = expr`).
  `crates/sisuc/src/parser/ty.rs` adds `const N: T` parameters and braced
  `{ expr }` const arguments in `type_args_follow` while preserving ADR 0066's
  expression-position literal rule.
- The module loader prunes top-level `const if` blocks after parsing and before
  imports, name resolution, and capability checks
  ([ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md)).
  It keeps skipped names for unused-name warnings.
  Milestone 11 ([ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md))
  reserves the `std` root before `std.target.*` lands.
- `crates/sisuc/src/check/` replaces `constant.rs`'s TIR folder with
  demand-driven `mir::eval` via a `front_end` evaluator callback (adding zero
  `BACK_EDGES` in `crates/architecture/tests/architecture.rs`).
  It adds dependency-order resolution with const-and-type cycle checks,
  `const fn` purity checks, and `const` generic checks.
  It also records skipped-branch item, field, and variant names for `W0012`
  and `W0013`.
- `crates/sisuc/src/mir/` adds `mir::eval` and a per-function concrete lowering
  entry point in `mir::lower`.
  Reporting Stage B failures in `sisu check` depends on the unbuilt
  `docs/register.md` ruling ("`sisu check` builds the mir").
- `crates/sisuc/src/mono.rs` instantiates `const` generic parameters and runs
  Stage B for dependent local `const` bindings.
- `crates/sisuc/src/codegen/` generalizes `STATIC_STRING_COUNT` to
  `STATIC_COUNT` and widens `load_count`'s `!range` metadata in `layout.rs`.
  It guards every array and box count write and check (`rc.rs`, `array.rs`,
  `enums.rs`).
  Backing tables over 256 bytes emit once with `External` and `Hidden` linkage
  ([ADR 0045](0045-codegen-units-split-by-default.md)).
- [ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md)
  is amended for Stage B compile-time value failures, and
  [ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md) is
  amended for O(1) cross-task sharing of all `STATIC_COUNT` blocks.
- [ADR 0033](0033-every-language-feature-has-a-generator-rule.md) requires
  generator rules for `const fn`, local `const`, top-level `const if`, and
  `const N: T`.
- [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)'s
  Horizon 3 handoff for generic `FixedArray<T, N>` and `Simd<T, N>` is defined
  here, and [ADR 0067](0067-pattern-expressions-let-chains-and-array-patterns.md)'s
  deferred `@cfg` note is superseded by top-level `const if`.
- Exact interpreter caps and diagnostic codes wait for the Horizon 3
  implementation spec.

## Reconsider when

- Static interface methods and Milestones 10 and 11 land, triggering the
  companion Horizon 3 static-reflection ADR plugging `fields_of<T>()` and
  `variants_of<T>()` into `const for`.
- Real numerical or systems workloads justify `const fn` interface requirements
  or limited type-level arithmetic such as `FixedArray<T, { N + 1 }>`.
- Cross-platform libraries need user-defined build feature flags beyond
  `std.target.*` in `sisu.toml`
  ([ADR 0064](0064-packages-use-sisu-toml-mvs-and-capability-guards.md)).
