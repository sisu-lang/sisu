# Bitwise operators sit above comparisons and require parentheses beside arithmetic

Status: accepted, 2026-12-28. Builds on
[ADR 0056](0056-number-types-convert-only-when-written.md).

Sisu needs bitwise operators for hash tables, flags, checksums, and binary
formats across all eight integer widths. These rules settle precedence, shift
amounts, overflow, and operator meanings so code stays clear and unambiguous.

## Decision

1. **Bitwise operators sit above comparisons.** `x & 1 == 0` parses as
   `(x & 1) == 0`. `a | b < c` parses as `(a | b) < c`.
2. **Ambiguous mixes require parentheses.** Binary bitwise operators require
   parentheses beside `*`, `/`, `%`, `+`, `-`, and `??`. Two different binary
   bitwise operators, two shifts, or a binary bitwise operator between two
   comparisons require parentheses too. Unary `~` binds before binary
   operators, and a chain of one of `&`, `|`, or `^` needs no parentheses.
3. **Shift and rotate amounts are `i64`.** Every integer width takes an `i64`
   amount for `<<`, `>>`, `shift_right_zero`, `rotate_left`, and
   `rotate_right`. Valid shift amounts run from `0` to bit width minus 1.
   This matches the `i64` rule for indices and lengths in
   [ADR 0056](0056-number-types-convert-only-when-written.md).
4. **`<<` drops bits above the bit width.** Left shift never fails with an
   overflow panic.
5. **`>>` depends on signedness.** On signed types, `>>` copies the sign bit.
   On unsigned types, `>>` fills zeros from the top. Signed types also provide
   `shift_right_zero(n)` for zero-fill shifts.
6. **`^` is exclusive or, and `~` is bitwise NOT.** `!` stays `bool` only.
   `&`, `|`, and `^` apply to integer types only.
7. **Rotations never panic.** `rotate_left` and `rotate_right` take the amount
   modulo the bit width using Euclidean modulo. Negative amounts and
   `i64.min` stay defined and never overflow.

## Considered options

- **C precedence (`&` below `==`):** rejected. `x & 1 == 0` reads as
  `(x & 1) == 0`, not `x & (1 == 0)`.
- **Rust precedence without required parentheses:** rejected. Expressions such
  as `a + b << 2` hide their grouping from the reader.
- **`!` on integers:** rejected. One symbol should not mean logical NOT on
  `bool` and bitwise NOT on integers.
- **Panicking `<<` on lost bits:** rejected. Masks, flags, and hashes shift
  bits out of range during normal work.
- **Clamping or masking out-of-range shifts silently:** rejected. Clamping,
  masking, or Swift smart shifts hide negative or oversized shift amounts
  that are usually bugs.
- **A `>>>` token:** rejected. It adds another token that collides with closing
  generic angle brackets.
- **Bit-pattern literals:** rejected. [ADR 0056](0056-number-types-convert-only-when-written.md)
  covers unsigned constants with `u64` and bit reinterpretation with
  `T(wrapping: x)`.

## Consequences

- Parenthesis rules can loosen later without breaking existing programs.
- Shift-range panics can loosen later without breaking existing programs.
- Known shift amounts out of range fail at compile time. Dynamic ones panic at
  run time with exit code 101.
- Bitwise operator interfaces and a generic `Integer` interface wait for
  Milestone 10.
- `selfhost/lexer.sisu` mirrors the new tokens and `>>` handling alongside the
  compiler lexer.

## Reconsider when

- Milestone 10 adds operator interfaces that enable bitwise operations on
  newtypes.
- Real programs show frequent friction from required parentheses around
  bitwise operators.
- Real programs show heavy boilerplate from `i64` shift and rotate amounts on
  narrow integer types.
