# A type comes from the uses in its body

Status: accepted, 2026-11-25.

Before this decision, a `let` without a type fixed the type of its binding at
the `let`. An integer literal became `i64`. `None`, `[]` and an undecided type
parameter of a generic call reported E0050 at the `let`. Later lines in the
same body did not count. This decision amends
[ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md),
which said that type arguments come from the arguments and from the expected
type only.

## Decision

- **A `let` without a type keeps its inference variables open.** Each later
  value whose type holds one of those variables settles them by the expected
  type that its context gives it:
  - A required type with no open inference variable unifies the local's
    variables with that type.
  - A join member, or a required type that holds an open inference variable,
    joins with the other members.
  - A context with no expected type (such as `print`, interpolation or
    `let y = x`) settles nothing. `let y = x` shares the variables between both
    bindings.
  - A poisoned context settles nothing and reports nothing.
- **Five positions apply their own rule before the expected type:**
  - **A write** (`x = v`, `v[0] = e`, `v.push(e)`, `x += e`) unifies the
    written value with the place's open variable and wraps as a typed place
    does. Compound assignment (`+=`) joins its two sides as in stage 1.
  - **The scrutinee of a pattern** (`match`, `if let`, `while let`,
    `let ... else`) settles its open type from the patterns that match it. An
    integer literal or range pattern settles an `Int` to `i64`. A bare variant
    needs the enum type at once (E0050). A binding pattern or `_` settles
    nothing.
  - **A `mut` argument** unifies its place with the parameter's type, with no
    conversion.
  - **A receiver** closes after the method lookup. Operations that need only
    the kind (`len`, `push`, `?.`, fields, indexing, `for` iteration and
    methods of an `extend<T>` generic over the open part) settle nothing. Any
    other method settles an open `Int` to `i64` and reports E0050 on an open
    `Any`.
  - **A conversion to `any I`** settles an open `Int` to `i64` and reports
    E0050 on an open `Any`, because boxing needs the concrete type.
- **A held `Int` closes where its own join applies its expectation (rule J).**
  At the end of an expression under any expectation other than join member,
  each open `Int` held by a local closes. The end of a `let` without a type
  closes it too. A `break` value closes with its loop's join, not at the
  statement around `break`. After an `Int` closes, a later use can settle it
  only to an integer type (`i64` or `u8`), never to `f64`. So a later use never
  turns an integer division into a float division.
- **`??` is a join and no longer closes its left side.** `None ?? 0` is valid
  and evaluates to `0`. `x ?? None ?? 0` with `x: i64??` is valid and has type
  `i64?`. An open `Any` on the left side of `??` needs an optional kind and
  reports E0050 at the use.
- **Comparisons and conversions to `any I` need the type of an open `Any` at
  once.** An open `Any` in `==`, `!=`, `<`, `<=`, `>` or `>=`, or in a
  conversion to `any I`, reports E0050 at the use. An open `Int` in a
  comparison stays open, because every number type has `Eq` and `Ord`.
- **Ambiguous method pick works across joins and required types.** A required
  type or a sibling in a join picks one answer when only that answer matches.
  This applies to `==`, `!=`, array literals, `if`, `if let`, `match`, the
  right of `??`, arithmetic, and comparisons. `loop` `break` values and the
  left of `??` do not pick. An open `Int` defaults to `i64` for the pick when
  no outer guide overrides it. A later use on an untyped `let` does not pick.
- **Compound assignment can settle a counter to `u8`.** With `let mut total = 0`
  and `b: u8`, `total += b` makes `total` a `u8`. Addition then panics on
  overflow at 255, as in Rust.
- **Diagnostics name the uses that disagree.** When later uses give a local
  different types, one E0032 names each group of uses. An inference variable
  that nothing settles defaults to `i64` for `Int` and reports E0050 at its
  first source for `Any`. A variable that a poisoned value or a failed use
  reached reports nothing more.

## Considered options

- **Rust (later uses in the body).** Sisu follows Rust for body-local
  inference, including `total += b` settling `total` to `u8`. Sisu differs in
  two places. First, a method call on an open `Int` settles to `i64` instead of
  reporting an ambiguous integer (Rust's E0689). Second, an expected type still
  picks between two interface methods instead of rejecting every call (Rust's
  E0034).
- **Swift and Go (the type at the declaration).** Fixing each literal's type at
  its `let` keeps checking local to one statement, but rejects `let mut x = None`
  followed by `x = Some(1)` and `let mut v = []` followed by `v.push(2)`.
  Rejected: body-local inference removes those annotations without crossing
  function signatures.
- **Kotlin (join to a common supertype, rule B).** Inferring `any I` when one
  interface fits all uses makes a program's validity depend on which interfaces
  exist. Rejected in [ADR 0052](0052-a-join-takes-the-type-of-one-of-its-members.md)
  and kept rejected here.

## Consequences

- `let mut x = None` with `x = Some(1)`, `let mut v = []` with `v.push(2)`,
  `let x = first([])` with `x ?? 1`, `let n = 2` with `let b: u8 = n`, and
  `None ?? 0` are valid without a type annotation on the `let`.
- Function parameter and return types stay written. Inference never crosses a
  function boundary, and a generic body is still checked once at its
  definition (ADR 0023).
- `let mut total = 0` followed by `total += b` with `b: u8` gives `total` the
  type `u8`, which panics on overflow. Write `let mut total: i64 = 0` and
  `i64(b)` to sum in `i64`.
- The old later-use help scanner (`Uninferred` and `inferred_by_use`) is
  removed, because later uses now settle the type directly.

## Reconsider when

- Milestone 9 adds closures. A closure's body shares the inference table of the
  function around it, so a use inside a closure can settle an outer `let`.

Note (2026-12-26, ADR 0055): Rule J covers all eight integer widths. Closed
`Kind::Integer` never settles to `f32` or `f64`. Float literals start as open
`Kind::Float`, stay open across arithmetic, comparisons, and compound
assignment, and settle to `f32` or `f64`. They default to `f64`. Every use that
settles an open `Int` to `i64` settles an open `Float` to `f64`.
