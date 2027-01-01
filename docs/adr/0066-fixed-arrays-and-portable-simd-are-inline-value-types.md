# Fixed arrays and portable SIMD are inline value types

Status: proposed, 2026-12-30; amended 2026-12-31. Builds on
[ADR 0003](0003-arithmetic-panics.md),
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0007](0007-arrays-are-values.md),
[ADR 0017](0017-floats-follow-ieee-754.md),
[ADR 0027](0027-what-sisu-is-for.md),
[ADR 0042](0042-a-slice-shares-its-block.md),
[ADR 0046](0046-structs-replace-classes.md), and
[ADR 0048](0048-a-large-value-stays-in-memory.md).
Also builds on
[ADR 0052](0052-a-join-takes-the-type-of-one-of-its-members.md),
[ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md),
[ADR 0056](0056-number-types-convert-only-when-written.md),
[ADR 0057](0057-move-only-structs.md),
[ADR 0059](0059-bitwise-operators-precedence-and-shifts.md),
[ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md),
[ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md), and
[ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md).

Growable arrays (`[T]`) always allocate a reference-counted heap block.
Systems code also needs inline fixed-size arrays for hashes, packets,
matrices, and C structs.
It also needs portable SIMD vectors for codecs, parsers, and numeric loops
without raw pointers or target intrinsics.

## Decision

1. **Three built-in inline types with compile-time lengths.**
   Horizon 2 adds `FixedArray<T, N>`, `Simd<T, N>`, and `SimdMask<N>` as
   compiler-known prelude types (`TypeKind::FixedArray`, `TypeKind::Simd`, and
   `TypeKind::SimdMask` in `crates/sisuc/src/types.rs`).
   User top-level declarations cannot shadow these names
   ([ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)).
   In Horizon 2, `N` is a compile-time `i64` integer literal or top-level
   `const` (including a module-qualified `const` once Milestone 11 lands).
   `crates/sisuc/src/parser/ty.rs` (`type_args_follow`, `scan_list`, and
   `scan_type`) accepts integer literals in expression `<...>` lookahead only
   directly inside `FixedArray`, `Simd`, or `SimdMask` lists, with no unary `-`.
   Existing comparisons such as `f(a < -1, b > (c))`, `f(a < 1, b > (c))`, and
   `f(a < b, 4 > (d + 1))` stay two comparisons.
   Type annotations still parse negative literals in `parse_type` and reject
   `N < 0` in the checker.
   Horizon 3 generalizes `N` to `const N: i64` generic parameters once
   `const fn` lands.
   `Arena<T>` stays on hold until real programs require it
   ([ADR 0046](0046-structs-replace-classes.md)).

2. **`FixedArray<T, N>` construction and expected-type literals.**
   `FixedArray<T, N>` accepts any element type `T` (copyable or `NoCopy`) and
   any non-negative `i64` constant `N`.
   The checker enforces separate compile-time element-count and byte-size caps.
   The element-count cap stays far below `u32::MAX` (well inside `inkwell`
   `array_type(size: u32)`) so zero-sized `FixedArray<unit, N>` bounds LLVM
   compile time.
   When the expected type at a literal site is `FixedArray<T, N>`:
   - `[e0, e1, ...]` with exact count `N` builds `FixedArray<T, N>` inline with
     no heap allocation; a count mismatch is a compile error.
   - `[v; K]` with a compile-time constant `K == N` and copyable `T` builds
     `FixedArray<T, N>` inline; a non-constant `K`, wrong count, or `NoCopy`
     `T` is a compile error.
   - `[]` builds `FixedArray<T, 0>` when `FixedArray<T, 0>` is expected.

   Expected types reach `[...]` and `[v; K]` through the same forms as for
   `[T]` today (`docs/reference/literals.md`).
   That peels `?` and the success side of `T | E` and flows through `if`,
   `match`, `loop`, struct fields, typed `let`, call arguments, returns, and
   `opt ?? [...]`.
   Without an expected `FixedArray` type, `[...]` and `[v; n]` remain growable
   `[T]`.
   An untyped `let a = [1, 2, 3]` always binds `[i64]` and never switches
   retroactively to `FixedArray` under
   [ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md).
   In an unannotated join such as `if c { FixedArray([1, 2]) } else { [3, 4] }`,
   `[3, 4]` types as `[i64]` and fails to join under
   [ADR 0052](0052-a-join-takes-the-type-of-one-of-its-members.md), with no
   implicit conversion.
   Explicit constructors work without an expected type:
   - `FixedArray([e0, e1, ...])` infers `N` from the element count and joins
     element types per
     [ADR 0052](0052-a-join-takes-the-type-of-one-of-its-members.md).
   - `FixedArray([v; K])` infers `T` and `K` for a compile-time constant `K`
     and copyable `T`.
     `FixedArray(xs)` on a growable array is rejected; use
     `FixedArray<T, N>.from_array(xs)`.
   - `FixedArray<T, N>([e0, e1, ...])` and `FixedArray<T, N>([v; K])` check
     count `N` and push `T` into each element, including typed literals
     ([ADR 0056](0056-number-types-convert-only-when-written.md)).
   - `FixedArray<T, N>.fill(v)` copies `v` into `N` slots (copyable `T` only).
   - `FixedArray<T, N>.from_fn(f: (i64) -> T)` evaluates `f(0)` through
     `f(N - 1)` in order, supporting `NoCopy` `T`.
   - `FixedArray<T, N>.from_array(xs: [T]) -> FixedArray<T, N>?` copies `xs`
     when `xs.len() == N` and returns `None` otherwise (copyable `T` only).

3. **`FixedArray<T, N>` semantics, ownership, layout, and C FFI.**
   Elements live inline as LLVM `[N x T]` with no header, no reference count,
   and no heap allocation.
   - `a.len()` returns `N` as `i64`.
   - `a[i]` reads element `i: i64` and panics on out-of-bounds indices (exit
     code 101); `a.get(i)` returns `T?` for copyable `T`.
   - On a mutable root, `a[i] = v` and `f(mut a[i])` update in place with no
     uniqueness check.
     Overlapping `mut` arguments on one root use the existing `check/moves.rs`
     (`SlotNode`) and `mir` overlap rules.
   - `for x in a` yields read bindings in `0..N` order without copying.
     It locks `a`'s root (`E0188`) for both copyable and `NoCopy`
     `FixedArray`.
     Unlike `[T]`, this lets loops read large inline buffers without copying.
     `for x in move a` is `E0185`, matching `[T]`.
   - Range slicing `a[lo..hi]` is rejected on `FixedArray<T, N>` because slices
     share a counted heap block ([ADR 0042](0042-a-slice-shares-its-block.md)).
     Call `a.to_array() -> [T]` for an explicit heap copy (copyable `T` only).
   - Storing a `[U]` or `string` into a `FixedArray` (construction, `a[i] = v`,
     or `mut` store-back) is a trim point
     ([ADR 0042](0042-a-slice-shares-its-block.md)).
   - `FixedArray<T, N>` is move-only iff `T` is move-only.
     It is counted iff `N > 0` and `T` is counted (`Type::is_counted`), and
     needs drop iff `N > 0` and `T` needs drop.
     Elements drop in forward `0..N` order
     ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
     If a literal or `from_fn` panics partway under Horizon 2 unwinding
     ([ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md)),
     initialized elements `0..k` drop in reverse `(k - 1)..=0` order.
     This matches [ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)
     live temporaries.
   - Moving one element (`move a[i]`) is `E0185`, matching `[T]`; use
     `exchange(mut a[i], move v)`.
   - A `FixedArray<T, N>` holds `T` inline for every `N`, including `N == 0`,
     because LLVM rejects recursive `[0 x %S]` structs.
     Any direct or mutual inline self-cycle through `FixedArray` fails with
     `E0027` for every `N`.
     Buildable cycles through an enum or optional (such as
     `enum Tree { Leaf(i64); Node(FixedArray<Tree, 2>) }` or
     `struct S { kids: FixedArray<S?, 4> }`) stay valid.
     In those cases, `tir.rs` (`inline_type` and `layout_types`) traces through
     `FixedArray` and boxes the declaring field as today.
   - Copyable `FixedArray<T, N>` gets generated `Display` (printing
     `[e0, e1, ...]`), `Eq` (when `T: Eq`, IEEE 754 for floats), `Ord`
     (lexicographic when `T: Ord`), and `Hash` (when `T: Hash`).
     It also converts to `any I`.
   - `Codegen::by_memory` (`crates/sisuc/src/codegen/layout.rs`) extends to
     any aggregate (`StructType` or `ArrayType`) over `LARGEST_LLVM_VALUE`
     (256 bytes) or over 32 scalar elements
     ([ADR 0048](0048-a-large-value-stays-in-memory.md)).
     Scalar elements are counted recursively through nested arrays and structs
     so a whole aggregate never has fewer elements than a part.
     The Horizon 2 spec measures the final element cutoff.
     Dynamic indexing lowers via stack GEP rather than scalarizing elements.
   - `FixedArray<T, N>` has C inline array layout (`N * stride_of(T)`,
     alignment `align_of(T)`).
     It is valid inside `extern struct` when `N > 0` and `T` is a valid
     `extern struct` field type
     ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)).
     It is a compile error as a direct `extern fn` parameter or return type
     because C passes arrays as pointers and forbids array return values.
     Cross C function boundaries via a `FixedArray` field inside an
     `extern struct` or ADR 0060 buffer helpers.

```sisu
struct Packet {
    ip: FixedArray<u8, 4>
    buf: FixedArray<u8, 64>
}

let p = Packet(ip: [127, 0, 0, 1], buf: [0; 64])
let fixed = FixedArray([1, 2, 3])
```

4. **`Simd<T, N>` lane rules, operators, and wrapping exception.**
   `Simd<T, N>` requires `T` to be one of the ten number types (`i8` to `u64`,
   `f32`, `f64`).
   `N` must be a power of 2 in `{2, 4, 8, 16, 32, 64}` with total byte width
   `N * size_of(T) <= 64` (512 bits).
   `Simd<T, N>` is always copyable, uncounted, never needs drop, and stays
   under `LARGEST_LLVM_VALUE`.
   In SSA values and Sisu call boundaries, `Simd<T, N>` lowers to `<N x T>`.
   In memory (locals, struct and enum fields, `FixedArray` elements, and array
   storage), `Simd<T, N>` is `[N x T]` with alignment `align_of(T)` (at most 8
   bytes).
   Loads into and stores from `<N x T>` use `align_of(T)`, keeping
   `codegen/enums.rs`, `codegen/array.rs` (`trim_words`), and allocation code
   sound with no alignment above 8.
   - **Construction and transfer:** `Simd<T, N>.splat(x)`,
     `Simd<T, N>.from_fixed(a)`, `v.to_fixed()`,
     `Simd<T, N>.from_array(xs, offset)` (panics out of bounds),
     `Simd<T, N>.try_from_array(xs, offset) -> Simd<T, N>?`, and
     `v.write_to_array(mut xs, offset)` (unaligned vector load and store,
     panics out of bounds).
     Array loads and stores check `offset >= 0 && xs.len() - offset >= N`
     without overflowing `offset + N`.
   - **Lane access:** `v[i]` (bounds-checked `extractelement`),
     `v.get(i) -> T?`, `v[i] = x` on `let mut v` (`insertelement`), and
     `v.len() -> i64`.
   - **Float `Simd` (`f32`, `f64`):** `+`, `-`, `*`, `/`, and unary `-` follow
     IEEE 754 lane-by-lane ([ADR 0017](0017-floats-follow-ieee-754.md)).
     Methods include `abs`, `sqrt`, `floor`, `ceil`, `trunc`, `round`, `min`,
     `max`, `clamp`, and `mul_add` (`llvm.fma`).
     `min`, `max`, and `clamp` use `llvm.minimumnum` and `llvm.maximumnum`,
     matching scalar floats across `-O0` and `-O2`
     (`crates/sisuc/src/codegen/math.rs`).
     On the x86-64 `generic` SSE2 baseline, `mul_add` and rounding lower to
     per-lane library calls until target-feature dispatch lands.
   - **Integer `Simd` (`i8` to `u64`):** `+`, `-`, `*`, and signed unary `-`
     wrap modulo `2^w` lane-by-lane (`add`, `sub`, `mul` on `<N x T>`).
     This is a bounded, type-visible exception to
     [ADR 0003](0003-arithmetic-panics.md) so integer SIMD code stays ergonomic
     and branchless.
     Integer `/` and `%` are compile errors: SIMD hardware lacks integer vector
     division and division by zero cannot wrap.
     Explicit `saturating_add`, `saturating_sub`, `min`, `max`, and `clamp`
     lower to LLVM vector saturating and min/max intrinsics.
   - **Bitwise and shifts on integer `Simd`:** `&`, `|`, `^`, and `~` follow
     [ADR 0059](0059-bitwise-operators-precedence-and-shifts.md) precedence and
     parenthesis rules.
     Both scalar shifts (`v << n`, `v >> n`, and signed `v.shift_right_zero(n)`)
     and per-lane shifts (`v.shl_lanes(counts)`, `v.shr_lanes(counts)`, and
     signed `v.shift_right_zero_lanes(counts)`) mask shift counts with
     `bit_width - 1`.
     One uniform masking rule matches wrapping integer `Simd` arithmetic and
     keeps every vector shift branchless and poison-free.
     `shr_lanes` matches `>>` (arithmetic on signed lanes, logical on unsigned
     lanes).
   - **Conformances:** `Simd<T, N>` gets generated `Display` (printing
     `Simd([e0, ...])`) and `Eq` (`==` returns `bool`, all lanes equal, IEEE
     754 for floats), and no `Ord`.

5. **`SimdMask<N>`, reductions, shuffles, and portability.**
   - **Lane comparisons:** `lanes_eq`, `lanes_ne`, `lanes_lt`, `lanes_le`,
     `lanes_gt`, and `lanes_ge` return `SimdMask<N>` (`N` in
     `{2, 4, 8, 16, 32, 64}`).
     Float lane comparisons use LLVM ordered `fcmp` predicates (`==`, `<`, `<=`,
     `>`, `>=`) and unordered `fcmp une` for `lanes_ne`.
   - **Mask operations:** `SimdMask<N>` provides `select(if_true, if_false)`,
     `any()`, `all()`, `to_bitmask() -> u64`,
     `SimdMask<N>.from_bitmask(bits: u64)` (keeps low `N` bits),
     `SimdMask<N>.splat(b)`, `from_fixed`, `to_fixed`, `mask[i]`,
     `mask.get(i)`, `&`, `|`, `^`, `~`, `Eq`, and `Display` (no `Ord`).
     `~mask` clears unused upper bits (`& ((1 << N) - 1)` for `N < 64`; all 64
     bits stay live for `N == 64`).
     That keeps `to_bitmask()`, `any()`, and `Eq` exact.
   - **Canonical mask storage:** In memory and across calls, `SimdMask<N>`
     stores an unsigned bitmask (`u8`, `u16`, `u32`, or `u64` for `N <= 8`,
     16, 32, or 64).
     Unused upper bits stay zero.
     Codegen converts between the low `N` bits and `<N x i1>` at vector
     comparison and `select` sites, avoiding `<N x i1>` aggregate ABI quirks
     across targets.
   - **Reductions:** `reduce_sum()`, `reduce_min()`, and `reduce_max()`.
     Integer `reduce_sum()` wraps like `+`.
     Float `reduce_sum()` starts from lane 0 (`v[0]`) and adds lanes `1..N` in
     order without fast-math reassociation, preserving `-0.0` and matching
     `-O0` and `-O2`
     ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).
     Float `reduce_min()` and `reduce_max()` follow IEEE 754-2019
     `minimumNumber` and `maximumNumber` (`-0.0 < 0.0`), lowering via
     sequential or pairwise `llvm.minimumnum` and `llvm.maximumnum` rather than
     `llvm.vector.reduce.fmin` or `fminimum`.
   - **Shuffles:** `v.shuffle(indices)` (indices in `0..N`) and
     `Simd.shuffle2(a, b, indices)` (indices in `0..(2 * N)`) check constant
     indices at compile time and lower to LLVM `shufflevector`.
   - **Portability and C FFI:** `Simd<T, N>` lowers to LLVM `<N x T>` via
     `inkwell` (`vec_type`, `build_extract_element`, `build_insert_element`,
     `build_shuffle_vector`, `build_select`, and LLVM intrinsics) with no
     target-specific Sisu intrinsics.
     LLVM legalizes vectors to SSE2 on the x86-64 `generic` baseline, NEON on
     ARM64, or scalar fallback.
     `Simd<T, N>` and `SimdMask<N>` are rejected in `extern fn` and
     `extern struct` because C vector ABIs depend on target CPU flags; cross C
     boundaries with a `FixedArray<T, N>` field of an `extern struct` instead.

```sisu
let a = Simd<f32, 4>.from_fixed([1.0, 2.0, 3.0, 4.0])
let b = Simd<f32, 4>.splat(2.0)
let prod = a * b
let mask = prod.lanes_gt(Simd<f32, 4>.splat(4.0))
let clamped = mask.select(Simd<f32, 4>.splat(4.0), prod)
let total = clamped.reduce_sum()
```

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Length mismatches, invalid SIMD widths, bad shuffle indices, and integer SIMD
  division fail at compile time.
  Wrapping integer arithmetic is restricted to the `Simd<T, N>` type so scalar
  integer safety ([ADR 0003](0003-arithmetic-panics.md)) stays intact.
  Ordered float reductions and `minimumnum`/`maximumnum` keep `-O0` and `-O2`
  identical.
- **Simplicity.**
  Expected-type `[...]` and `[v; N]` keep structs, lookup tables, and nested
  matrices readable without new punctuation sigils.
  Restricting `N` to concrete constants in Horizon 2 avoids building a
  throwaway const-generics solver before Horizon 3's MIR `const fn` evaluator.
- **Performance.**
  `FixedArray<T, N>` removes heap allocation and reference-count checks for
  fixed buffers.
  `Simd<T, N>` emits native vector instructions on the target baseline (SSE2 on
  x86-64, NEON on ARM64).
  Where the baseline lacks a vector instruction (such as x86-64 `mul_add` and
  rounding), it falls back to per-lane calls.
- **Cost to values above performance.**
  Integer `Simd` `+`, `-`, and `*` wrap instead of panicking, trading
  [ADR 0003](0003-arithmetic-panics.md) uniformity on vector types for ergonomic
  branchless SIMD loops.
  Expected-type `[...]` means a reader checks the callee signature to know
  whether `f([1, 2, 3])` builds `[T]` or `FixedArray<T, 3>`.

## Prior art

Checked against primary sources via GitHits on 2026-12-30.

- **Swift `InlineArray` (SE-0453,
  `github:swiftlang/swift-evolution@3c838486`, `proposals/0453-vector.md`).**
  Swift builds `InlineArray` from `[1, 2, 3]` when the type is concretely known
  and rejects wrong counts at compile time.
  It also supports noncopyable elements and C inline array layout.
  Sisu follows the same expected-type rule while keeping untyped `[...]` as
  growable `[T]`.
- **Rust `std::simd` (`github:rust-lang/portable-simd@3df387e8`).**
  Rust caps portable masks at 64 lanes (`to_bitmask() -> u64`) and converts
  between `Simd<T, N>` and `[T; N]`.
  It also keeps `==` returning `bool` (`PartialEq`) beside lane masks and makes
  integer SIMD operators wrap.
  Sisu adopts all four rules and adds a 64-byte width cap so vectors fit
  hardware registers cleanly.
- **`inkwell` 0.11.0 (`github:thedan64/inkwell@4da592ef`, pinned in
  `Cargo.lock`).**
  Provides `array_type(size: u32)`, `vec_type(size: u32)`,
  `build_extract_element`, `build_insert_element`, `build_shuffle_vector`,
  `build_select`, vector `build_int_add`/`build_float_add`, and
  `Intrinsic::find`.

## Considered options

- **Always explicit `FixedArray(...)`, rejecting bare `[...]` for fixed
  arrays.**
  Rejected.
  Nested matrices, lookup tables, and struct initializers become repetitive,
  while Sisu already uses expected types for numeric literals, `Option`, and
  `any`.
- **Dedicated bracket sigil such as `#[1, 2, 3]` or `[|1, 2, 3|]`.**
  Rejected.
  Adds punctuation noise against
  [ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md).
- **Explicit `wrapping_add` only on integer `Simd` (no `+`, `-`, `*`).**
  Rejected.
  Keeps [ADR 0003](0003-arithmetic-panics.md) uniform, but makes everyday
  integer SIMD code verbose; wrapping on `Simd` is already visible in the type.
- **Panicking integer `Simd` `+`, `-`, `*`.**
  Rejected.
  Vector overflow intrinsics plus horizontal reductions and branches defeat
  SIMD throughput and create a hidden performance trap.
- **General `const N: i64` generic parameters in Horizon 2.**
  Rejected.
  Pulling const generics ahead of Horizon 3's MIR `const fn` evaluator forces
  temporary const-evaluation rules that Horizon 3 would replace.
- **Named SIMD types (`F32x4`, `U8x16`, ...) instead of `Simd<T, N>`.**
  Rejected.
  Adds dozens of distinct type names and blocks Horizon 3 `const N: i64`
  generic SIMD helpers.
- **Include `Arena<T>` or `InlineVec<T, N>` in this ADR.**
  Rejected.
  `Arena<T>` stays deferred until real programs need it, and `InlineVec<T, N>`
  adds partial-initialization drop tracking that waits for real demand.

## Consequences

- Horizon 2 extends `types.rs`, `parser/ty.rs`, `check/`, `mono.rs`, `mir/`,
  and `codegen/layout.rs` (`by_memory`) for `FixedArray<T, N>`, `Simd<T, N>`,
  and `SimdMask<N>`.
- [ADR 0003](0003-arithmetic-panics.md) gains one explicit exception when this
  ADR is accepted: integer `Simd<T, N>` `+`, `-`, `*`, and unary `-` wrap
  lane-by-lane.
- [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)
  adds `FixedArray`, `Simd`, and `SimdMask` to the reserved prelude names.
- [ADR 0048](0048-a-large-value-stays-in-memory.md) extends `by_memory` to
  any aggregate over 256 bytes or over 32 scalar elements, counted through
  nested arrays and structs.
- [ADR 0059](0059-bitwise-operators-precedence-and-shifts.md) gains two bounded
  exceptions when this ADR is accepted: integer `Simd` scalar and per-lane
  shifts mask counts modulo bit width, and `SimdMask<N>` supports `&`, `|`,
  `^`, and `~`.
- [ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md) gains C
  inline array fields inside `extern struct` via `FixedArray<T, N>` (`N > 0`).
  It rejects `FixedArray<T, N>` directly as an `extern fn` parameter or return,
  and excludes `Simd<T, N>` and `SimdMask<N>` from `extern` boundaries.
- [docs/roadmap.md](../roadmap.md) resolves the `FixedArray<T, N>` literal
  syntax open decision and marks `Arena<T>` as deferred.
- Exact compile-time `FixedArray` element-count and byte-size caps, the
  `by_memory` element cutoff, diagnostic codes, and the full method list wait
  for the Horizon 2 implementation spec.

## Reconsider when

- Real workloads show demand for `InlineVec<T, N>` (stack-allocated variable
  length up to `N`) or `Arena<T>` (generational handle storage).
- Hardware targets or workloads justify relaxing the 64-byte (512-bit) `Simd`
  width cap or adding target-feature dispatch.
- Wrapping integer `Simd` `+`, `-`, and `*` causes recurring overflow bugs in
  practice, motivating checked vector methods or diagnostics.
