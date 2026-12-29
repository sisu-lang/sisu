# C FFI uses `import unsafe` and exact per-call `unsafe`

Status: proposed, 2026-12-28. Builds on
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0009](0009-runtime-owns-io.md),
[ADR 0027](0027-what-sisu-is-for.md),
[ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md),
[ADR 0043](0043-mut-parameters-copy-in-and-out.md),
[ADR 0055](0055-attributes.md), and
[ADR 0057](0057-move-only-structs.md).

The runtime owns basic operating system I/O ([ADR 0009](0009-runtime-owns-io.md)).
That approach does not scale to TLS, SQLite, graphics, audio, or full OS APIs
([ADR 0027](0027-what-sisu-is-for.md)).
When Sisu adds a C foreign function interface (FFI), it must preserve local
verifiability for human and agent reviewers
([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).

## Decision

1. **Module-level opt-in with `import unsafe`.**
   A file cannot declare `extern fn`, declare `unsafe fn`, make an `unsafe`
   call, or use FFI pointer types without `import unsafe`.
   One search across a repository lists every module that crosses the safety
   boundary.
   Milestone 11's module parser reserves `import unsafe`.
2. **Exact per-call `unsafe`, with no `unsafe` blocks.**
   Sisu has no `unsafe { ... }` blocks.
   Every call to an `extern fn` or `unsafe fn` writes `unsafe` directly at that
   call, even inside an `unsafe fn` body.
   Writing `unsafe` before a safe call is a compile error.
   `main` cannot be `unsafe`.
3. **Typed opaque pointers (`CPtr<T>`).**
   An incomplete C type lives behind a typed opaque pointer, such as
   `CPtr<Sqlite3>` or `CPtr<SslCtx>`.
   Sisu code cannot build an opaque C type by value, dereference `CPtr<T>`, or
   do pointer arithmetic.
   Typed handles stop callers from mixing unrelated C pointers at compile time.
4. **Explicit C-layout structs (`extern struct`).**
   Regular Sisu structs keep unspecified field order for compact layout.
   A value struct that crosses the C ABI uses `extern struct`, which lays out
   fields in declared C order.
   This uses declaration syntax, not an attribute, so
   [ADR 0055](0055-attributes.md) holds: attributes never change type layout.
5. **Narrow value and buffer boundary.**
   An `extern fn` takes no `mut` parameters
   ([ADR 0043](0043-mut-parameters-copy-in-and-out.md)) and no C variadics in
   the first version.
   Sisu does not expose `bitcast`, `forget`, or raw pointers into Sisu
   reference-counted values.
   Text and byte slices cross through narrow, call-scoped marshalling helpers
   (`CStr` or pointer plus length) that cannot escape the call.
   Platform C width types, such as `CSize`, belong to this FFI boundary.
6. **Safe wrappers use private bindings and `NoCopy` structs.**
   A binding module keeps raw `extern fn` items private and exports `pub`
   move-only wrapper structs ([ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md),
   [ADR 0057](0057-move-only-structs.md)) whose `drop` block releases the C
   handle.

```sisu
import unsafe

extern "C" fn sqlite3_close(db: CPtr<Sqlite3>) -> i32

pub struct Db: NoCopy {
    raw: CPtr<Sqlite3>

    // Milestone 12 drop block releases `self.raw` via `unsafe sqlite3_close(self.raw)`.
}
```

7. **Standalone C header binding generator.**
   `sisu` does not embed a C preprocessor or header parser.
   A separate generator tool reads C headers and writes plain `.sisu` binding
   files that teams commit and review in Git.
8. **Explicit callback thread boundary.**
   Outward calls from Sisu to C, and synchronous callbacks on the calling Sisu
   task's thread, fit non-atomic reference counts
   ([ADR 0005](0005-reference-counting.md),
   [ADR 0010](0010-tasks-share-no-objects.md)).
   Callbacks from foreign C-created threads are rejected until a separate ADR
   defines exports, library builds without `main`, and a thread-safety rule for
   non-atomic counts.

## Why

- **Verifiability ranks second ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Module-level `import unsafe` and per-call `unsafe` prevent a coding agent from
  wrapping a long function in an `unsafe` block and hiding extra raw calls.
  This matches Sisu's rule that `mut` and `move` show at each call site.
- **Correctness stays protected.**
  Typed `CPtr<T>` prevents swapped C handles, and omitting raw pointers into
  Sisu objects protects copy-on-write blocks and reference counts from dangling
  C pointers.
- **The compiler stays small and deterministic.**
  Keeping C header parsing out of `sisu` avoids platform `#ifdef` fragility
  inside the compiler and keeps builds fast.
- **Cost to values above performance.**
  Callers write one `unsafe` word per raw call inside binding modules, and teams
  run a standalone generator when C headers change.
  Both costs stay confined to binding modules and buy local verifiability.

## Prior art

- **Hermit (`LANGUAGE.md`).**
  Hermit uses module-level `import unsafe` and exact per-call `unsafe`,
  required even inside `unsafe fn` and rejected on safe calls.
  It also pairs opaque C types with typed pointers and C header inspection
  (`hc --inspect-c`).
  Sisu drops Hermit's inline C header parser and its `bitcast`, `forget`, and
  `Ptr.of` primitives.
- **Rust RFC 2585 (`unsafe_op_in_unsafe_fn`).**
  Rust later warned against treating an `unsafe fn` body as an implicit unsafe
  block because reviewers could not see which inner calls were unsafe.
- **Committed generated bindings (`rust-bindgen`, `go generate`).**
  Generating checked-in source files keeps C parsing out of the compiler and
  lets code review inspect the exact FFI surface.

## Considered options

- **`unsafe { ... }` blocks (Rust).**
  Rejected.
  A block can grow over time and hide extra unsafe calls from reviewers.
- **One untyped `CPtr` for every C pointer.**
  Rejected.
  Typed `CPtr<T>` catches mixed handles at compile time at minimal complexity
  cost.
- **`@repr(C)` attribute on a regular `struct`.**
  Rejected.
  [ADR 0055](0055-attributes.md) forbids attributes from changing a type's
  layout.
- **Inline `import C "<header.h>"` inside `sisu` (Zig, Hermit).**
  Rejected.
  Embedding a C preprocessor and header parser complicates `sisu` across Linux
  and macOS SDK headers and hides the generated surface from pull requests.
- **Exposing `Ptr.of`, `bitcast`, and `forget` in `import unsafe`.**
  Rejected.
  Sisu does not implement its own allocator or `Vec` in user code, and raw
  pointers into reference-counted values risk use-after-free on copy-on-write.

## Consequences

- Milestone 11's module parser reserves `import unsafe`.
- [ADR 0009](0009-runtime-owns-io.md) stays unchanged: basic I/O remains in
  `sisu-runtime`, while C FFI serves external libraries.
- [ADR 0055](0055-attributes.md) stays unchanged: C struct layout uses
  `extern struct`, not an attribute.
- [docs/roadmap.md](../roadmap.md) points its C FFI stretch goal here.
- Exact spelling of C ABI width types, marshalling helpers, and `sisu-bindgen`
  flags waits for the C FFI implementation spec.

## Reconsider when

- Maintaining committed bindings from `sisu-bindgen` becomes a measured burden
  across platforms that only inline header import can solve.
- A target domain in [ADR 0027](0027-what-sisu-is-for.md) needs callbacks from
  foreign C threads or library builds without `main`, which triggers a separate
  exports ADR.
- A C library wrapper requires low-level pointer operations that call-scoped
  marshalling helpers cannot express without measurable copy overhead.
