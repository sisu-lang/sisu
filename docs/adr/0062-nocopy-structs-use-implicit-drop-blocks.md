# Move-only structs use implicit `drop` blocks

Status: proposed, 2026-12-29. Builds on
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0025](0025-mir-holds-every-count.md),
[ADR 0027](0027-what-sisu-is-for.md),
[ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md),
[ADR 0046](0046-structs-replace-classes.md),
[ADR 0057](0057-move-only-structs.md),
[ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md), and
[ADR 0061](0061-closures-capture-by-copy.md).

A `NoCopy` struct can own a resource outside memory, such as a file handle or
a C pointer.
Sisu must release that resource at a predictable point on every exit path.
Manual close calls and `defer` statements are easy to miss and do not compose
when a handle lives inside another struct or array.

## Decision

1. **Contextual `drop { ... }` blocks on explicit `NoCopy` structs.**
   Any user or library `struct` that writes `: NoCopy` on its declaration can
   declare one `drop { ... }` block inside its body.
   A struct that is move-only only through a field must write `: NoCopy` to
   declare a `drop` block.
   Generic structs such as `struct Guard<T: NoCopy>: NoCopy` can declare a
   `drop` block, compiled once per monomorphized instance.
   Copyable structs, enums, interfaces, and `extend` blocks cannot declare a
   `drop` block.
   `drop` is a keyword only at item start before `{` inside a type body, so
   the lexer reserves no new keyword.
   `drop` stays a normal name for fields, methods, locals, and parameters.
   Adding `drop` to the prelude reserves the top-level name under
   [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md).
2. **Automatic cleanup and feature composition, with no `defer`.**
   Composite structs, enums, optionals, results, and arrays that hold a value
   needing drop run inner `drop` blocks automatically.
   Sisu has no `defer` keyword.
   Closures cannot capture move-only values
   ([ADR 0061](0061-closures-capture-by-copy.md)), while a closure's own
   locals drop when the closure returns.
   `any` values reject move-only types
   ([ADR 0057](0057-move-only-structs.md)).
   `for x in xs` reads elements without moving them.
   `for x in move it` consumes a move-only iterator, which drops on loop exit.
   `for x in move xs` on an array stays an error (`E0185`); use
   `while let x = xs.pop()`.
3. **Separate `needs_drop` tracking, stack drop flags, and drop order in `mir`.**
   A type needs drop when it declares a `drop` block or transitively holds a
   type that does, whether or not it is reference-counted (`counted`).
   Separating `needs_drop` from `counted` lets uncounted structs such as
   `File { fd: i32 }` run `drop` without fake retains.
   `mir` lowering (`mir/lower.rs`), ownership (`mir/ownership.rs`), drops
   (`mir/drops.rs`), and codegen must track `needs_drop` values
   ([ADR 0025](0025-mir-holds-every-count.md)).
   `mir/ownership.rs` must not turn the last read of a `needs_drop` local into
   an early move.
   A value moved on only some paths drops at scope end only on paths that still
   own it.
   Explicit stack drop flags (`bool` slots in `mir`), not zeroed bytes, decide
   that for conditionally moved locals, partially moved composite fields, and
   zero-sized guards.
   Drop order follows these rules:
   - Named `needs_drop` locals stay live until explicit `move`, overwrite, or
     lexical scope end, where they drop in reverse declaration order.
   - `return`, `break`, and `fail` evaluate their value expression before they
     drop locals.
   - A scope exit, normal or early, drops only the scopes that it leaves: live
     temporaries, then locals, then (when the function ends) `move`
     parameters, each newest first.
   - Temporaries of a block or function tail expression drop before enclosing
     locals.
   - On assignment, the right side evaluates first.
     Then the old value moves out, the new value stores into the place, and
     the old value drops.
     Storing the new value before dropping the old one avoids double drops if
     a Horizon 2 `drop` raises a first panic
     ([ADR 0063](0063-colorless-structured-concurrency-and-task-unwinding.md)).
   - Temporaries of an `if` or `while` condition drop before the body runs.
   - In `match`, `if let`, and `while let`, bound owned parts of the scrutinee
     move into pattern bindings, which drop as arm locals.
     Read bindings borrow the scrutinee until the arm or body ends.
     Unbound owned parts and other scrutinee temporaries drop before the arm
     runs.
   - In `let ... else`, bound names are locals of the enclosing block, and read
     bindings hold their root until that block ends
     ([ADR 0057](0057-move-only-structs.md)).
   - Any other temporary drops at the end of its enclosing statement, newest
     first.
   - Array `[T]` elements drop in forward index order (`0..len`).
   - `let _ = e` on a freshly produced `needs_drop` value (a constructor, call,
     `pop()`, or generic `<T: NoCopy>` return) drops it at once and warns.
     `let _ = move x` drops `x` at once without that warning.
   - Copyable types keep early last-use drops.
4. **Infallible `drop` body with restricted mutable `self` access.**
   Inside `drop { ... }`, `self` allows reading fields, writing fields, and
   calling `self` or `mut self` methods.
   Direct `self = ...`, `move self`, and passing `mut self` as a call argument
   are compile errors inside `drop { ... }`.
   A `mut self` method called from `drop` can still overwrite or `exchange`
   `self`.
   Any value taken out drops normally (which can recurse), and any value left
   in `self` gets only field drops.
   The block returns `unit`.
   Bare `return` exits the block early and still drops every field.
   `?`, `fail`, and value returns are compile errors.
   After `drop { ... }` finishes, the compiler drops every field of `self` in
   declared order.
5. **No field moves out of `drop` structs; memory safety via single ownership.**
   Moving a field out of a struct that declares a `drop` block is a compile
   error everywhere, including inside methods and `drop`.
   Moving the whole struct stays allowed outside `drop` (for example
   `let mut s = move self` or `Holder(f: move self)`), and the new owner runs
   `drop`.
   Composite structs without their own `drop` block still allow partial field
   moves and drop each remaining field through drop flags.
   Single ownership (`NoCopy`) prevents dangling references without a run-time
   escape panic.
   When accepted, this retires the class drop-escape panic example in
   [ADR 0040](0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md).
6. **Explicit early release through prelude `drop(move x)`.**
   A `drop` block is not a method and cannot be called as `x.drop()`.
   The prelude provides `fn drop<T: NoCopy>(move _x: T) {}` so callers end any
   move-only value early with `drop(move x)`.
   Matching [ADR 0057](0057-move-only-structs.md), `drop(x)` also accepts a
   copyable value without `move`.
   Although `let _ = move x` drops at once, `drop(move x)` states the intent
   directly and avoids a discard binding, justifying its prelude slot under
   [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md).
   Because `move self` is immutable in Sisu, a fallible consuming method such
   as `close(move self)` rebinds `let mut s = move self`.
   It then marks the handle closed with a sentinel or `Option` field that
   `drop` checks.

```sisu
struct File: NoCopy {
    fd: i32

    fn close(move self) -> unit | IoError {
        let mut s = move self
        if s.fd >= 0 {
            let fd = s.fd
            s.fd = -1
            close_fd(fd)?
        }
    }

    drop {
        if self.fd >= 0 {
            close_fd_best_effort(self.fd)
        }
    }
}
```

7. **Deep drops and panics.**
   `needs_drop` structs and enums join
   [ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md) depth counting in
   their drop helpers.
   Below the depth limit, a recursive `needs_drop` struct or enum drops its
   fields or payloads in declared order by recursion.
   It does not use the `walk` and `drain` LIFO pending list.
   Past the depth limit, it defers its boxes to the
   [ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md) queue.
   The Horizon 1 spec recalibrates the depth budget to cover user `drop`
   frames.
   Past the depth limit inside a `drop` block, a nested drop can defer onto the
   queue until the outermost drop drains it
   ([ADR 0038](0038-deep-drops-defer-past-a-depth-limit.md)).
   In Horizon 1, a panic (including inside a `drop` block) exits the process at
   once and skips `drop` blocks.
   Horizon 2 aims for task-isolated panic unwinding that runs `drop` blocks,
   with a second panic inside `drop` aborting the process.
   Unwinding needs its own Horizon 2 design for `mir` unwind edges and
   `mir/drops.rs` `abort_skips`.
   It must also resolve [ADR 0046](0046-structs-replace-classes.md)'s open
   question on a panic while a `mut` field is taken.

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Resource cleanup runs once at a lexical point that a reader can see.
  Because `NoCopy` forbids copies, copy elision never changes how many times a
  `drop` block runs.
  Explicit stack drop flags keep valid zero-valued handles such as
  `File(fd: 0)` and zero-sized guards sound.
  Forbidding `extend` from adding `drop` keeps cleanup rules visible at the
  struct declaration.
- **Simplicity.**
  Keeping `drop` as a contextual block avoids a special-cased `Drop` interface
  that cannot be called, extended, or boxed as `any Drop`.
  Skipping `discard self` and `forget` keeps the ownership checker small and
  matches [ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md).
- **Cost to values above performance.**
  A handle type with both `drop` and a fallible `close(move self)` checks a
  sentinel or optional field in `drop`.
  For C pointers, the Horizon 2 C FFI spec can give `CPtr<T>?` a null niche.
  A wrapper with a non-sentinel `NoCopy` field that exposes
  `into_inner(move self) -> T` must store that field as `T?`.
  Its methods then unwrap that optional and extract it via `exchange`.

## Prior art

- **Rust `Drop`, `E0040`, `E0509`, and `std::mem::drop`.**
  Rust forbids direct `x.drop()` calls (`E0040`) and partial moves out of
  `Drop` structs (`E0509`), and uses a free function `drop(x)` for early
  release.
  Sisu follows those rules without exposing `Drop` as a trait or `mem::forget`.
- **Swift `~Copyable` `deinit` (SE-0390).**
  Swift attaches `deinit` directly to noncopyable structs and enums rather than
  a protocol, and adds `discard self` for consuming methods.
  Sisu adopts the direct block syntax on structs and defers `discard self`.
- **Go and Zig `defer`.**
  Call-site `defer` works for local scopes but does not clean up handles stored
  in structs, arrays, or returned values.

## Considered options

- **A `Drop` interface (`struct File: NoCopy & Drop`).**
  Rejected.
  It creates a non-standard interface that cannot be `any Drop`, cannot be
  called as `x.drop()`, cannot live in `extend`, and cannot cover copyable
  types.
- **`discard self` inside `move self` methods.**
  Rejected for now.
  It adds a new statement and extra partial-field rules in the move checker.
  It can be added later without breaking code if `into_inner` wrappers hit real
  friction.
- **Call-site `defer` instead of `drop` blocks.**
  Rejected by [ADR 0027](0027-what-sisu-is-for.md).
  Callers can forget `defer`, and it does not compose across composite types.
- **`drop` blocks on copyable structs.**
  Rejected.
  Copies would run `drop` on the same resource twice, and copy elision would
  change observable program behavior.
- **Allowing direct `x.drop()` calls.**
  Rejected.
  A non-consuming call would leave `x` alive and run `drop` twice; prelude
  `drop(move x)` works on every type and shows `move` for move-only values.

## Consequences

- Horizon 1 resource cleanup lands right after Milestone 12.
  It adds `needs_drop` tracking, stack drop flags, `mir/ownership.rs`
  scope-end preservation, and ADR 0038 depth counting.
- When built, adding `drop<T: NoCopy>` to the prelude amends
  [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md),
  and `GLOSSARY.md` adds "Drop block".
- When accepted, this ADR retires the class drop-escape panic example in
  [ADR 0040](0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md).
- C FFI wrappers ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md))
  and Horizon 2 OS handles (`File`, sockets, processes) use `NoCopy` structs
  with `drop` blocks.
- Horizon 2 concurrency must design `mir` unwind edges, `abort_skips` scoping,
  and taken `mut` field recovery before enabling unwinding into `drop` blocks.
- A `drop` block cannot return errors from fallible cleanup such as
  `File.close()`.
  A later `MustConsume` marker interface in `lang.sisu` (`docs/register.md`,
  decided 2026-12-31) implies `NoCopy` on a `drop` struct without inheriting
  from `NoCopy`.
  It makes every implicit normal-path `drop` a compile error, while `?`, `fail`,
  and panic or cancellation unwinding still run `drop`.
- Exact diagnostic codes and wording for the `let _ = <new NoCopy>` warning
  wait for the Horizon 1 implementation spec.

## Reconsider when

- The `MustConsume` marker interface lands (decided 2026-12-31,
  `docs/register.md`), which adds `discard self` inside `move self` methods.
  `discard self` ends `self` at that statement on every later path, suppressing
  `Self`'s `drop` block while dropping remaining fields (any `MustConsume` field
  must be consumed first).
  The Horizon 2 ADR will also review decisions 5 and 6 for field moves before
  `discard self` and `let mut s = move self`.
- Wrappers exposing `into_inner(move self) -> T` over non-sentinel `NoCopy`
  fields, or `std` and C FFI handles, hit measurable cost or `Option`
  unwrapping friction that justifies adding `discard self`.
- A move-only wrapper needs a `drop` block on an `enum` directly instead of on
  a payload struct.
