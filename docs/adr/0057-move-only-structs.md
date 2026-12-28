# Move-only structs use `NoCopy` and explicit `move`

Status: accepted, 2026-12-27. Builds on
[ADR 0046](0046-structs-replace-classes.md),
[ADR 0029](0029-parameters-are-borrowed-unless-consumed.md) and
[ADR 0041](0041-special-cases-are-attributes-not-compiler-name-lists.md).

A struct that owns a unique resource cannot be copied. Sisu marks that struct
with `NoCopy` and requires `move` to hand its value over. The checker tracks
empty paths without lifetimes, references or a borrow checker.

## Decision

1. **`NoCopy` marks non-copyable types and non-copying bounds.** On a struct,
   `struct File: NoCopy` means `File` has no copy. A struct or enum that holds
   a move-only value becomes move-only too. In a generic bound, `T: NoCopy`
   means the code does not copy `T`. Every type meets `NoCopy`, copyable or
   not. A plain `<T>` still requires a copyable type.
2. **`NoCopy` lives in `lang.sisu`.** It has no methods. It is valid only on a
   struct declaration and in a bound on a function, method, struct, enum or
   `extend`. Other positions, such as `enum E: NoCopy` or `any NoCopy`, are
   `E0190`.
3. **`move` marks ownership transfer on both sides.** A function or method
   declares `move x: T` or `move self`. A caller passes `move x` for a place,
   or a temporary with no mark. A `move self` call takes its receiver with no
   mark at the call site. A `let`, store, branch, `break`, `??` or scrutinee
   also uses `move` for a place. Only a function tail or `return` accepts a
   bare local or `move` parameter.
4. **A read binding reads without owning.** Names bound by `for`, `if let`,
   `while let`, `let ... else` or `match` on a place read that place. They
   hold the root path until the block ends. A move, write or take that
   overlaps a held read is `E0188`. Moving a read binding is `E0185`.
5. **The checker tracks empty paths linearly.** `crates/sisuc/src/check/moves.rs`
   tracks moved locals and field paths with an undo trail and loop summaries.
   A use after move is `E0184`. A missing `move` on an owned place is `E0183`.
   A `mut` parameter that can exit empty is `E0186`. A move-only value is never
   consumed by ADR 0029 inference.
6. **Evaluation finishes reads before a take.** Arguments to a call run before
   a `mut` argument or `move self` receiver leaves its place. This avoids a
   use-after-take when another argument reads the same root.
7. **Library opt-ins stay narrow.** `Option<T>`, `Result<T: NoCopy, E: NoCopy>`,
   and `exchange<T: NoCopy>(mut place: T, move with: T) -> T` accept move-only
   values. `[T]` provides `pop()` and `is_empty()` for move-only elements.
   Generated `Display` and `Eq` do not apply to a `<T: NoCopy>` body without
   their bounds.

## Why

- **Visibility matches [ADR 0006](0006-values-correctness-simplicity-readability-performance.md).**
  Writing `move` on both sides makes ownership transfer visible at the call.
- **No borrow checker or lifetimes.** Plain parameters and read bindings stay
  valid only for their call or block. No value can store or return a borrow.
- **Backward compatibility for generics.** Plain `<T>` keeps working for every
  existing generic function that copies values. Only code that opts into
  `T: NoCopy` accepts move-only types.
- **Safe resource cleanup.** Move-only values have one owner, so `drop` blocks
  can run deterministically without shared counts.

## Prior art

Checked against primary sources on 2026-12-27.

- **Rust two-phase borrows**
  ([RFC 2025](https://github.com/rust-lang/rfcs/blob/master/text/2025-nested-method-calls.md),
  [`rustc-dev-guide`](https://rustc-dev-guide.rust-lang.org/borrow_check/two_phase_borrows.html)).
  Rust splits a mutable borrow into a reservation phase and an activation
  phase. Reads are allowed during reservation, such as `vec.push(vec.len())`.
  Sisu gets the same benefit by evaluating arguments before moving or taking a
  place receiver.
- **Swift `~Copyable` generics**
  ([SE-0427](https://github.com/swiftlang/swift-evolution/blob/main/proposals/0427-noncopyable-generics.md)).
  Swift makes `Copyable` the default and uses `~Copyable` to opt out of it.
  A generic parameter `<T: ~Copyable>` accepts both copyable and noncopyable
  types. Sisu's `NoCopy` uses this exact opt-out shape.
- **Mojo `Movable`**
  ([Mojo manual](https://docs.modular.com/mojo/manual/lifecycle/life)).
  Mojo uses `__init__(out self, *, deinit move: Self)` and
  `__init__(out self, *, copy: Self)` (formerly `__moveinit__` and
  `__copyinit__`) for structs whose fields support them.
  Transfer uses the postfix `^` operator. A struct without a copy initializer
  is move-only. Sisu chooses prefix `move` on both sides and one `NoCopy` mark
  instead of lifecycle methods.

## Considered options

- **Implicit last-use move without `move`.** Rejected. Readers could not tell
  when a call consumes a resource or merely reads it.
- **`move` only on the declaration, not the call.** Rejected. A call site
  `f(x)` would hide that `x` becomes empty after the line.
- **Make `<T>` non-copying by default.** Rejected. Existing generic code
  assumes `T` can be copied unless bounded otherwise.
- **General lifetimes and stored borrows (Rust).** Rejected by
  [ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md) and
  [ADR 0046](0046-structs-replace-classes.md).

## Consequences

- `NoCopy` and `move` close the move-only items listed under "Still open" in
  [ADR 0046](0046-structs-replace-classes.md).
- `check/moves.rs` enforces ownership before MIR lowering.
- Mixed literal and dynamic index overlaps in one call stay a recorded
  exception (`E0188`) in `check/moves.rs`.
- `any` values still reject move-only types; a move-only value can cross an
  `any` call as a plain, `mut` or `move` parameter.

## Reconsider when

- Programs frequently need move-only values stored inside closures, `any`
  values or slices.
- A move-only container needs a general borrow or stored reference to be
  written cleanly without index handles.
