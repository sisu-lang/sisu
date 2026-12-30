# Interface extensions and iterators

Status: accepted, 2026-12-30. Builds on
[ADR 0007](0007-arrays-are-values.md),
[ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md),
[ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md),
[ADR 0029](0029-parameters-are-borrowed-unless-consumed.md),
[ADR 0039](0039-sisu-has-no-function-overloading.md) and
[ADR 0042](0042-a-slice-shares-its-block.md). Also builds on
[ADR 0043](0043-mut-parameters-copy-in-and-out.md),
[ADR 0046](0046-structs-replace-classes.md),
[ADR 0049](0049-one-name-resolver-and-one-poison-rule.md),
[ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md),
[ADR 0056](0056-number-types-convert-only-when-written.md) and
[ADR 0057](0057-move-only-structs.md).

Milestone 9 adds shared methods on conforming types, `Iterator`, `Iterable`,
and `Range<T>` values. It also adds lazy and eager iterator methods written in
Sisu. This record settles the dispatch, overload, conformance, and `for` loop
rules.

## Decision

### Interface extensions (`extend I`)

1. **Static dispatch.** `extend I { ... }` adds monomorphized methods to every
   type that conforms to `I`. Inside the body, `Self` is the conforming type
   and associated types are in scope. Only the prelude may extend a prelude or
   language interface. A user `extend` of one reports `CannotExtend`
   ([E0155](../diagnostics/E0155.md)).
2. **Concrete and requirement precedence.** Method lookup uses the static type
   of the receiver before monomorphization. On a concrete type, the type's own
   method or conformance method wins over an extension method. Through a bound
   or `any I`, visible methods come from the bound's interfaces, inherited
   interfaces, and implied interfaces. A requirement wins over an extension
   method. A method that only the concrete type defines is not visible there,
   so the extension method runs.
3. **Clashes.** Two extension methods from different interfaces report
   `Ambiguous` ([E0156](../diagnostics/E0156.md)) at the call site. An
   `extend I` method with the same name as a requirement of `I` reports
   `DefinedTwice` ([E0034](../diagnostics/E0034.md)).
4. **Works on `any I`.** Because `any I` conforms to `I`, extension methods run
   on `any I` values. That includes `mut self` extension methods through
   copy-on-write `any` boxes.
5. **`Self` is copyable by default.** Inside `extend I { ... }`, `Self` is
   copyable. Calling an extension method on a move-only receiver reports
   `MoveOnlyNeedsCopy`.

### Associated type bindings and head-disjoint overloads

6. **Associated type bindings.** Type-parameter bounds and `extend` targets can
   bind associated types, such as `I: Iterator<Item = i64>` or
   `extend Iterable<Item = i64>`. A binding in a type-parameter bound must not
   name any projection (`ProjectionInBinding`). A binding in an associated
   type's bound may name a type or one of that interface's own associated
   types. Longer projections report `ProjectionInBinding`.
7. **Head-disjoint extension overloads.** Several extensions of one interface
   may define the same method name. They must write the same interface
   arguments. Each must bind only the same one associated type to a different
   outer type constructor (head). Heads cover structs, enums, arrays,
   optionals, functions, `any` interfaces, all ten number types, `bool`,
   `char`, `string`, and `unit`. Type parameters, projections, `never`, and
   open inference variables have no head. Any other pair reports `DefinedTwice`
   ([E0034](../diagnostics/E0034.md)). This is the narrow exception noted in
   [ADR 0039](0039-sisu-has-no-function-overloading.md).
8. **Projection closure.** `I: Iterator<Item = i64>` gives `I.Item == i64`.
   `S: Iterable` gives `S.Iter: Iterator` and `S.Iter.Item == S.Item`. Copyable
   `I: Iterator` gives `I: Iterable` with `I.Iter == I` and the same `Item`.
   Equality closes under substitution of these rules only.

### `Iterator`, `Iterable`, and `Range<T>`

9. **Language items in `lang.sisu`.** `Iterator`, `Iterable`, and `Range<T>`
   live in `lang.sisu`
   ([ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)).
   Name protection and prelude-internal lookup live in the single resolver
   ([ADR 0049](0049-one-name-resolver-and-one-poison-rule.md)).

```sisu
interface Iterator {
    type Item
    fn next(mut self) -> Item?
}

interface Iterable {
    type Item
    type Iter: Iterator<Item = Item>
    fn iter(self) -> Iter
}

struct Range<T> {
    start: T
    end: T
    inclusive: bool
    done: bool
}
```

10. **Copyable `Iterator` implies `Iterable`.** Every copyable `Iterator`
    gets a compiler-written `Iterable` conformance with `type Iter = Self` and
    `iter(self)` returning a copy of `self`. A move-only `Iterator` gets no
    generated `Iterable` conformance. Calling a prelude `Iterable` method on a
    move-only `Iterator` reports `MoveOnlyNeedsCopy`.
11. **No dual conformance.** No type may conform to both `Iterator` and
    `Iterable` (`DefinedTwice`). A copyable `Iterator` that defines `iter`
    also reports `DefinedTwice`. An `Iterable` conformance whose `Iter.Item`
    differs from `Item` reports `NotConform`.
12. **Arrays and `string`.** `[T]` conforms to `Iterable<Item = T>` only when
    `T` is copyable. `[File]` is not `Iterable`, so `files.iter()` fails;
    `for f in files` still works because array `for` borrows elements in place.
    `string` is not `Iterable`; use `s.chars()` or `s.bytes()`. `$ArrayIter<T>`
    holds a counted share of the array and an `i64` index.
13. **`for` copies or requires explicit `move`.** Arrays and written ranges
    keep their fast lowering. Any other `Iterable` calls `e.iter()` into a
    hidden `let mut` and loops with `while let`. Loop labels work, and
    `break` or `return` releases the iterator. For a copyable `Iterator`,
    `for x in it` copies `it`, so looping twice starts over. For a move-only
    `Iterator`:
    - A temporary (`for line in open_lines()`) moves into the hidden `let mut`
      and drops on exit.
    - A movable place with `move` (`for line in move lines`) consumes the
      variable.
    - A movable variable without `move` reports `MoveRequired`.
    - A non-movable place without `move` reports `CannotMove`.
    - `for x in move r` on a copyable iterator variable moves and empties `r`.
    - `move` on a temporary, an `Iterable`-only value, or an array in `for`
      reports `CannotMove`.
14. **`Range<T>` values.** Only `Range<i64>` conforms to `Iterator<Item = i64>`
    and is built by `..` and `..=`. `0..=i64_max` ends without overflow.
    Partial ranges (`a..`, `..b`, `..=b`, `..`) stay syntax-only. Generated
    `Eq` compares all four fields. `Display` prints `"{start}..{end}"` or
    `"{start}..={end}"`. Stored ranges work in `xs[r]`, `s[r]`, and
    `s.get(r)`. A drained inclusive range slices `start..start` without
    overflow. Writes through a stored range report `E0021`.
15. **Temporary `next()`.** Calling `next(mut self)` on a temporary such as
    `xs.iter().next()` stays `E0021`. Bind `let mut it = xs.iter()` first.
16. **Lazy and eager prelude methods.** `prelude.sisu` defines eager methods
    (`count`, `any`, `all`, `find`, `fold`, `to_array`, `sum`) and
    `hidden.sisu` defines lazy `$` adapters (`map`, `filter`, `take`,
    `take_while`, `filter_some`). `sum` uses one `extend Iterable<Item = N>`
    block per active number type. An unused call to a prelude lazy method emits
    the lazy form of `W0004` with no autofix.

## Why

- **Static dispatch stays fast.** Monomorphized extensions inline with no
  vtable overhead. Ordinary code generation meets the lazy pipeline speed gate
  without a fusion pass.
- **Concrete precedence matches reader expectations.** Calling a method on a
  known type runs the method written on that type. Generic code sees only the
  methods of its bounds.
- **Explicit `move` prevents hidden consumption.** A move-only iterator is not
  consumed silently in `for`, matching
  [ADR 0057](0057-move-only-structs.md). Copyable iterators copy on `for`, so
  a stored range iterates twice.
- **Head-disjoint overloads stay local and fast.** `sum` and `filter_some`
  share one name across numeric or optional `Item` types without general
  overloading or `where` clauses.

## Considered options

- **Default methods that types can override (Rust).** Rejected. Overriding an
  extension method through a bound makes dispatch depend on the concrete type
  instead of the static bound.
- **Consuming `for` on every iterator (Rust `IntoIterator`).** Rejected for
  copyable iterators. Copying on `for` lets a stored `Range<i64>` iterate
  twice, as Swift's `Sequence` does.
- **Generating `Iterable` for move-only `Iterator`.** Rejected. `iter(self)`
  cannot copy a move-only `self`. Move-only iterators work directly in `for`
  with a temporary or explicit `move`.
- **User `extend` of prelude interfaces.** Rejected. Global extensions across
  unknown files create hidden clashes. User code writes a generic function
  instead.
- **General function overloading.** Rejected by
  [ADR 0039](0039-sisu-has-no-function-overloading.md). Only head-disjoint
  associated-type extensions are permitted.

## Consequences

- `Iterator`, `Iterable`, and `Range` are language items in `lang.sisu`
  ([ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md)).
- [ADR 0039](0039-sisu-has-no-function-overloading.md) gains a cross-note for
  head-disjoint extension overloads.
- Numeric diagnostic codes for `ProjectionInBinding` and new forms of
  `MoveOnlyNeedsCopy`, `MoveRequired`, and `CannotMove` are assigned when the
  checker lands.
- The glossary updates **Range** and **Iterable** and adds **Lazy method** and
  **Eager method**.

## Reconsider when

- Programs frequently need `extend I` methods on move-only `Self` types.
- `where` associated-type constraints land and can replace head-disjoint
  `extend Iterable<Item = ...>` blocks for `sum` and `filter_some`.
- Modules (milestone 11) settle scoping rules for user extensions of imported
  interfaces.
