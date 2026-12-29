# Closures capture by copy

Status: accepted, 2026-12-29. Builds on
[ADR 0007](0007-arrays-are-values.md),
[ADR 0029](0029-parameters-are-borrowed-unless-consumed.md),
[ADR 0043](0043-mut-parameters-copy-in-and-out.md),
[ADR 0046](0046-structs-replace-classes.md) and
[ADR 0057](0057-move-only-structs.md).

A closure reads names from the function around it. In Sisu, every capture is
a copy made when the program creates the closure. This keeps state changes
visible and avoids hidden shared cells.

## Decision

1. **Closures capture by copy.** A closure copies each outer local, parameter
   and `self` that its body reads when the closure is created. Later writes
   to the outer binding do not change the captured copy.
2. **`mut` parameters and `mut self` capture by copy.** Inside a `mut self`
   method or a function with `mut` parameters, a closure copies their values
   at creation. Later writes to them do not change the copy.
3. **A closure cannot change a capture.** Assigning or compound-assigning a
   capture reports `AssignToCapture`. Writing a field or element, calling a
   `mut self` method or `push`, or passing a capture as `mut` also reports
   `AssignToCapture`. There is no autofix.
4. **State passes through `mut` parameters or return values.** To update caller
   state, pass it as a `mut` parameter to the closure. Otherwise, return the
   new value from the closure.
5. **A closure cannot move a capture.** Applying `move` to a capture reports
   `CannotMove` for every type, copyable or move-only. A closure keeps its
   captured values for the next call.
6. **Move-only captures are forbidden.** Capturing a move-only value reports
   `MoveOnlyNeedsCopy`. The checker runs this check after write-back. An open
   local that later settles to a move-only type is still caught.
7. **There is no `Fn`, `FnMut` or `FnOnce` split.** Sisu has one function type
   shape, `(T1, T2) -> R`. Reference counting keeps copied captures alive for
   each call of the closure.
8. **Jumps stay inside the closure.** `return` leaves the closure and checks
   against its return type. When Milestone 12 lands, `fail` and `?` also act on
   the closure's return type. `break` and `continue` cannot cross a closure
   boundary. With no loop inside the closure, they report `JumpOutsideLoop`.
   When a loop encloses the closure, a note explains that the closure body is
   outside that loop.
9. **There is no capture list syntax.** Sisu has no `[mut name]` and no
   `[weak x]` capture list.

## Why

- **No hidden shared state.** With [ADR 0046](0046-structs-replace-classes.md),
  the variable decides what can change. A `let mut` local cannot change
  through a closure that another call holds.
- **Simple function types.** One function type shape avoids trait bounds such
  as `Fn`, `FnMut` and `FnOnce` on higher-order functions.
- **Clear control flow.** Local `return` and bounded `break` and `continue`
  work the same way whether a closure escapes or not.

## Considered options

- **`[mut name]` cell captures.** Rejected by
  [ADR 0046](0046-structs-replace-classes.md). A shared mutable capture cell is
  a hidden class. Use a `mut` parameter or return the new value instead.
- **`[weak x]` captures.** Rejected by
  [ADR 0046](0046-structs-replace-classes.md). Sisu has no classes and no
  `weak` references, so capture cycles cannot form.
- **Implicit shared mutable captures (Swift, Kotlin).** Rejected. Sharing a
  `let mut` local across a closure creates hidden shared mutation.
- **`Fn`, `FnMut` and `FnOnce` split (Rust).** Rejected. Rust needs that split
  for borrowed environments and single-use moves. Reference counting and
  disallowing moves of captures remove that need in Sisu.
- **Non-local `return` (Kotlin).** Rejected. Returning from the enclosing
  function works only for non-escaping closures and gives `return` two
  meanings.

## Consequences

- `AssignToCapture` and the closure forms of `CannotMove`,
  `MoveOnlyNeedsCopy` and `JumpOutsideLoop` are enforced by the checker.
- Numeric diagnostic codes are assigned when the checker lands.
- [ADR 0011](0011-let-mut-marks-what-can-change.md): a closure inside a
  `mut self` method captures `self` by copy.
- [ADR 0012](0012-methods-borrow-self.md): a closure cannot mutate a captured
  `let mut` local, so its note about that no longer holds.
- [ADR 0029](0029-parameters-are-borrowed-unless-consumed.md): indirect calls
  use fixed ownership rules, with plain move-only parameters borrowed.
- [ADR 0043](0043-mut-parameters-copy-in-and-out.md): `[mut name]` capture
  notes are removed; a closure copies a `mut` parameter at creation.

## Reconsider when

- Real programs frequently need a closure to own and consume a move-only
  value across a single call.
- Passing state as a `mut` parameter or return value proves too indirect for
  common callback APIs.
