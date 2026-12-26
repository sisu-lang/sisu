# Number types convert only when written

Status: accepted, 2026-12-26. Amends [ADR 0003](0003-arithmetic-panics.md),
[ADR 0017](0017-floats-follow-ieee-754.md),
[ADR 0052](0052-a-join-takes-the-type-of-one-of-its-members.md), and
[ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md). Supersedes three
consequences of
[ADR 0018](0018-a-conversion-that-can-fail-returns-an-optional.md).

Sisu needs every C integer width and `f32` for binary formats, hashing, memory
tuning, and a later C FFI. Every conversion between number types stays written
at the call site, so no value changes type or loses range silently.

## Decision

- **Ten built-in number types.** Sisu has `i8`, `i16`, `i32`, `i64`, `u8`,
  `u16`, `u32`, `u64`, `f32`, and `f64`. `i64` is the default integer type.
  `f64` is the default float type. There is no size type yet because every
  target today is 64-bit.
- **Explicit direct conversions.** Every pair of number types converts directly
  with `T(x)`. ADR 0018's "through `i64`" rule ends for number types. A
  conversion returns plain `To` when it is exact or rounds into a float,
  including `f64` to `f32`. It returns `To?` for any other integer conversion
  and for float-to-integer conversions. `char` converts only with `i64`.
- **Wrapping conversions.** `T(wrapping: x)` converts between integer types by
  keeping the low bits of `x` with no failure and no panic. It returns plain
  `T` and works in constants. Its argument has no expected type, so a literal
  argument is `i64`.
- **Typed literal arguments (Swift SE-0213).** A literal argument of a plain
  conversion to a number type takes the target type and returns plain `T`. For
  example, `u32(5)`, `i8(-128)`, and `f32(0.1)` return plain `u32`, `i8`, and
  `f32`. Parentheses around the whole literal keep this rule, as in
  `i8((-128))`. Parentheses only around the digits after `-` do not, so
  `i8(-(128))` returns `i8?`. A float literal never becomes an integer, so
  `i64(2.5)` stays `i64?`. This rule does not apply to wrapping conversions
  or `char(...)`. A literal argument that takes the target type is not E0054.

## Considered options

- **Rust's `as`:** rejected. It wraps integers or saturates floats silently,
  which hides bugs and breaks ADR 0018's explicit-failure rule.
- **Automatic widening:** rejected. Implicit conversions make join rules and
  overload-free dispatch harder to read. Widening can be added later without
  breaking programs, while removing it would break them.
- **Per-target methods (`to_u32`):** rejected. They add a second spelling
  beside `T(x)` and break ADR 0018's single conversion form.

## Consequences

- Every pair of number types converts directly with `T(x)`. Number types no
  longer route conversions through `i64`.
- Conversion legality in `const` depends only on the static return type. Any
  conversion returning plain `T` is allowed, including SE-0213 literal
  arguments and wrapping conversions. Any conversion returning `T?` is E0100,
  even when the operand is a constant that fits.
- Inference adds open `Kind::Float`, which settles to `f32` or `f64` from
  joins or later uses and defaults to `f64`. Unifying open `Kind::Int` with
  open `Kind::Float` narrows to open `Kind::Float`. Closed `Kind::Integer`
  never unifies with `Kind::Float`.
- Indices, `len()`, range bounds, slice bounds, and `[v; n]` counts stay `i64`.
  Other integer widths report E0032 there.

## Reconsider when

- A 32-bit target arrives and needs a size type.
- Programs show real demand for `i128`, `u128`, or `f16`.
- Milestone 10 lands operator interfaces, enabling an `Integer` interface over
  integer widths.
- Programs accumulate heavy `i64(...)` boilerplate at indices, lengths, or
  ranges.
