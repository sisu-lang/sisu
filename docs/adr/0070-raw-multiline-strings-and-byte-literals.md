# Raw strings, multiline strings, and byte literals

Status: accepted, 2026-12-31. Builds on
[ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md),
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0007](0007-arrays-are-values.md),
[ADR 0014](0014-strings-are-utf-8-values.md),
[ADR 0033](0033-every-language-feature-has-a-generator-rule.md),
[ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md), and
[ADR 0068](0068-compile-time-evaluation-uses-const-and-mir.md).

File paths, patterns, templates, and binary constants need heavy escaping when
written as plain `"..."` strings or integer arrays.
This record adds raw strings, multiline strings, byte literals, and byte string
literals without changing UTF-8 `string` invariants or array value semantics.

## Decision

1. **Rust-style prefixes pair with Swift-style multiline dedent.**
   Following [ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md),
   raw and byte prefixes follow Rust: `r"..."`, `r#"..."#`, `b'a'`, `b"..."`,
   `br"..."`, and `br#"..."#`.
   Multiline strings use `"""..."""`, `r"""..."""`, and `r#"""..."""#`.
   They normalize `\r\n` to `\n` and strip the closing delimiter's leading
   indentation (Swift-style dedent).
   Non-raw `"""..."""` supports escapes, line-joining `\`, and single-line
   `{expr}` interpolations.
   The opening `"""` must be followed only by spaces, tabs, and a line break.
   The closing `"""` must start on its own line with only spaces and tabs
   before it.
   For `r#"""` and `br#"""` with one or more `#`, lookahead chooses multiline
   only when spaces, tabs, and a line break or EOF follow `"""`.
   Single-line raw forms such as `r#"""#` and `br#"""#` stay valid.

2. **Byte literals and byte strings use concrete types and byte-only `\xHH`.**
   A byte literal `b'a'` has concrete type `u8`.
   It works in expressions, `const` declarations, and `match` literal or range
   patterns.
   A byte string literal (`b"..."`, `br"..."`, `br#"..."#`) has type `[u8]`.
   Both accept only ASCII source characters (`E0199`).
   Non-raw byte literals accept `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'`, and
   two-digit `\xHH` escapes (`E0198`).
   Per [ADR 0014](0014-strings-are-utf-8-values.md), `\xHH` is rejected in
   `string` and `char` literals (`E0089`).
   Use `\u{...}` for Unicode scalar values.
   Multiline byte strings (`b"""..."""`, `br"""..."""`, and opening-line
   `br#"""..."""#`) are rejected with `E0200`.
   Multiline line-ending normalization would silently alter `\r\n` bytes in
   binary protocol fixtures.

3. **Forward contract: `b"..."` permanently defaults to `[u8]`.**
   A byte string literal lowers to a dedicated `ByteStr(Arc<[u8]>)` node.
   Codegen allocates a normal RC=1 `[u8]` block and copies bytes from a
   private constant global with one `llvm.memcpy`.
   `b"..."` will always default to `[u8]`, never to a future `Bytes` type.
   In Horizon 2, expected-type contexts will allow `FixedArray<u8, N>` per
   [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md).
   In Horizon 3, `const let` will freeze read-only byte-string data into
   `.rodata` via `STATIC_COUNT` per
   [ADR 0068](0068-compile-time-evaluation-uses-const-and-mir.md).

## Considered options

- **Multiline byte strings (`b"""..."""` / `br"""..."""`):** rejected.
  Normalizing `\r\n` to `\n` would silently corrupt CRLF wire bytes.
- **Allowing `\xHH` in `string` and `char` literals:** rejected.
  Lone bytes break the UTF-8 invariant of `string`
  ([ADR 0014](0014-strings-are-utf-8-values.md)).
- **Desugaring `b"..."` to an `ArrayLit` of `u8` elements:** rejected.
  That emits O(N) IR nodes and O(N) stores per literal, hurting compile speed
  on large fixtures.
- **Static immortal `[u8]` blocks now:** rejected.
  Array RC paths assume `count >= 1` today.
  Horizon 3 unifies frozen globals under `STATIC_COUNT`
  ([ADR 0068](0068-compile-time-evaluation-uses-const-and-mir.md)).
- **Multiline `{expr}` interpolations:** rejected.
  Keeping interpolations single-line preserves newline-statement rules and
  `selfhost/lexer.sisu`'s single-state interpolation model.

## Consequences

- `crates/sisuc/src/lexer/` handles raw, multiline, dedent, and byte literal
  lexing, emitting existing string tokens for raw and multiline strings.
- `crates/sisuc/src/ast.rs`, `tir.rs`, `mir/`, and `codegen/` add `Byte(u8)`
  and `ByteStr(Arc<[u8]>)` (`Byte` lowers to `tir::ExprKind::Int` with
  `Type::U8`).
- `selfhost/lexer.sisu` mirrors every new clean-path literal form and tracks
  token end positions for `--emit tokens` parity.
- Diagnostics add `E0198` to `E0201` and extend `E0089`, `E0092`, and `E0093`.
- Generator rules cover every new literal form per
  [ADR 0033](0033-every-language-feature-has-a-generator-rule.md).
- `docs/development.md` updates `--emit tokens` to note that multiline string
  tokens span multiple lines with `\r\n` normalized to `\n`.

## Reconsider when

- Binary or protocol multiline workloads need multiline byte strings with an
  explicit line-ending rule.
- Programs show a recurring need for multiline `{expr}` interpolations.
- Profiling shows runtime `b"..."` heap allocation is a bottleneck before
  Horizon 3's `STATIC_COUNT` `const let`.
