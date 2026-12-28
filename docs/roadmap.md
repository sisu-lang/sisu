# Roadmap

Sisu grows one milestone at a time. Each milestone ends with a program that
proves it works. Its design is settled in a working spec before work starts.
The specs are not published. The decisions they settled are listed below,
and the lasting ones are recorded as ADRs in [adr](adr).

## Milestones 1 to 8

These are adopted. Together they give Sisu a working imperative core, enums
with `match`, and generics with interfaces. Slices come after milestone 8 and
before milestone 9.

| # | Milestone | Done when | Status |
| --- | --- | --- | --- |
| 1 | Number crunching: `i64`, `bool`, functions, `if`, `while`, recursion | Fibonacci and a prime counter print correct answers | Done |
| 2 | Classes, methods, heap, reference counting, optionals with `?.` and `??`, `break` and `continue` | A linked list and a binary tree run clean under Valgrind | Done |
| 3 | Arrays and `u8` | A prime sieve prints correct answers | Done |
| 4 | Strings | A program reverses and compares strings | Done |
| 5 | Standard streams and arguments | A word-count tool reads standard input | Done |
| 6 | Floats and conversions: `f64`, conversions that can fail return an optional, an unused-value warning, format specs | A Mandelbrot set prints as text, and a projectile table prints with format specs and a conversion to `i64?`, all clean under Valgrind | Done |
| 7 | Enums with payloads, `match` with destructuring, alternatives, guards, literal and range patterns and an exhaustiveness check, `if let` and `while let` with enum patterns, and `..=` in `for` | An evaluator over a recursive `enum Expr` of `Num(i64)`, `Add` and `Mul` prints correct results, and a state machine runs with `match`, `if let` and `while let`, all clean under Valgrind; a non-exhaustive `match` is a compile error | Done |
| 8 | Generics, compiled by monomorphization, and interfaces that bound them; `Option` and `Result` in the prelude, with the bare names `Some`, `None`, `Ok` and `Err`, and `T?` as shorthand for `Option<T>`, nested optionals included; `Display`, `Eq` and `Ord`, so that every type prints; classes that compare by identity; `dbg`; a prelude written in Sisu; array `push`; type aliases; and interface values, `any Shape`. `weak` on `T?` and on `(any I)?` moved to milestone 9 | `print(x)` works for any printable type; a generic `Stack<T>`, `largest<T: Ord>`, a generic interface and an associated type run; a `[any Shape]` that holds a class and an enum prints each area; Sisu's lexer, written in Sisu (`selfhost/lexer.sisu`), prints the tokens that `sisu build --emit tokens` prints for every test program that lexes without errors; every program clean under Valgrind; every diagnostic of the milestone has a fixture | Done |
| Slices | Range indexes: `xs[a..b]` and `s[a..b]` give a `[T]` or a `string` that shares the block of its parent ([ADR 0042](adr/0042-a-slice-shares-its-block.md)). Arrays get `first`, `last` and `get`, strings get `get` with a range, and the compiler trims small slices. It comes before milestone 9, so that the iterators use its layout | A binary search over 1000 elements takes and drops slices with no allocation. `selfhost/lexer.sisu` takes the text of a token as `string(cs[start..pos])` | Done |

### What works today

`sisu` compiles:

- `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `f32`, `f64` and `bool`, with `let` for
  immutable bindings, `let mut` for variables, and inferred types
  ([ADR 0056](adr/0056-number-types-convert-only-when-written.md))
- functions and recursion
- statements, fields, variants and arms that end at a line break, or at a `;`
  before the next one on the same line; an unnecessary `;` warns (`W0007`)
- `if` as an expression, `while`, `break`, `continue` and `return`; a
  `while true` with no `break` has type `never`
  ([ADR 0032](adr/0032-while-true-without-break-is-never.md))
- `loop`, which runs until a `break`, and gives the value of `break v`; a
  loop label before a `loop`, `while`, `while let` or `for`
  (`outer: for ...`) lets `break outer` and `continue outer` reach that loop;
  `while true` warns (`W0009`) and points at `loop`
  ([ADR 0034](adr/0034-loop-and-loop-labels.md))
- a join gives the values that one expression combines the type of one of
  them, in any order. The values are the branches of an `if` or a `match`, the
  elements of an array and the `break` values of a loop. They are also the
  two sides of `??` or of an operator, and the arguments of one type
  parameter of a call. So `[4, None, 6]` is an `[i64?]`, and `[1, x]` with an
  `x: u8` is a `[u8]`
  ([ADR 0052](adr/0052-a-join-takes-the-type-of-one-of-its-members.md))
- `let pattern = value else { ... }`, whose `else` block must not finish,
  and `return`, `break` and `continue` as expressions of type `never`, so
  that `let v = o ?? return 0` unwraps and leaves in one line
  ([ADR 0044](adr/0044-let-else-and-jumps-are-expressions.md))
- comparison chains such as `0 <= i < n`, and short-circuit `&&` and `||`
- integer arithmetic that panics on overflow and division by zero instead of
  wrapping
- bitwise operators (`&`, `|`, `^`, `~`, `<<`, `>>`) and compound forms
  (`&=`, `|=`, `^=`, `<<=`, `>>=`) across all eight integer widths, with `i64`
  shift amounts. `<<` drops high bits without panicking, and `>>` is arithmetic
  on signed types and logical on unsigned types. Bitwise operators sit above
  comparisons and require parentheses beside arithmetic, `??`, different
  bitwise operators, another shift, or two comparisons (`E0195`). Out-of-range
  known shifts are `E0196`, and dynamic shifts check at run time. All eight
  widths have `count_ones`, `leading_zeros`, `trailing_zeros`, `rotate_left`,
  `rotate_right`, `wrapping_add`, `wrapping_sub` and `wrapping_mul`; signed
  types also have `shift_right_zero`
  ([ADR 0059](adr/0059-bitwise-operators-precedence-and-shifts.md))
- optionals such as `i64?` and `Node?`, with `None`, `?.`, `??`, `if let` and
  `while let`; `T?` is short for the prelude enum `Option<T>`, with the bare
  names `Some` and `None`; an optional can hold an optional, such as `i64??`,
  and `??`, `?.` and `if let` take off one layer at a time; an assignment
  such as `c?.n = 2` or `c?.n += 1` writes only when every `?.` step holds a
  value, and else does not run its right side
  ([ADR 0037](adr/0037-assignment-through-optional-chaining.md))
- the prelude enum `Result<T, E>`, with the bare names `Ok` and `Err`
- `unit` is a value type (milestone 12, stage 1). A call of a function with
  no return type gives a `unit` value. So do a block with no tail and a
  `loop` that ends at a bare `break`. `let u = print("a")` binds one, and
  `[unit]`, `unit?`, a `unit` field and `Result<unit, E>` work. A `unit`
  value prints as `()`, and all `unit` values are equal. It fits where no
  type is expected, such as in `print(g())`. Where a type is expected, it
  fits only `unit`, `unit?` or a type parameter of the called function
  (`E0043`)
- enums, declared with `enum` and a list of variants, each with no payload,
  labeled fields (`Rect(w: i64, h: i64)`) or unlabeled ones (`Num(i64)`);
  `Expr.Num(2)` builds a value, an enum has methods and compares with `==`,
  and a recursive enum such as `Add(Expr, Expr)` works with no annotation,
  its recursive fields stored behind counted boxes; enum values never change
- structs, declared with `struct`. A struct value holds its fields inline. It is
  copied when it is bound, passed, stored or returned
  ([ADR 0046](adr/0046-structs-replace-classes.md)). A struct has fields with no
  `mut`, methods, type parameters, a conformance list and `extend`.
  `Point(x: 1, y: 2)` builds one. The compiler writes `==` and `print`
  when each field has them. One rule decides what can change. A write, or a `mut`
  argument, needs a root that is a `let mut` or a `mut` parameter (`E0001`,
  `E0169`). It can go any depth: through a field, a field of a field, or an
  element of an array in a field. A field that names the struct through an
  optional or an enum closes a cycle, and holds a box. A struct that no value can
  be built of is `E0027`. A struct over 256 bytes stays in memory
  ([ADR 0048](adr/0048-a-large-value-stays-in-memory.md)). A `let mut` that
  copies a place and is then only written to warns (`W0016`). A method of a
  struct or an enum can take `mut self`, and `p.move_by(1, 2)` changes `p` with
  no mark at the call. An interface can require `mut self`, and a plain `self`
  method meets it. A `mut` argument or `mut self` receiver through struct
  fields, array elements and boxes from a local root is taken with no copy. Two `mut` arguments on one root test their indexes at run time when no
  field or literal index keeps them apart. If any tested pair matches, all `mut`
  arguments of the call copy in. More than 6 `mut` arguments on one root still
  copy in. An interface with a `mut self` requirement can be `any`. A `mut self`
  call through `any` copies a shared box and changes an unshared box in place.
  Writes, compound writes, `push` and `mut self` calls work through `?.` on
  structs, enums, boxed optionals and `(any K)?`. They test the optional before
  the right side or arguments run, and again before writing or storing back.
  Move-only structs conform to `NoCopy` and transfer ownership with `move` on
  both sides of a call, or with `move self` without a call-site mark
  ([ADR 0057](adr/0057-move-only-structs.md)). `check/moves.rs` rejects missing
  moves (`E0183`), uses after move (`E0184`), unmovable places (`E0185`), and
  empty `mut` exits (`E0186`). It also rejects copy-requiring positions
  (`E0187`), held-read overlaps (`E0188`), and invalid `NoCopy` uses (`E0190`).
  `[T]` adds `pop()` and `is_empty()`, `Option` and
  `Result` opt in with `<T: NoCopy>`, and `exchange` swaps move-only values
- generic functions, structs, enums and methods, such as
  `fn first<T>(xs: [T]) -> T?`, `struct Stack<T>` and `enum Tree<T>`. The
  type arguments come from the arguments and the expected type, or are
  written out (`first<i64>([])`, `Stack<string>(top: None)`); a generic body
  is checked once, at its definition, and compiled once for each list of type
  arguments the program reaches. A type parameter takes bounds that name
  interfaces (`T: Shape & Named`). A value of one calls the methods of its
  bounds, and the operators that `Eq` and `Ord` give it. A `==` or `<` on a
  `T` with no such bound is an error (`E0139`). `never` is not a type
  argument (`E0138`). A use that would need copies without end is an error
  (`E0140`). So is a program whose generic items pass 16,000 instantiations,
  16,000 distinct array types or 500,000 expansion units in `sisu build` (`E0163`)
- interfaces: `interface Shape { fn area(self) -> f64 }` lists method
  signatures with no body, associated types (`type Item`), type parameters
  and inherited interfaces (`interface Solid: Named`), and `Self` is the
  conforming type. A struct or an enum conforms in its declaration,
  as in `struct Circle: Shape` with the methods in its body. It can also
  conform in an `extend` block, one interface for each block
  (`extend Celsius: Convert<Fahrenheit> { ... }`); `extend<T> Stack<T>` and `extend Stack<i64>` add methods to some
  instantiations, and a plain `extend T { ... }` adds methods that follow no
  interface. Generic code calls the methods of its bounds, and `S.Item` names
  an associated type through a bound. A call through a bound is static: `mono`
  replaces it with a call of the conformance's method. A type that does not
  meet its conformance, a conformance twice, an interface used as a type and a
  call that more than one conformance answers are errors (`E0146` to
  `E0157`)
  ([ADR 0023](adr/0023-generics-are-monomorphized-and-checked-at-the-definition.md))
- interface values: `any Shape` is the type of a value of any type that
  conforms to `Shape`, so `[any Shape]` holds a `Circle` and a `Rect`, and a
  call such as `s.area()` runs the method of the type that the value holds. A
  value converts to `any` where expected: a typed `let`, argument, field,
  element, `return`, tail, assignment, join, `break`, `??`, or payload. Every value goes into a counted box that copies of the
  value share. An `any Shape` conforms to `Shape`, so `total<T: Shape>` takes
  an `[any Shape]`. It prints as the value inside prints, and has no `==` or
  `<` (`E0159`). An optional does not convert: an `i64?` is no `any Display`
  and a `Circle?` is no `(any Shape)?` (`E0032`), while a `Circle` converts to
  `(any Shape)?` and wraps. An interface with a generic method, a `Self`
  besides the receiver, an associated type, or an inherited interface with
  `Self` in its arguments cannot be `any` (`E0164`), a bare
  interface name is not a type (`E0147`), and `any Shape?` and `any A & B` are
  errors (`E0165`)
- type aliases, `type Grid = [[char?]]` and `type Pairs<T> = [[T]]`: another
  name for a type, so a `Grid` is a `[[char?]]` everywhere, inside type
  arguments too. An alias of a struct or an enum builds values as the
  type does: `P(x: 1.0, y: 2.0)`, `E.Num(1)`. An alias of a number type
  converts. An alias that refers to itself is an error (`E0161`). So is a type
  that nests past 256 levels (`E0071`) or holds more than 100,000 distinct
  types (`E0162`). The checker replaces each alias, so no later stage
  sees one
- the prelude's interfaces `Display`, `Eq`, `Ord` and `NoCopy`. `print`,
  interpolation and `to_string()` use `Display`, and every copyable type that can
  be a type argument has one: a struct prints its fields, or the text of its own
  `to_string`. `==` and `!=` use `Eq`, and `<`, `<=`, `>` and `>=` use `Ord`.
  The compiler writes the conformances of numbers, strings, arrays,
  optionals, enums and structs. A type that has no `==` or `<` is an error
  (`E0159`). `NoCopy` marks move-only structs and generic parameters that accept
  them. Printing an optional at the top level warns (`W0015`), and
  `.to_string()` does not
  ([ADR 0036](adr/0036-every-type-prints-and-printing-an-optional-warns.md))
- `dbg(x)`, which writes `file:line:column: source = value` to standard error
  and returns `x`, so it can wrap any expression; it shows a struct's fields
  and lays a value out as `{x:#}` does, and it does not warn. `{x:#}` in
  interpolation lays a value out to fit 80 columns: a part that does not fit
  breaks into one element per line, indented by four spaces. `#` does not
  combine with a width, an alignment or a precision (`E0109`)
- `selfhost/lexer.sisu`, Sisu's lexer written in Sisu, which uses generics and
  interfaces. The tests check that it prints the same tokens as
  `sisu build --emit tokens` for every test program that lexes without errors
- `match` on an enum, any of the eight integer types, `bool`, `char` or `string`.
  It works as an expression or a statement, with one arm per line or a `;` between arms.
  A pattern is a variant, bare or through its enum (`Num(n)`, `Expr.Num(n)`),
  whose sub-patterns nest, or a name that binds, or `_`.
  A pattern is also a literal (`0`, 'a', "x", `true`) on any integer type, `char`, `bool` or `string`.
  It can also be a range (`'A'..='Z'`, `0..10`) on any integer type or `char`.
  At a struct or array position, it is only a name or `_`. At an optional position,
  `Some(p)` and `None` match the optional, and a variant, a literal or a
  range matches the value inside; patterns may
  be alternatives
  (`Add(Num(0), x) | Add(x, Num(0))`), and an arm may add a guard,
  `n if n > 0 =>`; a `match` that misses a value does not compile and names
  one it misses, such as `Mul(_, _)`, and an arm that no value reaches warns
  (`W0006`); `if let` and `while let` take the same patterns on an enum
- `f64`, written `2.5`, `1e-3` or `3.0e8`, with IEEE 754 arithmetic and
  comparisons (`nan` is not equal to itself, and `-0.0` equals `0.0`);
  `i64(x)`, an `i64?` that is `None` unless `x` is a whole number in range,
  and `f64(n)`; `[f64]` with `sum`, `==` and `contains`; `f64` in constants
  and interpolation. `f64` has methods such as `sqrt`, `pow`, `sin`, `is_nan`,
  `hypot`, `min`, `max` and `clamp`. All eight integer widths have `min`, `max`
  and `clamp` too (below). `f64` also has the
  constants `f64.pi`, `f64.tau`, `f64.e`, `f64.infinity`, `f64.nan`,
  `f64.max`, `f64.min_positive` and `f64.epsilon`. `print` and
  interpolation show an `f64` as the shortest text that reads back the same
  (`1.0`, `1e16`, `inf`, `nan`)
- format specs in interpolation, `{x:>8.2}`: an alignment (`<`, `>`, `^`), a
  width in code points, and a precision of decimals on an `f32` or `f64`; a spec is
  `[align][width][.precision]`, and the interpolation still allocates once
- all eight integer widths (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`,
  `u64`) and both float types (`f32`, `f64`). Integer arithmetic panics on
  overflow like `i64`'s. Integers have `min`/`max` constants,
  `min`/`max`/`clamp` methods and signed `abs`. `f32` and `f64` have all 25
  methods and 8 constants, IEEE 754 arithmetic, and `[f32].sum()`/`[f64].sum()`.
  Number types have direct conversions, wrapping conversions (`T(wrapping: x)`),
  and typed literal arguments (`u32(5)`, `f32(0.1)`)
  ([ADR 0056](adr/0056-number-types-convert-only-when-written.md))
- arrays such as `[i64]` and `[[bool]]`, built with `[1, 2, 3]` or `[0; n]`,
  read and written by index, compared with `==`, and walked with `for x in xs`
  or `for i in 0..n` (`..=` includes the end); `len`, `sum`, `contains`, `push`,
  `first`, `last` and `get` are methods on them (`first`, `last` and `get(i)`
  give an optional), and `?.push` adds to an optional array
- slices: `xs[a..b]`, `xs[a..]`, `xs[..b]` and `xs[a..=b]` give a `[T]` that
  shares the block of `xs`, and copies no element until one of them is written;
  a slice that holds a quarter or less of a block of 256 bytes or more is
  copied into a block of its own when a field, an enum payload or an array
  stores it ([ADR 0042](adr/0042-a-slice-shares-its-block.md))
- `mut` parameters: `fn set(mut cells: [i64], i: i64)` lets a function change
  the caller's variable, `mut` field or array element, and the call writes
  `mut` too: `set(mut b.cells, i)`. The call copies the place in and stores the
  last value back, in the order of the arguments, on each way out of the
  function; `exchange(mut place, with)` is a prelude function. A missing,
  extra or misplaced `mut`, a place that cannot be written, a type that is not
  exactly the parameter's, and two places that overlap where the compiler
  sees it are errors (`E0166` to `E0171`)
  ([ADR 0043](adr/0043-mut-parameters-copy-in-and-out.md))
- `char`, one Unicode scalar value such as `'ä'`, compared by code point and
  converted with `i64(c)` and `char(n)`, a `char?` that is `None` for a
  surrogate or a value above `0x10FFFF`, with no panic
- `string`: UTF-8 literals with escapes, `+` and `+=`, comparison by bytes,
  `len()` in bytes, and interpolation such as `"n = {n}"`; `+=` on a string
  that nothing else holds appends in place, whether it is a local, a `mut`
  field or an array element; `s[a..b]` is a substring that shares the bytes of
  `s` (the bounds are bytes, and a bound inside a character panics), and
  `s.get(a..b)` is a `string?` that is `None` where `s[a..b]` would panic
- text as arrays: `s.chars()` gives a `[char]`, `s.bytes()` a `[u8]`, and
  `string(cs)` builds a `string` from a `[char]`; each call builds a new value
- `eprint(x)`, which prints like `print` but to standard error; `read_line()`,
  a `string?` that is the next line of standard input without its line break,
  or `None` at the end of the input; and `s.words()`, a `[string]` of the runs
  between white space
- `panic("why")`, which stops the program with a message, and the keyword
  `todo`, which does the same and warns at compile time; either may stand on
  the right of `??`, as in `name ?? panic("no name")`
- copy-on-write arrays: `let b = a` shares until one of them is written, or
  until a loop that writes one of them starts (ADR 0021), and a counted
  local's last read moves it instead of copying
- `let _ = e` and `for _ in ...`, which drop a value without a name;
  shadowing in the same scope; `0x`, `0b` and `0o` integer literals; block
  expressions such as `let a = { ... }`; and top-level `const`
- a warning, `W0004`, for an expression statement whose value nothing uses,
  such as a bare `u8(n)` or `twice(21)`; `let _ = e` drops the value on
  purpose
- attributes, `@name` or `@name(label: value)` on a line above a declaration,
  with a `;` allowed to separate them on one line
  ([ADR 0055](adr/0055-attributes.md)). Only the compiler defines attributes.
  The four attributes are `@inline`, `@noinline`, `@deprecated(reason: "...")`
  (warning `W0017` at each written use), and `@test` (with optional `timeout`,
  `panic` and `skip`). Errors are `E0176` to `E0182` and `E0192` to `E0194`
- testing and verification ([ADR 0058](adr/0058-tests-run-in-isolated-processes-with-compiler-coverage.md)):
  `assert(condition)` and `assert(condition, message)` print both values on
  failing 2-operand comparisons and stay active at every optimization level.
  `sisu test` compiles one test binary and runs each `@test` function in its
  own child process. `sisu verify` enforces six gates (`check`,
  `tests_present`, `no_skipped`, `tests` with `--rc-checks` and ASan on Linux,
  `assertions`, and diff-scoped `coverage`). Both commands write JSON Lines to
  stdout under `--format json`
- error messages in the style of `rustc`, pointing at the code, each with a
  stable code that `sisu explain` describes, a JSON form, and fixes where
  the checker can offer one

### Diagnostics foundation

Before the rest of milestone 4, every diagnostic gets a stable code, one
registry for its wording, a tested explanation and a JSON form for tools
([ADR 0013](adr/0013-diagnostics-have-stable-codes.md)). Milestones keep
their numbers. Milestone 4's strings are built on top of it, and every later
milestone adds its codes the same way.

### Decided in milestone 1

These came out of the review of the milestone 1 spec and are now part of it:

- `let` immutable by default, `var` mutable (ADR 0002), with local type
  inference. Milestone 4 renamed `var` to `let mut` (ADR 0011).
- `if` is an expression.
- Statements end at newlines, and no line needs a `;` (ADR 0001). A `;` may
  stand in for a line break between two statements, fields, variants or arms
  on one line (ADR 0028).
- One built-in `print(e)` for `i64` and `bool` instead of `print_int`.
- Compound assignment `+= -= *= /= %=`, desugared by the checker (moved from
  the parser in milestone 2).
- Digit separators: `100_000`.
- Diagnostics in the style of rustc: the code underlined, secondary labels
  such as "declared with `let` here", and a `help:` line.
- `break` and `continue` scheduled for milestone 2.
- From milestone 2, a line starting with `.` continues the previous line, so
  method chains can be written one call per line (ADR 0001).

### Decided in milestone 2

These came out of the milestone 2 design and are now part of its spec:

- Optionals for every type, `i64?` and `bool?` included, with `?.`, `??` and
  `None` as the empty value. `None` is the `None` variant of `Option<T>`
  (milestone 8).
- `if let` and `while let` for optionals, brought forward from milestone 7.
- `==` compares classes structurally; `a is b` compares identity. Reversed in
  milestone 8: classes compare by identity
  ([ADR 0022](adr/0022-classes-compare-by-identity.md)).
- The checker goes on after an error, using poisoned values. A second mistake
  in one expression can wait for the next run
  ([ADR 0049](adr/0049-one-name-resolver-and-one-poison-rule.md)).
- The checker builds a typed, desugared tree (`tir`) and codegen reads only
  that.
- Reference counting (ADR 0005).

### Decided in milestone 3

- Milestone 9's iterator methods are lazy: `.filter(...).map(...).sum()`
  builds no intermediate array. A `filter_some`-style method on `[T?]`, which
  keeps the present elements, comes with them. Comprehensions were ruled out
  here and are now open ("Open decisions").

### Decided in milestone 4

- A `string` is always valid UTF-8, a value shared until written, with `len()`
  in bytes and no `s[i]` ([ADR 0014](adr/0014-strings-are-utf-8-values.md)).
  Text is taken apart with `chars()` and `bytes()`, and `string(cs)` builds a
  string back from a `[char]`. A `char` is one code point, so grapheme
  clusters such as `e` plus a combining accent reverse wrongly. That is
  accepted.
- `<`, `<=`, `>` and `>=` compare strings by bytes, which for valid UTF-8 is
  code-point order: `"Zoe" < "anna"` and `"z" < "ä"`. There is no Unicode
  normalisation and no case folding.
- `+=` on a string appends in place when nothing else holds it, on a local, a
  field or an array element. `s = s + t` and `names[i] = names[i] + t` append
  alike, and a prepend (`"x" + s`) always copies. There is no builder type:
  `+=` on a string held once is the builder.
- Interpolation, `"n = {n}"`, is the only way to build text from numbers and
  `bool`; a `char` also goes through `string([c])`. `string + char` and
  `string + i64` are errors that point to interpolation.
- `let mut` replaces `var` (ADR 0011); `let _` and `for _` drop a value
  without a name; same-scope shadowing is allowed; `0x`, `0b` and `0o`
  literals; block expressions; top-level `const`; and a list of reserved
  keywords for later milestones.
- Left for later: text searching such as `split`, `trim` and `find` (milestone
  5 brings `words()` instead), format specifiers (milestone 6), printing
  classes, arrays and optionals (milestone 8), and building a `string` from
  `[u8]`, which needs UTF-8 validation and a failure path (milestone 5's input
  or milestone 12).

### Decided in milestone 5

- `fn main(args: [string])` is the one way to get the program's arguments:
  the program name is not in `args`, and each argument is repaired to valid
  UTF-8 as `read_line` repairs a line. `main` takes no `argc`, `argv` or
  return value; a chosen exit code comes from a function that never returns.
- `read_line()` removes `\n` and `\r\n` from the end of a line and keeps a
  lone `\r`. A last line with no line ending still comes back, and an empty
  line is `""`, not `None`. Each ill-formed UTF-8 sequence becomes one
  `U+FFFD`, as Rust's `String::from_utf8_lossy` does, so a `string` stays
  valid UTF-8. End of input is sticky.
- `words()` splits on Unicode `White_Space`, which includes the no-break
  space `U+00A0`, and drops empty pieces. Matching `wc -w` byte for byte
  waits for a locale story. `s.words().len()` counts the words without
  building the `[string]`, and the word functions trust that a string is
  valid UTF-8 in a release build
  ([ADR 0016](adr/0016-word-functions-trust-the-utf-8-invariant.md); added
  after milestone 5, for the `wc` benchmark).

- `site/programs/pending/total.sisu` compiles from milestone 12, stage 4.

### Decided in milestone 6

- Floats follow IEEE 754: `f64` arithmetic, methods and comparisons never
  panic, `nan` is not equal to itself, and `-0.0` equals `0.0`
  ([ADR 0017](adr/0017-floats-follow-ieee-754.md)).
- A conversion that can fail returns an optional, and none panics. `i64(x)`
  on an `f32` or `f64` is `None` unless `x` is a whole number in range
  (`i64(2.7)` is `None`). `u8(n)` and `char(n)` are `u8?` and `char?`, and
  `f64(n)` rounds to the nearest `f64`
  ([ADR 0018](adr/0018-a-conversion-that-can-fail-returns-an-optional.md)).
- Methods and constants live on `f64` (`x.sqrt()`, `f64.pi`), not in a `math`
  module. `f64` prints as the shortest text that reads back the same, with
  `.0` on whole numbers. Exponent form starts at `1e16` and below `1e-4`:
  `1e15` prints `1000000000000000.0`, `1e16` prints `1e16`, `0.0001` prints
  `0.0001`, and `1e-5` prints `1e-5`. `libm`'s
  results are not correctly rounded, so tests print them through a precision.
- A bare expression statement whose value nothing uses warns (`W0004`);
  `let _ = e` drops a value on purpose.
- A format spec is `[align][width][.precision]`. Width counts code points and
  never cuts; a precision rounds half to even from the exact binary value and
  never uses exponent form.
- The proof programs are `mandelbrot.sisu` and `projectile.sisu` in
  `crates/sisuc/tests/run/`.

### Decided in milestone 7

- An enum is a value: a tag plus the payload of its variant, stored inline.
  `Expr.Num(2)` builds one, a pattern uses the bare name (`Num(n)`), and a
  payload field whose enum type leads back to the declaring enum is stored
  behind a counted box the compiler adds, so a recursive enum needs no
  annotation. A box that reaches count zero is freed from a pending list,
  not by recursion, so deep values free in constant stack. Enum values never
  change in place
  ([ADR 0019](adr/0019-enums-are-values-named-through-their-enum.md)).
- A variant labels all its payload fields or none, the labels are written in
  the declaration, a call gives every label in declared order, and a pattern
  binds by position
  ([ADR 0020](adr/0020-labels-belong-to-the-declaration.md)).
- `match` owns its scrutinee: arms are tested in order, straight into basic
  blocks, with backtracking for alternatives and guards. An arm that commits on
  an owned enum takes the scrutinee apart: a counted binding moves into its
  name, and a box held alone becomes a reuse token, which a construction of the
  same enum in the arm builds into
  ([ADR 0030](adr/0030-match-takes-its-scrutinee-apart.md), which supersedes
  ADR 0019's rule that `match` moves nothing out). Two cases are not taken
  apart like that. An arm whose `|` alternative binds a counted name or tests
  a box keeps ADR 0019's copying commit. A boxed `F?` binding is copied before
  the take-apart, so its box is never reused; the rest of that arm still moves.
- `match` is checked for exhaustiveness and reachability in one pass. A
  guarded arm may not match, so it never covers a value. `i64`, `u8` and
  `char` are finite domains, so ranges can cover them. A missing value is an
  error that names one; an arm no value reaches warns (`W0006`).
- A range pattern has Rust's two forms: `a..b` leaves out its end, as `for`
  does, and `a..=b` includes it. `for` gains `..=` too.
- Alternatives bind the same names with the same types, and a guard runs once
  per alternative tried, so its side effects repeat.
- `Option`, `Result`, `Some`, `None`, `Ok` and `Err` are reserved, so
  milestone 8 made them bare prelude names without breaking a program.
- `if let x = opt` on a `T?` is an implicit `Some`. Milestone 8 settled the
  pattern rule: `Some(p)` and `None` match the optional itself, and only the
  top of an `if let` or `while let` takes off one layer
  ([ADR 0019](adr/0019-enums-are-values-named-through-their-enum.md)).
- Order (`<`) on an enum is an error, as on a class.
- The proof programs are `expr.sisu` and `state.sisu` in
  `crates/sisuc/tests/run/`.

### Decided in milestone 8

- Classes compare by identity. A class has no generated `==`, and it prints
  its name. `a is b` tests whether two references hold one object, and a class
  gets `==` only when it lists `Eq` and writes the method. This reverses
  milestone 2's structural comparison, which never ended on a cycle
  ([ADR 0022](adr/0022-classes-compare-by-identity.md)).
- Generics are monomorphized and checked at the definition. A generic body is
  checked once, with each type parameter opaque, and compiled once for each
  list of type arguments the program reaches. Bounds combine with `&`. After a
  name in an expression, `<` starts a type-argument list only when the tokens
  up to its `>` read as types and a `(` or `.` follows, so `f(a < b, c > d)`
  stays two comparisons. An interface can take both type parameters and
  associated types, and a type conforms to an interface with the same
  arguments once
  ([ADR 0023](adr/0023-generics-are-monomorphized-and-checked-at-the-definition.md)).
- Optionals nest. `i64??` is `Option<Option<i64>>`, `??` and `if let` take off
  one layer, and `?.` flattens one. An `Option`-shaped enum stores its empty
  variant in a niche, a value its payload never holds. An assignment through
  `?.` writes only when every step holds a value
  ([ADR 0024](adr/0024-optionals-nest.md),
  [ADR 0037](adr/0037-assignment-through-optional-chaining.md)).
- The prelude is written in Sisu. `prelude.sisu` in `crates/sisuc/src/`
  declares `Option` and `Result`, with the bare names `Some`, `None`, `Ok` and
  `Err`, and the `min`, `max`, `clamp`, `sum` and `contains` that the compiler
  built in before. `lang.sisu` beside it declares the language interfaces
  `Display`, `Eq`, `Ord` and `AnyObject`. The compiler checks both before
  every program. `print`, `eprint` and `dbg` stay built in
  ([ADR 0015](adr/0015-the-prelude-holds-only-what-almost-every-program-uses.md)).
- `dbg(x)` writes `file:line:column: source = value` to standard error and
  returns `x`. It shows a class one level deep, lays the value out as `{x:#}`
  does, and does not warn.
- Every type but `never` prints, through a generated `Display`. A
  value prints as the code that built it reads: a class prints its name, a
  variant prints without its enum, and a `string` or a `char` is quoted inside
  an array or a payload. The `Some` rule: a `T?` that holds `x` prints the
  text of `x`, except when `x` is an optional that holds `None` at its
  innermost layer. Then it prints `Some(`, the text of `x` and `)`, so every
  state of an `i64??` prints differently. `{x:#}` lays a value out to fit 80
  columns, with four spaces of indent, and `#` does not combine with a width,
  an alignment or a precision. `print`, `eprint` and `"{x}"` of an optional at
  the top level warn (`W0015`)
  ([ADR 0036](adr/0036-every-type-prints-and-printing-an-optional-warns.md)).
- A type alias is another name for the same type, not a new type. The checker
  resolves it and no later stage sees one; a message about a value that does
  not fit a declared type shows the alias as the declaration writes it. An
  alias of a class, an enum, a number type or an optional builds values as
  the type does: with `type P = Point`, `P(x: 1.0, y: 2.0)` is a `Point`. An
  alias takes parameters with no bounds, and a bound that its body names is
  checked at each use. For a distinct type, milestone 10 brings newtypes.
- Interface values, `any I`. A value converts to `any I` where one is
  expected, when its type conforms to `I` and is not an optional. An optional
  `any` is written `(any I)?`, and the parentheses are required (`any I?` is
  `E0165`). An optional does not convert to a bare `any I`: unwrap it first,
  for example with `??`. An `X?` does not convert to `(any I)?`, and arguments
  bind a type parameter before the expected `any` type does:
  `let s: any Shape = id(c)` makes `id<Circle>` and converts the result. An
  interface that has a generic method, a `Self` besides the receiver, an
  associated type, or an inherited interface with `Self` in its arguments
  cannot be `any` (`E0164`), and the message names the requirement. `any I` conforms to `I` and
  to every interface that `I` inherits, so `total<any Shape>` is one
  instantiation whose calls go through the table, and a program cannot write
  that conformance. An `any` value is two pointers, the data and a table of
  the methods. A class object is its own data, and any other value goes into
  a counted box. `any I` has no `==` or `<`, and `a is b` works on one only
  when `I` inherits `AnyObject`
  ([ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md) records the
  calling convention of the table).
- The growing proof program starts: `selfhost/lexer.sisu`, Sisu's lexer
  written in Sisu. The tests compare its output with `sisu build --emit tokens`
  for every test program that lexes without errors, and a milestone is done
  only when the program uses its feature where the feature fits.
- `weak` on `T?` and on `(any I)?` moved to milestone 9, with the `weak`
  fields that it needs.

### What panics

After milestone 8, these are all the ways a Sisu program panics, each with
how to avoid it. Each milestone keeps the table current.

| Operation | Panics when | Without the panic |
| --- | --- | --- |
| `+ - *`, unary `-` on any integer type | the result overflows | check the range first; checked arithmetic is a gap |
| `/` and `%` on any integer type | the divisor is zero, or a signed minimum divided by `-1` | check the divisor first |
| `x.abs()` on a signed integer type | `x` is the type's minimum | check `x != T.min` first |
| `x << n`, `x >> n`, `x <<= n`, `x >>= n`, `x.shift_right_zero(n)` | `n` is negative, or at or above the bit width | mask (`n & 63` for 64-bit) or test `0 <= n < width` first |
| `xs[i]`, `xs[i] = v` | `i` is outside the array | check `0 <= i < xs.len()`, or call `xs.get(i)`, which gives `None` |
| `[v; n]` | `n` is negative, or the array would be too large to allocate (`[0; 9223372036854775807]`) | check `n` first, and keep it to a size the program can use |
| `xs.sum()` on an integer array | the sum overflows | gap |
| `panic(msg)`, `todo` | always | they are the deliberate panics |
| `assert(cond)`, `assert(cond, msg)` | `cond` is `false` | check the condition first |
| `print`, `eprint`, `read_line` | the write or read fails | none for these; file functions return results (milestone 12) |
| Conversions | never | they return an optional |
| `f32` and `f64` arithmetic, methods, comparisons | never | IEEE 754 ([ADR 0017](adr/0017-floats-follow-ieee-754.md)) |
| `x.clamp`, `x.min`, `x.max` | never | |
| `rotate_left`, `rotate_right`, `wrapping_add`, `wrapping_sub`, `wrapping_mul` | never | |

Out-of-memory aborts and stack overflow are not panics.

## Beyond milestone 6

Status: proposal, 2026-10-09, revised 2026-10-11 after a review of the
milestone order by gpt-6.1-sol. Nothing from here on is decided until it lands
in a milestone spec or an ADR.

The rest of this document collects what comes after milestone 6, and the
ergonomic features that should be folded into milestones 2 to 6 while they
are still cheap.

## Guiding goal: ergonomic and readable

Sisu should be pleasant to write and easy to read. The roadmap is ordered by
what makes everyday code nicer, not by compiler-theory depth. Features that
only help the compiler (debug info, an optimizing IR, concurrency) wait until
the language itself reads well.

When values conflict, ADR 0006 orders them: correctness, then verifiability,
then simplicity, then performance.

Principles, recorded with the language mix in ADR 0004 so every later syntax
choice is checked against them:

- Code reads top to bottom, without punctuation noise.
- One obvious way to do a thing.
- Errors speak in plain words and point at the code.
- Memory is managed for you (reference counting, ADR 0005).

Sisu takes its syntax's readability from Python, its correctness from Rust,
and its memory model and everyday ergonomics from Swift (ADR 0004).

### Target sample

Every later milestone should move real code toward this:

```
import std.os

enum Shape {
    Circle(radius: f64)
    Rect(w: f64, h: f64)
}

fn area(s: Shape) -> f64 {
    match s {
        Circle(r)  => 3.14159 * r * r
        Rect(w, h) => w * h
    }
}

fn main() {
    let shapes = [Shape.Circle(radius: 1.0), Shape.Rect(w: 2.0, h: 3.0)]
    let mut total = 0.0

    for s in shapes {
        total += area(s)
    }

    print("Total area: {total}")

    let name = os.env("USER") ?? "stranger"
    print("Hello, {name}!")
}
```

The sample builds a variant through its enum, with every label, and matches
it by the bare name with positional bindings, as milestone 7 decided
([ADR 0019](adr/0019-enums-are-values-named-through-their-enum.md),
[ADR 0020](adr/0020-labels-belong-to-the-declaration.md)).

## Fold into milestones 2 to 6

Each item is cheap when its milestone lands and expensive to retrofit:

| Milestone | Add | Why |
| --- | --- | --- |
| 4 | Reserve the keywords that later milestones bring: `import` and `pub` (planned for milestone 2, it did not land), `enum`, `match`, `record`, `type`, `weak`, `const`, `test` and `todo`. Landed in milestone 4, stage 1 (`E0083`); it also reserves `echo`, `interface`, `extern` and `as`, and `const` became a keyword with top-level constants. Milestone 8 released `echo` for an ordinary name, when `dbg` took its place, and made `type` a keyword for type aliases. Milestone 9 part 1 freed `record` and reserved `struct` and `move` in its place | A program that names a variable `match` would break when that keyword lands |
| 4 | `let mut` replaces `var`; a class field is bare, set once by the constructor, or `mut` (ADR 0011). `var` stays reserved, so using it is error `E0013`, "there is no `var` in Sisu", with the help "Sisu declares a variable with `let mut`" (on a field, "a field that can change is marked `mut`"). | Every program and test changes, so it is cheapest before strings and enums add more code |
| 4 | Top-level `const NAME = expr`, where `expr` uses only literals, operators and other constants; the checker folds it to a value. Planned for milestone 3, it did not land. | Named limits, such as a sieve size, without global variables |
| 4 | String interpolation `"x = {x}"`. `print(x)` and `"{x}"` go through one internal operation per type that turns a value into text. Milestone 8's `Display` interface replaces that operation, so neither is rewritten. | The biggest single win for real programs |
| 4 | `_` as a pattern that binds nothing: `for _ in 0..n`, `let _ = f()`. Milestone 7's `match` uses it as the catch-all `_ =>`. Landed in milestone 4, stage 1: `_` binds nothing, so a second `let _` in one scope is fine and `_` cannot be read. | A loop or a call whose value is not needed takes no made-up name |
| 4 | Integer literals in hexadecimal, binary and octal: `0xFF`, `0b1010`, `0o17`, with digit separators | Bytes and bit masks, which `u8` brings in milestone 3, read as what they are |
| 4 | A block as an expression: `let x = {`, then statements on their own lines, then `}`. Its value is the last expression, and its names end at the `}`. Parentheses still group operators. | Scopes a temporary without a helper function, and reference counting releases it at the `}`, not at the end of the function. `if` blocks already return values, so the checker mostly supports it |
| 5 | `panic("msg")` and `todo`, as expressions that never return. `todo` also warns at compile time. Both report the file and line, and exit with code 101 like other panics. Landed in milestone 5, stage 1. | `read_line() ?? panic("no input")` handles a missing value in one line until `Result` arrives in milestone 12. `todo` marks unwritten code that still compiles |
| 6 | Float literals in scientific notation: `3.0e-4`. Landed in milestone 6. | Physics and graphics constants read as written |

### Portability rules

`sisu` already compiles for the machine it runs on: codegen asks LLVM for the
host triple and takes the data layout from it. Two rules keep it that way, so
that new targets stay cheap:

- From milestone 2, take sizes and alignments from the target data layout.
  Never write a pointer size as `8`.
- Runtime functions take and return only integers, `bool`, floats and
  pointers, never structs by value. How a struct is passed differs between
  x86-64, ARM64 and Windows. Clang applies those rules for C, but LLVM does
  not, so `sisu` would have to implement them for each target.
  `sisu_panic(msg, len)` already follows this rule. The runtime never builds
  or reads a Sisu object either; text crosses as a pointer and a length
  (ADR 0009).

## Early tooling

These help you learn from the compiler and read Sisu code. Each one is small,
so it does not wait for the later goals:

- One `sisu` binary with subcommands, as with the `go` and `zig` commands.
  One binary means the compiler and the build tool can never be different
  versions, unlike Cargo and `rustc`. Planned for milestone 2, it is done:
  the binary is `sisu`, and `sisuc` is gone.
  - `sisu build` writes the executable, with the old flags in any order.
  - `sisu run file.sisu [args]` compiles to a temporary executable, runs it
    and exits with its exit code.
  - `sisu check` and `sisu explain` replace `--check` and `--explain`.
  - `-e '<code>'` gives an inline program in place of a file.
  - `sisu --version --verbose` prints the commit, the host and the LLVM
    version.

  A build directory and `sisu clean` wait for separate compilation (see
  "Modules"), when per-file objects are worth keeping. Before that,
  `sisu run` can keep the executable it builds, so a script that has not
  changed starts without a build. The key must cover everything the executable depends on: the
  source, its path (panic messages print it), the build flags, and the
  compiler's commit, not only its version number. Scripts that drive other
  programs (ADR 0027) run often and change rarely.
  `sisu fmt` and `sisu lsp` are still later. No manifest at
  first: a single file, or a directory whose entry point is `main.sisu`,
  builds without one. A `sisu.toml` arrives only when a project needs
  dependencies.
- A `-O2` flag, added in milestone 2. It runs LLVM's `default<O2>` pass
  pipeline in place of `mem2reg`, both for `--emit ir` and for the
  executable. Without the flag, only `mem2reg` runs, as in milestone 1.
  Comparing the IR with and without the flag shows what the optimizer
  removes.

  `-O3` takes the same place and runs `default<O3>`, to try LLVM's extra
  passes on a program and to compare with clang's `-O3`. It adds non-trivial
  loop unswitching, argument promotion, call-site splitting and a higher
  inlining threshold to O2; vectorization already runs at O2. The extra
  passes cost compile time and code size and often gain nothing, so the
  tests and benchmarks stay at `-O2`.
- `--emit ir-raw`, added in milestone 2. It prints one module before any pass
  runs, so the output is a valid `.ll` file for LLVM's `opt` tool. (`--emit ir`
  prints two modules, before and after the pass pipeline.) With `opt` you can watch
  the optimizer one pass at a time, with no further compiler code:
  - `opt -S -passes='mem2reg,simplifycfg,instcombine' x.ll` runs the named
    passes in order.
  - `--print-changed` prints the IR after each pass that changed it.
  - `-passes=dot-cfg` writes each function's control-flow graph as a `.dot`
    file for Graphviz.
  - `--opt-bisect-limit=N` runs only the first N passes, to find the pass
    that breaks a program.

  `opt` must be version 22, because an older `opt` may not parse the IR.
  `scripts/install-llvm.sh` does not keep `bin/opt`. Decide whether it should,
  checking the GitHub Actions cache limit first.
- A `--time` flag that prints how long each phase took: lexing, parsing,
  checking, codegen, LLVM's passes and linking. CI compiles a large generated
  `.sisu` file with it, so a change that slows the compiler shows up in the
  change that made it.
- A TextMate grammar for syntax highlighting in VS Code, from milestone 3,
  once classes and arrays fix most of the syntax. It is one JSON file and
  needs no compiler changes.
- ARM64 Linux and ARM64 macOS as hosts work: `scripts/install-llvm.sh` picks
  LLVM's `Linux-X64`, `Linux-ARM64` or `macOS-ARM64` build by `uname -s` and
  `uname -m`. CI's "Test (ARM64)" job runs the tests on an `ubuntu-26.04-arm`
  runner and "Test (macOS)" on a `macos-26` runner, on each push to `main`.
  macOS has no Valgrind and no ASan run, so leaks are checked on Linux. On
  macOS, the `--rc-checks` run finds a retain or release of a count below 1,
  and an object still live at exit. It also finds a read of a moved-out string, class or array
  local. The tests that need `/dev/full`, GNU ld or gcc run only on Linux. LLVM publishes no
  build for Intel Macs.
- A `--leaks` build mode that finds reference cycles (ADR 0008). The runtime
  records each live allocation with the place it was made. When `main`
  returns, every object still alive has leaked. Codegen emits, only in this
  mode, a function per class that names the class and lists the objects its
  fields point at, and the runtime calls it to print each cycle:
  `Node` at `tree.sisu:14:16`, `.parent` back to the first `Node`. The runtime
  never reads an object's layout itself (ADR 0009), and a normal build pays
  nothing. Valgrind reports the lost bytes but not the class or the field.

## Fuzzing

The compiler is fuzzed in two stages:

1. Front-end crash fuzzing. Done. A libFuzzer target feeds arbitrary bytes to
   `sisu check` and fails on a panic, a stack overflow, a timeout or an
   out-of-memory, or on a malformed span or fix in the report. An input that
   checks clean is also compiled, and fails when LLVM rejects the module. CI runs it
   nightly; [development.md](development.md#fuzz-the-front-end) covers it.
2. Wrong-code oracles. Done. A second target generates well-typed programs
   from the input bytes, builds each at O0, at `-O2` and with `--rc-checks`,
   runs them, and fails when the builds disagree, a build dies by a signal or
   leaks on a normal exit, a rewritten copy prints something else, or an
   integer answer the generator worked out is wrong. CI runs it nightly;
   [development.md](development.md#fuzz-generated-programs) covers it. Two
   oracles are deferred: a reference interpreter, until the pairs and known
   answers stop finding bugs, and runs under Valgrind, which `--rc-checks`
   and signal detection stand in for first.

## Proposed milestones 9 to 12

| # | Milestone | Done when |
| --- | --- | --- |
| 9 | Closures and lazy iterator methods (`map`, `filter`, `count`, `sum`), plus a `filter_some`-style method on `[T?]` | Closures first: a function that takes an `(i64) -> bool` runs with a closure that captures a local. Then `words.filter(w => w.len() > 3).count()` runs |
| 10 | Named arguments, default parameters, and `p as name` to bind a whole sub-pattern (structs landed in ADR 0046) | Named arguments and default parameters work cleanly |
| 11 | Modules, `pub` visibility, and a standard library written in Sisu (`Map`), including `os.env(name)`, `os.exit(code)`, and an `io` module with `read_lines()`, read-everything and `read_bytes()` | Modules first: a program of two files, each with a struct of the same name, builds and runs. Then a word-frequency tool reads like a Python script |
| 12 | Error handling: `T \| E` (`Result<T, E>`) and a `?` operator, in eight plan stages; the settled decisions are in [ADR 0051](adr/0051-a-failure-is-written-t-or-e.md) | File I/O code has no nested error checks |

Every milestone's "Done when" also includes generator rules for its features ([ADR 0033](adr/0033-every-language-feature-has-a-generator-rule.md)).

Order matters in these places:

- Milestone 7 comes before generics, because `Option` and `Result` are
  enums. Optionals still change twice: milestone 2 builds `T?` into the
  compiler, and milestone 8 turns it into shorthand for the library
  `Option<T>` (as in Swift). The syntax stays, so no program breaks. One
  thing must also stay: an optional class reference is a pointer that is
  null for `None` (see "Open decisions"). Optionals nest from milestone 8
  ([ADR 0024](adr/0024-optionals-nest.md)).
- Milestone 7 has both `..` and `..=` in `for` and in range patterns, as
  Rust does. `..` already leaves out its end in `for`, so Swift's `...` or
  Kotlin's inclusive `..` would change the meaning of existing loops.
- Milestone 8 comes before the standard library, which needs generic
  collections.
- Milestone 12 needs only enums and generics, so it can start as soon as
  milestone 8 is done, before closures and records. The standard library
  (milestone 11) then reports errors with `Result` from the start.
- Milestone 5 covers standard input, output and error, and the program's
  arguments. Their signatures never change: the
  end of input is `None`, not an error, and a failed read or write panics
  (ADR 0009). Opening, reading and writing files waits for `Result` in
  milestone 12, so no I/O signature changes later.

### mir

A mid-level IR between `tir` and LLVM IR, replacing architecture plan 4. Each
part is its own branch and PR. Part 1 runs before M8 part 2; parts 2 to 5
follow it, ahead of the rest of milestone 8.

1. The switch-over: `tir` lowers to mir, one pass places every count, codegen
   obeys, the certifier checks. Done.
2. Path-precise releases. Built; awaits its measured verdict.
3. Retain/release pair removal. Built; awaits its measured verdict.
4. Borrowed-parameter inference ([ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md),
   which replaces ADR 0012). Built; awaits its measured verdict.
5. Reuse of freed boxes
   ([ADR 0030](adr/0030-match-takes-its-scrutinee-apart.md)). Built; awaits its
   measured verdict.

Each step down from `tir` to LLVM IR is a
lowering: it rewrites a feature with simpler parts, so the stages below
never see it. Rust has the same split: its HIR is a desugared tree, close
to `tir`, and its MIR is a control-flow graph of basic blocks. Swift's SIL and
Zig's AIR sit at the same level. `tir` only records what the checker
understood; it does not optimize. Codegen emits LLVM IR from `mir`.

`mir` is worth its cost only for what LLVM cannot know: the language's
rules. General optimization (inlining, loops, constants) stays with LLVM,
which does it better. The first of these needs introduces `mir`:
- Reference-count elision: removing increment and decrement pairs that
  cancel out, which is why Swift has SIL. ADR 0029 removes the pair around
  an argument that its function only reads without it.
- Explicit count statements. Codegen once decided where to add and
  subtract 1 while it emitted LLVM IR, and a separate last-use pass had to
  repeat codegen's evaluation order by hand. In `mir`, lowering writes every
  retain, release and move as a statement, the ownership pass places the
  moves, and LLVM emission follows them.
  Debug builds of the compiler then check each function, as Swift's ownership
  verifier does: on every path, each owned reference is moved or released
  once, nothing is used after its release, and a borrow ends before its
  owner does. Valgrind and `--rc-checks` stay, because the checker cannot
  see the runtime or how LLVM IR is emitted.

Milestone 7 compiled `match` before `mir` existed: arms are tested in order,
straight into basic blocks, with backtracking for nested alternatives. `mir`
lowering keeps that scheme.

`--emit mir` prints it. Desugaring moves out of codegen into the
`tir`-to-`mir` step: `&&`, `||` and comparison chains are already branches in
`mir`. The name follows `tir`; `sil` would clash with Swift's.

### Benchmarks keep up

A milestone that adds a feature with a run-time cost adds a program under
`bench/features/`, or extends one, and adds its row to "What CodSpeed
covers" in [Benchmarks](benchmarks.md#what-codspeed-covers).
Otherwise its spec says why the feature needs none.

Each milestone also adds its new syntax to the generator of the large input
in `scripts/codspeed-prep.sh`, so that `check_large` and the builds see it.
A change to the generator shows as a step in `check_large`,
`build_large_20` and `build_large`, and the pull request says so.

The bench step of a pull request stays under 3 minutes, read from the job
log (see [Coverage and performance](development.md#coverage-and-performance)).
A benchmark that would push it over shrinks its input, or moves to
`codspeed-main.yml`, which runs only on pushes to `main`.

The first candidates:

- Done: `interp`, a small interpreter that parses program text into an enum
  tree, simplifies it and runs it, so string scanning, box reuse and `match`
  dispatch are measured together, as a real tool uses them.
- Done: `interfaces`, a generic function called through a bound at two
  conforming classes, and an associated type read through a bound.
- Done: `show`, which prints an enum tree and an array of enum values, and
  compares arrays of a class through a written `Eq`.
- 8: a generic container used at two types.
- 9: an iterator chain next to the same loop written by hand, with both
  printing the same result, so the cost of the chain shows.
- 10: comparing and printing records. Two programs shape them: a request
  handler that parses fields into a record and prints a reply, the inner
  loop of a service (ADR 0027); and an array of records with string fields,
  run once with short strings and once with long ones, so small-string
  optimisation has data.
- 11: word frequency with `Map`, run on short and on long words; `strings`
  grows into it. An LRU cache, a `Map` plus a list of class objects with
  `weak` back links, is the worst case for reference counting. A
  breadth-first search over a graph held as `[[i64]]` measures uniqueness
  and bounds checks on nested arrays.

A program that also gets ports for the tables in
[Benchmarks](benchmarks.md) runs at three input sizes, so a cost that grows
faster than the input shows, and reports the size of the data it holds next
to its peak memory. The set includes programs Sisu is expected to lose, such
as the LRU cache, and a control where every language should tie, so a gap
there points at the harness. For a new program with linked nodes, such as
the LRU cache, the Rust port uses a `Vec` and indices, as Rust programmers
write such code; binary_trees keeps its `Box` port.

### The growing proof program

Status: agreed 2026-10-14; it starts in milestone 8, not 7 (the user's
decision, 2026-10-15). Each milestone's proof program is a few dozen
lines, too small to show what goes wrong at size: error handling that
nests, awkward module boundaries, missing collection methods, slow builds.
So from milestone 8 on, one program grows with the language: Sisu's own
lexer, written in Sisu, and later its parser. It turns the self-hosting
stretch goal into steps.

- Milestone 8 starts it, with tokens as an enum and the lexer over the
  `chars()` of its input, read from standard input (milestone 5). It waits
  for generics and interfaces, which make the token type and its printing
  read well. Done in milestone 8, part 7: `selfhost/lexer.sisu` exists, and
  the tests check it (see "The growing proof program" in
  [Developing Sisu](development.md#the-growing-proof-program)). It uses
  generics (`Stack<T>` over a linked class, `take_while<C: CharClass>`) and
  interfaces (`CharClass`, the generated `Display` of `Kind`).
- From then on, a milestone is done only when the program uses its feature
  where the feature fits: generics and interfaces (8), closures and iterator
  methods (9), records (10), modules (11) and `Result` for lexer errors (12).
  A feature that reads badly in the program is changed while its milestone
  is still open.
- The check is built in: for each `.sisu` file in the compiler's tests that
  lexes without errors, the program prints the same tokens as
  `sisu build --emit tokens`. The parser, once it exists, is checked against
  `--emit ast` the same way.
- Milestone 8's spec settles where the program lives and how the tests run
  it.
- The lexer in Sisu found these gaps. Each has a `// gap:` comment in
  `selfhost/lexer.sisu` at the workaround, and the program changes when the
  gap closes:
  - Milestone 11: `char` classification (`is_ascii_digit`,
    `is_ascii_alphabetic`, ...) in the prelude, as Sisu code. The lexer tests
    ranges of `char` until then.
  - Milestone 11, then 12: `os.exit(code)` (milestone 11) and `main` that
    returns an error (milestone 12). The lexer sets no exit code, so it panics
    with exit code 101 where it cannot go on.
  - Milestone 10: tuples. `match (brace, resumed)` replaces the nested `if`s
    of the lexer.
  - Milestone 10: default parameters. When the parameters of a constructor
    can have defaults, `fresh()` lists only the fields that differ.
  - Milestone 11, part 2 (collections): the `@discardable` attribute, which now
    has its foundation ([ADR 0055](adr/0055-attributes.md)). It lets
    `text.next()` stand alone, without `let _ =`.

CodSpeed has two benchmarks of the lexer (done in milestone 8, part 7):
`selfhost_lexer` runs the lexer on a fixed input of `.sisu` source, whose
output prep checks against `sisu build --emit tokens`, and
`build_selfhost_lexer` builds the lexer at `-O2`. The focused
benchmarks stay, because the program changes in every milestone, and its
numbers compare only between commits that leave it unchanged.

## Dependencies and parallel work

A milestone's number names it; its prerequisites, not its number, fix when
it can start. Work whose prerequisites are done can be built in parallel,
each on its own branch. Several milestones split into parts with different
prerequisites, so a part can start long before the rest.

Parallel branches that touch the same compiler stage conflict when they
merge, even when their designs are independent. Milestone 4's hexadecimal
literals and milestone 6's floats both change the lexer's number scanner,
for example. Land the smaller one first.

### Prerequisites

"Decision" means an entry in "Open decisions" that the milestone spec must
settle before work starts.

| Work | Needs | Unblocks |
| --- | --- | --- |
| Milestone 4: strings | Done | 5, `panic("msg")`, `Display` in 8, the proof programs of 6 and 9 |
| Milestone 5: standard streams and arguments | 4 | The word-count tool |
| Milestone 6: floats and conversions | None | Float formatting in `"{x}"`; its Mandelbrot proof printed text, so it landed after 4 |
| Milestone 7: enums and `match` | Done | 8, 12 |
| Milestone 8: generics and interfaces | Done | 12, iterator methods (9), generated conformances on request (10), the standard library (11) |
| Slices: range indexes, `first`, `last`, `get` | 8 | `mut` parameters (step 1), milestone 9 |
| Milestone 12: `Result` and `?` | 7, 8 | File I/O, the standard library (11), concurrency |
| Milestone 9: closures and function types | Slices. Decisions: closure syntax, argument labels, `return` inside a closure | Iterator methods (9), concurrency |
| Milestone 9: lazy iterator methods | 8, slices, closures | The standard library (11) |
| Milestone 10: named arguments, default parameters | Decision: argument labels | Tuple/newtype work |
| Milestone 10: tuples, newtypes | 4 for `print`. Decisions: argument labels (structs landed in ADR 0046) | Generated conformances on request, tuple patterns in closure parameters (9) |
| Milestone 10: generated conformances on request | 7, 8, structs. Decision: equality and hashing | `Map` keys of user types (11) |
| Milestone 11: modules and `pub` | Keywords reserved, a build of more than one file | The standard library (11), opaque types (11) |
| Milestone 11: standard library in Sisu | 8, 12, iterator methods (9), modules | Concurrency |
| Concurrency | 8, 9, 11, 12 | |

### What can start now

With milestones 1 to 8 done, each of these tracks can run beside the others
once the decisions it needs are settled:

- **Decisions**: every entry in "Open decisions" is design work with no
  code. Settle the shared ones first, because several tracks build on each:
  what is left of argument labels (records and named arguments), closure
  syntax for closures, and values with fields for records.
- **Closures**: closures and function types from milestone 9 (`weak` fields were
  superseded by [ADR 0046](adr/0046-structs-replace-classes.md)).
  milestone 9. A function type names concrete types, such as
  `(i64) -> bool`, so closures need no generics.
- **Calls**: named arguments and default parameters from milestone 10.
- **Modules**: modules and `pub` from milestone 11, after the keywords are
  reserved and `sisu` can build more than one file. A program of one file
  still builds with no `import`.
- **Small additions** from the table above, each a branch of its own:
  `let mut` replacing `var` (land it first: it touches every test program),
  reserved keywords, `const`, `_`, hexadecimal literals, block expressions
  and `todo`. All but `todo` landed in milestone 4, stage 1; `todo` landed
  with `panic("msg")` in milestone 5, stage 1, so `@test` functions can panic.
  Scheduled right after milestone 6: tests in the source file, ordinary
  functions marked `@test`, with a built-in `assert`
  ([ADR 0055](adr/0055-attributes.md)). A normal build drops `@test` functions;
  `sisu test` builds one test binary and runs each `@test` function in its own
  child process. A `sisu verify` gate checks warnings, skips, assertions,
  `--rc-checks`, ASan on Linux, and diff-scoped coverage
  ([ADR 0058](adr/0058-tests-run-in-isolated-processes-with-compiler-coverage.md)).
  Tests sit next to the code, as in Rust and Zig, with no test module, and the
  compiler's own `tests/run` cases can use `assert`.
- **Tooling**: everything under "Early tooling", and from "Later and stretch
  goals" parser error recovery, the lints whose features exist, linking with
  `lld`, and debug info.

Milestone 8 is done, so milestone 12 and the Sisu prelude can start,
iterator methods once closures are done too, and generated conformances on
request once records are done too. The standard library comes after them, and
concurrency last.

### Smaller additions to milestones 8 to 11

Each is small once its milestone's main feature exists:

- Milestone 8: type aliases, `type Index = Map<string, [i64]>`. An alias is
  another name for the same type, so it adds no type safety; for a distinct
  type, use a newtype (milestone 10). Done in milestone 8, stage 9. An alias
  of a class or an enum builds values as the type does: `P(x: 1.0, y: 2.0)`
  with `type P = Point` is a `Point`, and `E.Num(1)` with `type E = Expr` is
  an `Expr`.
- Milestone 8: `dbg(x)`, which prints `x` with its file, line, column and
  source text on standard error and returns `x`, so it can wrap any expression
  while debugging. Done in milestone 8, stage 6. It shows a class one level
  deep, and lays a value out as `{x:#}` does.
- Milestone 8: `Eq` and `Ord` interfaces in the prelude; milestone 11:
  `Hash`, with `Map` and `Set`. `Map` keys need `Hash`, and `sort` needs
  `Ord`. `Hash` has the shape
  `interface Hash: Eq { fn hash(self, h: mut Hasher) }`, which is Swift's
  `hash(into:)`: a type feeds its fields to the runtime's `Hasher`. Classes
  and `f64` get no `Hash` (see "Open decisions").
- Milestone 8: a prelude written in Sisu, compiled with every program before
  modules exist. Done in milestone 8, stage 7: `i64`'s `min`, `max` and
  `clamp`, array `sum` on any number type, and array `contains` on any element
  with `Eq` are Sisu code in the prelude. They live in `extend` blocks of
  built-in types that only the prelude may write. A prelude function takes its
  caller's location, so a panic in it names the user's call. The string
  methods (milestone 4) are still built into the checker and codegen. What
  depends on a value's layout, such as an array's length, element access and
  allocation, stays built in, and so do `f64`'s math methods (ADR 0017). So
  do `print` and `eprint`, which the compiler lowers by type. Milestone 11
  turns the prelude into the standard library's first module.
- Milestone 8: two data-oriented changes, ordered around generics (agreed
  2026-10-14, revised 2026-10-16). Interned types now come first in
  milestone 8, before generics, so that generic types are built on the
  handle from the start; niches arrive with `Option<T>` in stage 3.
  `Option<T>` stores `None` as a value `T` can never hold, so `char?`
  becomes an `i32` with `0x110000` for `None` (8 bytes to 4) and `bool?` an
  `i8` with 2. One rule covers every `Option`-shaped enum; `char?` gets no
  special case before it, since milestone 7's enums take no niche. `i64?` and
  `u8?` have no spare value and keep `{ i1, T }`. A `None` sentinel never
  reaches the runtime: printing decodes it first. Interned types (done in
  milestone 8 stage 1): `tir::Type` is a 4-byte handle into one table, as
  `Symbol` is for names, so copying, comparing and hashing a type cost an
  integer operation. Monomorphization multiplies the types the checker
  builds, so `Type` became a handle before generics, and generic types are
  designed on it once.
- Milestone 9: `for` over any iterator. Milestone 3's `for` lowers to a loop
  over an array or a range. An iterator `for` lowers to a loop that calls
  `next()` until it returns `None`, before `mir` is built, so a
  `break` or `return` inside it still releases what the loop holds. A range
  then becomes a value that can be passed and stored, so the glossary's
  "range" entry changes with it.
- Milestone 9: iterator `sum` over `i64` items needs a
  `where Item == i64`-style constraint or a per-type built-in, since
  milestone 8 has no `where` clauses.
- Milestone 9: function types, written `(i64, i64) -> i64` as in Swift and
  Kotlin. A named function and a closure have the same type, so a function
  can take, return and store either. A closure that captures nothing is a
  function pointer: codegen passes it a null environment. There is no split
  into Rust's `Fn`, `FnMut` and `FnOnce`, because reference counting keeps
  the captured values alive. A closure captures by value, so it gets a copy
  of a record or an array (ADR 0007), and assigning to a plain capture is a
  compile error. Swift and Kotlin share a captured variable, which is
  hidden shared state; only Swift's capture list copies one. Sisu shares one
  only when the capture list says so (decided 2026-10-29). In
  `tree.walk([mut count] n => count += 1)`, removed by
  [ADR 0046](adr/0046-structs-replace-classes.md): a closure captures a copy.
  A callback gets its state as a `mut` parameter or returns it.
- Milestone 9: a closure that does not escape needs no box. A closure passed
  as an argument and never stored, returned or captured ends with the call,
  so its captured values can stay in the caller's frame with no allocation
  and no count updates. A closure captures by value, so a program cannot tell
  the two apart: this is a `mir` optimization, not syntax. Swift marks the
  closures that escape with `@escaping`; Sisu needs no mark.
- Milestone 9, once tuples (milestone 10) exist: patterns in closure
  parameters, so a closure can take a tuple apart. A tuple pattern keeps its
  own parentheses, as Rust writes `|(k, v)|`: `entries.map(((k, v)) => k)` takes one tuple apart, and
  `(k, v) => k` always has two parameters. The meaning is in the syntax, so
  a reader does not need `map`'s signature to know which it is.
- Milestone 10: structs replaced planned records in
  [ADR 0046](adr/0046-structs-replace-classes.md). A struct's fields take no
  `mut`, and a `mut self` method changes its receiver in place.
- Milestone 10: generated conformances on request. A struct or enum that lists
  `Hash` or `Ord` (`struct Point: Hash`) gets compiler-written methods from its
  fields in order. This works like Swift's `Hashable` and `Comparable`. If a
  field lacks the interface, the error stands on the declaration, not on a
  distant `Map` key. `==` and `print` need no declaration: a
  copyable struct, enum or tuple has them when its fields do. Function values
  have neither until "Equality, hashing and order" decides otherwise. The list
  is fixed by the compiler: this replaces derive macros, not user code
  generation.
- `mut self` requirements in interfaces (built with structs, part 2). A
  struct or an enum meets one with `mut self` or with plain `self`, as in
  Swift.
- Milestone 8: Array `push`: a built-in that grows the block in place when
  nothing else holds it, doubling its capacity when full, and copies it first
  when it is shared (ADR 0007). The other methods that change an array take
  `mut self` (ADR 0011) once methods with `mut self` arrive. `xs?.push(x)` writes an
  optional array in place when it holds one, and runs nothing when it does not.
- Milestone 10: a copy of a record with some fields changed,
  `Point(..p, y: 0)`, as Gleam writes it and as Kotlin's `copy(y = 0)` does.
  It also builds a labeled enum variant from a bound one, which is how a
  payload changes (see "Values with fields"):
  `if let p: Page = doc { doc = Page(..p, title: "New title") }`. The pattern
  that binds the whole payload is settled with "Argument labels". Label
  shorthand, `area(width:, height:)`, passes the local variables of the
  same names.
- Milestone 10: default parameters, as in Kotlin. Only trailing parameters
  take a default, and a named argument can skip one. The default expression
  runs at each call, never once as in Python. At first a default cannot
  refer to an earlier parameter.
- Milestone 10: tuples, for returning more than one value. A tuple is a
  record with no name: a value with the same layout, and the same type
  wherever it is written. Its elements can have names, written name first
  like parameters, `(q: i64, r: i64)`, or none, `(i64, i64)`. The names are
  part of the type, so `(q: i64, r: i64)` is not `(a: i64, b: i64)`.

  ```
  fn divmod(a: i64, b: i64) -> (q: i64, r: i64) {
      (a / b, a % b)
  }

  let res = divmod(7, 2)
  print(res.q)
  let (q, r) = divmod(7, 2)
  ```

  A literal without names, such as `(a / b, a % b)`, is accepted where the
  checker already knows the tuple type. `.0` and `.1` read an element by
  position, named or not. `let` and `for` take a tuple apart by position,
  so `for (key, value) in map` works whatever the names are. A tuple has
  `==` and `print`, and `Hash` and `Ord` when every element has them; it
  declares no interfaces and has no methods. Use a record once the value
  has a meaning of its own, or once a public API passes it around.
- Milestone 10: newtypes, as in Rust. A single-field struct such as
  `struct UserId(i64)` is a distinct type. Passing an `OrderId` or a plain
  `i64` where a `UserId` is expected is a compile error. Because structs are
  values ([ADR 0046](adr/0046-structs-replace-classes.md)), it has zero
  run-time cost: no heap allocation and no extra reference count. The compiler
  passes and stores it as its inner field, as Rust's `#[repr(transparent)]`
  does. Generics are monomorphized (milestone 8), so it is never boxed. It
  gets `==` and `print` like any struct, and supports opt-in forwarding for
  `Ord`, `Hash`, and fixed arithmetic operators (see "Operators on newtypes").
  With milestone 11's opaque types, a private field keeps construction inside
  the module, such as `Email.parse(s) -> Email?`. After milestone 12, struct
  `where` invariants enforce value rules across the whole program. A newtype
  over an array or string still counts that reference, as the field alone
  would.
- Milestone 11: opaque types. The type is `pub`, but a private field makes
  it impossible to build or take apart in other modules, so they must build
  it through a function that checks the value.

### Modules (milestone 11)

[ADR 0035](adr/0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)
records the design. Part 1 is modules and `pub`; part 2 is the standard
library.

- One file is one module, and its path from the root names it:
  `report/table.sisu` is `report.table`. A parent file needs no
  `mod table` declaration, as in Rust. A folder is a package, and its front
  door is `pkg.sisu`: `cli/pkg.sisu` is the module `cli`. A folder is not a
  Go-style package: in Go, a file uses names from sibling files without
  importing them, so it cannot be read on its own.
- The root is the entry file's folder, and the program is the entry file and
  each file that its imports reach. A file that nothing imports is not read.
  `std` is a root of its own and always means the standard library.
- `import report.table` lets code call `table.render(t)`.
  `import report.table.{Table, render}` brings those names in without a
  prefix, and `as` renames. The braces name items only. A submodule needs its
  own import.
- Names, fields and methods are private to their module unless marked `pub`;
  `pub mut` lets other modules assign a field. A `pub` type with a private
  field can be built and taken apart only in its own module. A record's
  generated `Display` prints its `pub` fields, then `..` when it has a
  private field, so `print` of it shows no private field (decided
  2026-10-29). `dbg` and a hand-written `Display` still show them.
- A conformance lives in the project that declares its type, its interface
  or an argument of its interface, as Rust's orphan rule asks. The rule
  covers the built-in types too. A plain `extend T`, and a
  conformance that replaces a generated one, live in `T`'s module.
- `sisu check` of an entry file with no `main` checks it as a library: no
  missing-`main` error, and an unused `pub` item does not warn (decided
  2026-10-29). `sisu run` and `sisu build` still need `main`.
- Modules may import each other in a cycle. The checker sees the whole
  program at once, with one scope per module, so this costs nothing.
- Codegen splits the whole program into codegen units by size, not by module
  ([ADR 0045](adr/0045-codegen-units-split-by-default.md)). Each generated name,
  the reference-count helpers too, carries its module path, so two modules
  with a class of the same name do not clash. `main` keeps its name.
- Separate compilation and build caching wait until `--time` shows builds
  are slow. Then a cache needs a stable assignment of functions to units,
  such as one unit per Sisu module (ADR 0045). Inferred ownership
  ([ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md)) and
  monomorphized generics need the whole program, so a cache key must cover
  more than one file's source.
- A small prelude is visible in every file without an import, and no module
  may declare a prelude name.
- Later, with projects: `sisu.toml`, path and Git dependencies chosen by
  minimal version selection, a lock file of hashes, and script dependencies
  in a `---` fence at the top of a file (see "Packages" in "Gaps before
  production").

## Concurrency (after milestone 12)

Status: proposal, 2026-10-10, revised after a review by gpt-6.1-sol. The
memory model is ADR 0010 (proposed). The model gets a design session of its
own before a spec (the user, 2026-10-29), and this section is input to that
session, not a decision. The session takes two findings from the
2026-10-29 review. First, an accepted socket cannot cross into a task, so
the usual server loop that accepts and then spawns does not compile
(ADR 0027's third program). Second, large read-only data is copied into
each task until `Shared<T>` exists. Concurrency needs generics for
`Channel<T>` (milestone 8) and closures for `spawn` (milestone 9).

The model takes isolation from Elixir and typed channels from Go:

- **Tasks share no objects (ADR 0010).** Every value that crosses into another
  task is copied: a `spawn` capture, a `send`, a `join` result. Channel and
  task handles are shared. A value that cannot be copied, such as a file
  handle, is a compile error. Reference counts stay non-atomic, and data races
  cannot happen.
- **Typed, bounded channels.** `Channel<T>(capacity: n)` with `send`, `recv`,
  `close` and `for x in ch`. A full channel makes `send` wait, so a fast
  producer cannot fill memory.
- **Actors are a library pattern, not a language feature**: a task that loops
  over a channel of enum messages with `match`. Its state lives in that one
  task and needs no lock.
- **Structured tasks.** `scope(s => { s.spawn(...) })` ends only after every
  task it started has ended, as with Kotlin's `coroutineScope`, Swift's
  `TaskGroup` and Rust's `thread::scope`. No task outlives its scope, and
  `join()` returns the task's result.
- **One OS thread per task.** The runtime starts it with Rust `std::thread`
  and builds channels from `Mutex` and `Condvar`. Following the portability
  rules, runtime functions take and return only pointers and integers.
- **A panic ends the whole program**, as `sisu_panic` does today.

```rust
fn main() {
    let lines = Channel<string>(capacity: 100)
    let total = scope(s => {
        s.spawn(() => {
            for line in read_lines("big.txt") { lines.send(line) }
            lines.close()
        })
        let mut workers: [Task<i64>] = []
        for _ in 0..4 {
            workers.push(s.spawn(() => {
                let mut words = 0
                for line in lines { words += word_count(line) }
                words
            }))
        }
        workers.map(w => w.join()).sum()
    })
    print("words: {total}")
}
```

How it uses the machine:

- **CPU-bound work** wants about one task per core (`cpu_count()`). Linux
  spreads the threads across the cores, so the work runs in parallel.
- **A blocked task** sleeps on a condition variable and uses no CPU.
- **Thousands of tasks are practical, not millions.** Rust gives each thread
  a 2 MiB stack by default, but that is address space: only the pages a task
  touches use memory. Measured on Linux with Rust `std::thread`
  (2026-10-10): starting and joining a thread takes about 30 µs, and 1,000
  waiting threads use about 11 KB of memory each. The cost of copying a value
  is not yet measured.

The copy follows ADR 0010. Codegen copies each counted part, using one visited
map per crossing so shared blocks keep their shape. A move-only value crosses
by a move ([ADR 0046](adr/0046-structs-replace-classes.md)).

The spec must settle these before work starts:

- **Closing a channel.** Queued messages are still received after `close`.
  Decide what `send` after `close` and a second `close` do, and who may close:
  separate sender and receiver handles, as in Rust, prevent a receiver from
  closing by mistake.
- **Order.** Messages arrive in the order their `send` calls succeeded.
- **Leaving a scope early** through `return` or `?`. Decide whether the scope
  waits for its tasks or cancels them. Cancellation can only be cooperative,
  at a channel wait; forcing a thread to stop is unsafe.
- **`join`.** `join() -> T` now. When a task can die alone on a panic, add
  `try_join() -> Result<T, Panic>`, so no program breaks.
- **What crossing means** for a closure that captures closures, for an
  iterator, and for a value in a top-level `const`.
- **Lazy iterators.** Milestone 9's `map` is lazy, so mapping `s.spawn` over
  a range and then `join` over the result would start each task and join it
  before starting the next. The example collects the handles first for that
  reason.

The work splits into three milestones: copying across tasks; tasks and
scopes; channels. The tests cover shared objects and cycles in a copy,
closures inside closures, messages freed while still queued, a `close` racing
with `send`, every way to leave a scope, and results passed back by `join`.

Later, each with its own design:

- `select` over several channels, and timeouts.
- A task that dies alone on a panic. That needs a way to leave its frames and
  free its objects, and channels and files it holds must be cleaned up. A
  memory arena per task frees memory but cleans up nothing else.
- `Shared<T>`, for deeply immutable data read by many tasks without copies.
  The whole object graph must be safe to share, not only its root.
- Many tasks on a few threads (M:N), as in Go. Task and channel semantics do
  not depend on which thread runs a task, but blocking C calls, thread-local
  state, stack limits and loops with no yield point all behave differently,
  so this is not a drop-in change.
- A deadlock report when every live task waits on a channel, `join` or
  `scope`. Nothing outside the program can wake such tasks, but the check
  must run under the runtime's lock, and a task waiting for I/O or a timer
  does not count.
- `Mutex<T>` and atomics. Defer them: tasks share no mutable data.

## Later and stretch goals

These do not make code nicer to write, so they wait:

- C FFI ([ADR 0060](adr/0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md),
  proposed): `extern fn` calls libc or a C library. Module-level
  `import unsafe` and exact per-call `unsafe` gate every raw call, with no
  `unsafe` blocks. A C pointer is a typed opaque `CPtr<T>` with no arithmetic
  and no dereference. A standalone binding generator writes checked-in `.sisu`
  bindings from C headers. Basic I/O does not need it: the runtime owns that
  (ADR 0009).
  - A struct's memory layout is unspecified: codegen orders its fields by
    alignment, largest first, so that less padding sits between them. A value
    struct that must match a C struct uses `extern struct` to keep fields in
    declared C order. That preserves [ADR 0055](adr/0055-attributes.md), which
    forbids attributes from changing layout. That choice serves the FFI and
    costs the padding back, the cost ADR 0006 asks a language-level choice to
    name.
- Linking with `lld` (`-fuse-ld=lld`) when it is installed, because linking
  time grows with the program. `--linker lld` (or `bfd`, `gold`, `mold`)
  chooses the linker by hand; the default is still `cc`'s.
- Parser error recovery, so a syntax error does not hide the next one.
- A fixed-size inline array: its length is part of its type, and it is stored
  inline (on the stack, or inside the object that holds it) with no header, no
  count and no heap block. Its type is written `FixedArray<T, N>` (the user's
  decision, 2026-10-17), after Swift's `InlineArray<3, i64>`, so the growable
  `[T]` stays the one type called an array. Its literal syntax is open: Rust's
  `[i64; 3]` would clash with today's `[x; n]` making a `[T]`. A built-in
  literal length needs no const generics; generic code over the length does.
  Build it when a benchmark shows the heap `[T]` costs too much.
- Slices, `xs[a..b]` (the user's decision, 2026-10-17; built before
  milestone 9, see the milestones table): there is no `Slice` type. A range
  index gives a `[T]` that shares the block of its parent. A write or a trim
  copies it ([ADR 0042](adr/0042-a-slice-shares-its-block.md)).
- More lint checks as compiler warnings, as in Go's `vet` and `rustc`'s
  built-in lints, with no separate tool and no configuration file.
  The checker warns about dead code after jumps, unused `let mut`, and
  unconditional recursion. It also warns about unchanged `while` conditions and
  unused items, locals, parameters, fields, and variants. A name starting with `_`, such as `_score`, is exempt from the
  unused-name warnings, as in Rust and Gleam. Comparing a value that is not
  optional with `None` is an error. Still to come:
  - an unused import, which waits for milestone 11;
  - `.0` or `.1` on a tuple outside a short closure, suggesting element
    names or `let (a, b) = ...`.

  An attribute such as `@allow(unused)` could later silence one declaration.
- Debug info (DWARF), so `gdb` steps through Sisu source. Stepping does not
  enter runtime functions such as a reference-count update, as Mojo keeps
  the debugger out of its built-in operators.
- Borrowing every counted parameter. Built as part 4 of mir
  ([ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md)), which
  replaces ADR 0012 (borrow only `self`, never built); it awaits its measured
  verdict. The compiler infers it, as Lean 4 ("Counting Immutable Beans") and
  Roc do. A parameter is borrowed unless its function consumes it: stores it,
  returns it, passes it to an owned parameter, or assigns it to a named local,
  which keeps ADR 0007's handover to a `let mut`. The result is one flag per
  parameter, and the ownership pass never moves a borrowed parameter. A `for`
  over a place that cannot change, and a `match` on a binding of a borrowed
  `match`, keep the parameter borrowed. Among the limits that remain: a
  function called through a closure keeps owned parameters.
- Reusing a box in `match`. Built as part 5 of mir
  ([ADR 0030](adr/0030-match-takes-its-scrutinee-apart.md)); it awaits its
  measured verdict. Milestone 7 boxes the enum fields that close a cycle. When
  a `match` takes apart the last reference to a box, and its arm builds a box
  of the same enum type, as `Add(l, r) => Expr.Add(simplify(l), simplify(r))`
  does, the new box is built into the old one's block in place of a
  `sisu_free` and a `sisu_alloc`. Koka (Perceus) and Roc call this reuse. Enums
  have no identity, so a program cannot tell. Classes stay out, because `is`
  sees identity. The arm's commit moves the fields out of a box with count 1
  and keeps the block as a reuse token, which an arm that builds nothing frees
  on every exit; a shared box gives no token. A parameter whose `match` would
  reuse its box stays owned in part 4's inference when that `match` holds the
  parameter's last mention and is in no loop (narrowed in #145), which is what
  lets `tree_rewrite` allocate nothing after its first tree. Two cases are
  deferred.
  An arm whose `|` alternative binds a counted name or tests a box keeps the
  copying commit. A boxed `F?` binding is copied before the take-apart, so its
  box is never reused, and the rest of its arm still moves.
- Handing over an array held in a field or an element. The last-use rule
  moves only locals, so `self.cells = step(self.cells)` and
  `grid[i] = f(grid[i])` share the array with the call, and the first write
  inside it copies the whole array. Step 2 of the `mut` parameters work does
  it ([ADR 0043](adr/0043-mut-parameters-copy-in-and-out.md)). A `mut`
  argument, `step(mut self.cells)`, is copied in and out. The compiler takes
  the array out of the place for the call when nothing else reaches it during
  the call. A `mut self` method called on a field,
  `obj.pos.move_by(1, 2)`, has the same meaning (ADR 0011). Until step 2,
  `exchange(mut self.cells, [])` takes the array out and leaves `[]` (decided
  2026-10-29).
- Proving uniqueness at compile time. Roc's Morphic analysis follows each
  array through the whole program to prove that a write holds the only
  reference, so the write needs no count check. A loop now makes its written
  arrays unique once before it starts (ADR 0021), which took the quicksort
  benchmark from 4.82 to 4.04 billion instructions and its fastest run from
  690 to 640 ms, against C's 610
  ([Benchmarks](benchmarks.md#quicksort-on-an-array-value)). One count check
  is left in each call of `quicksort`, before the partition loop. The
  analysis would remove that one and the checks of writes outside loops; no
  benchmark has measured what that gains.
- Removing bounds checks that LLVM keeps. On quicksort, removing by hand the
  bounds checks that codegen still emits took the time from 622 to 586 ms
  ([Benchmarks](benchmarks.md#quicksort-on-an-array-value)). `for j in lo..hi`
  indexes `a[j]` with no proof that `hi` is below the length. A first step is
  to find which checks LLVM keeps that a range fact about the loop would
  remove. A flag such as `--report-checks` can list them as an informational
  report. Each call to `sisu_panic_bounds` left after `-O2` still passes its
  source location. So `sisu` can report surviving lines without turning an LLVM
  heuristic into a compile error. A hard `@checkfree` proof belongs in the
  optional post-1.0 offline verifier over `--emit mir-json`. That keeps source
  compatibility independent of LLVM versions. The attribute form
  is settled ([ADR 0055](adr/0055-attributes.md)). Index types, which carry the proof
  that an index fits a given array, are rejected: an array is a value that an
  assignment can replace with a shorter one, so no index stays in bounds by
  its type alone.
- Link-time optimization with the runtime. Build `sisu-runtime` as LLVM
  bitcode and link it into the program's module, so LLVM can inline runtime
  calls such as `sisu_alloc` and `sisu_free`. The reference-count helpers
  (`@sisu_rc.*`) are already generated into each program, so LLVM inlines
  them today. On the binary_trees benchmark with glibc, a direct call to
  `malloc` ran no faster than `sisu_alloc`. With mimalloc, replacing `sisu_alloc`
  and `sisu_free` with direct `mi_malloc` and `mi_free` calls cut instructions
  by 31.8% and pinned wall time by 21.3% ([Benchmarks](benchmarks.md)).

  Bitcode ties two LLVM versions together. LLVM reads bitcode written by
  older releases, not newer ones, so `sisu`'s LLVM must read what the pinned
  Rust toolchain writes, and a test must prove it on each upgrade. Roc's
  builtins were Zig bitcode, so its LLVM had to follow Zig's. Generating the
  hot runtime functions as IR inside `sisu`, as the `@sisu_rc.*` helpers
  are, avoids the coupling.
- A formatter, `sisu fmt`, after milestone 7, once `enum` and `match` have
  fixed most of the syntax. It has one style and no options, as with `gofmt`
  and `zig fmt`. It must keep comments, but the lexer drops them today
  (`crates/sisuc/src/lexer/`). As `gofmt` does, the lexer would record each
  comment's span, and the formatter would write it back next to the nearest
  syntax-tree node. It keeps single blank lines between statements, found
  from the spans. Formatting twice must change nothing, and the formatted
  file must parse to the same syntax tree.
- A language server, `sisu lsp`, reusing the lexer, parser and checker.
- Windows. There is no `cc`, so `sisu` links with `link.exe` or `lld-link`.
  Programs are `.exe` files in the COFF object format. LLVM ships for Windows
  as an installer and a `clang+llvm` archive, so `llvm-sys` needs its own
  setup.
- Cross-compiling with `--target <triple>`. LLVM must initialize every target,
  not only the native one. The runtime must be built for the target
  (`cargo build --target`), and linking needs a cross linker and the target's
  system libraries.
- Calls to plain functions in a `const` initializer, for lookup tables. LLVM
  already folds constant arithmetic, so this adds expressiveness, not speed.
  Running the call through LLVM's JIT reuses codegen, so compile time and run
  time cannot disagree; a tree-walking interpreter would be a second copy of
  the semantics. Open points:
  - The JIT runs on the host, which can differ from the `--target`.
  - Only scalars at first, then strings. Heap objects would have to be
    serialized into globals.
  - No I/O at compile time, so builds stay reproducible.
  - A step or time limit, so a loop that never ends cannot hang the compiler.
  - Whether such functions are marked; see "Compile-time evaluation and
    reflection" in "Open decisions".
- `@inline` and `@noinline` on functions. They set LLVM's `alwaysinline` and
  `noinline` attributes, as codegen already sets `noreturn` on `sisu_panic`.
  An attribute alone changes nothing: without `-O2`, `sisu` runs
  `always-inline` before `mem2reg`. `default<O2>` inlines `alwaysinline`
  functions and respects `noinline`. Avoid an `inline fn` keyword, which in
  Kotlin inlines lambda arguments. `@inline` on a recursive function is not an
  error; the function may not be inlined. From milestone 9, calls through
  closures cannot be inlined. Shipped ([ADR 0055](adr/0055-attributes.md)).
- More patterns after milestone 7: array patterns such as `[first, ..rest]`.
  `p as name` is in milestone 10, beside
  records.
- Doc comments, `///` before a declaration. The lexer drops comments today,
  so they wait for the formatter, which must keep comments anyway, and for
  the language server, which can show them.
- Self-hosting: the Sisu lexer and parser written in Sisu. They start as
  the growing proof program from milestone 8 (see "The growing proof
  program"); a compiler written in Sisu stays a stretch goal.
- Struct `where` invariants (decided 2026-12-28; after milestone 12, once
  `T | E` and `const` evaluation exist). A single-field newtype or multi-field
  struct can declare a `where` invariant, such as `self.0 <= 100` or
  `self.start <= self.end`. Constant arguments check at compile time and
  reject invalid literals. Dynamic inputs return `T?` or `T | E`. Direct
  field writes are rejected, so `let mut` keeps the invariant intact. There
  is no SMT solver and no implicit subtyping. The spec settles the exact
  syntax, the dynamic return type (`T?` or `T | E`), allowed expressions, and
  whether `mut self` methods can re-check the invariant at exit.
- Function `requires` and `ensures` contracts (post-1.0, open; 2026-12-28).
  Keep function preconditions and postconditions as an optional offline
  verifier (`sisu verify` with Z3) to evaluate after 1.0. They are never
  toggleable run-time checks. Normal `sisu build` and `sisu check` do not
  depend on Z3.

## Gaps before production

Status: proposal, 2026-10-14. Milestones 1 to 12 give Sisu a complete
language, but not one ready for production use. Nothing in this section has
a milestone or a done-when test yet. Some items appear above under "Later and
stretch goals" with no date. Each gap gets a milestone once a definition of
1.0 says it is needed.

- **Target domain.** [ADR 0027](adr/0027-what-sisu-is-for.md) (proposed)
  answers it: general-purpose native software above the OS kernel, with a lean
  1.0 gate. Its three acceptance programs order the 1.0 gaps below: a
  file-processing tool, a script that drives other programs, and a small
  service. Its "Still to decide" lists the choices they need.
- **A language reference.** Milestone specs are not published, so the
  compiler and its tests define the language today. Users and tool authors
  need a reference that says what a program means, apart from what `sisu`
  happens to do. Write it a milestone at a time, not all at once before 1.0:
  each milestone adds its features. It has three layers for three readers: a
  tutorial by example; a reference that shows each feature with an example
  the tests compile and run, linked to the rule it shows; and a specification
  with the exact rules and a list of what is still open and what was
  resolved. The Tour and `docs/reference/` exist today. Under
  [ADR 0027](adr/0027-what-sisu-is-for.md), `docs/reference/` becomes the 1.0
  specification once every page joins [ADR 0050](adr/0050-reference-rules-have-ids-that-tests-name.md)
  rule IDs and a grammar page lands.
- **A stability promise.** Nothing says which programs keep compiling from
  one version to the next, how a feature is deprecated, or whether Sisu has
  editions as Rust does. Sisu has no users yet, so this costs little now and
  much later.
- **C FFI.** It is a stretch goal above. Without it, Sisu cannot call SQLite,
  a TLS library or an OS API that the runtime does not wrap. Under ADR 0009
  each OS feature is runtime code in Rust, which does not scale to a full
  standard library. WebAssembly in a browser is the same design with
  another host: there is no standard output, so a program imports JavaScript
  functions and exports its own through the `extern fn` that C uses, not a
  second mechanism.
- **Standard library scope.** Milestone 11 names `Map`, and
  milestone 12 brings files. Time, processes, directories, networking,
  regular expressions and JSON are not planned.
- **Platforms.** Sisu builds only for x86-64 and ARM64 Linux and ARM64
  macOS. Windows is a stretch goal.
  WebAssembly with WASI (`wasm32-wasip1`), run by `wasmtime`, is the cheapest
  new target: LLVM 23 in `.llvm/23` has the backend, and reference counting
  needs nothing from the host. It needs cross-compiling (`--target`, a
  stretch goal above), a runtime built for the target without its Unix
  `SIGPIPE` handling, linking with `wasm-ld` in place of `cc`, and the test
  cases run under `wasmtime`. One task per OS thread (ADR 0010) does not
  carry over, because WASI threads are experimental.
- **Debug info and crash reports.** A panic prints its file and line but no
  stack trace, and `gdb` cannot step through Sisu source (DWARF is a stretch
  goal). Recursion that runs out of stack dies with `SIGSEGV`, exit code 139,
  not with a panic that names the line.
- **A language server.** It is a stretch goal above. It needs a parser that
  recovers inside a body, where today the parser reports one error per item
  (ADR 0013), and a checker that can rerun after one file changes. Both are
  expensive to add to a batch compiler later, so the front end should be
  shaped for them before modules (milestone 11) arrive.
- **Fast feedback.** Good developer experience needs an edit to reach a
  result quickly. Today every build checks the whole program and runs all of
  it through LLVM. Fast rebuilds need incremental compilation, where a change
  recompiles only what depends on it. It has three parts, each ordered by
  what `--time` shows:
  - Caching each module's object file, as "Separate compilation and build
    caching" under milestone 11 describes.
  - A checker that reruns only the items a change affects, as Rust's query
    system does. The language server above needs the same machinery, so
    design both together.
  - A development build that skips most of LLVM's work, as Roc's dev backend
    and Rust's Cranelift backend do, and a link that patches only what
    changed, as Roc's surgical linker does.
- **Packages.** "Deliberately avoided" defers a registry and lets path and
  Git dependencies come first. The sketch, fixed with milestone 11 so that
  modules do not block it
  ([ADR 0035](adr/0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)):
  - A project is a root folder with `sisu.toml` (`[project]`, optional
    `[bin]`, `[dependencies]`). `sisu` finds it by searching up from the
    entry file, and stops at a repository's top. A dependency's root
    `pkg.sisu` is what `import money` opens.
  - A project is its canonical URL, a subfolder and a major version, and a
    program holds one version of each project. Distribution is a Git URL
    and a semver tag.
  - Go's minimal version selection picks versions, with Cargo-style tools:
    `version = "1.2"` means 1.2 or newer below 2.0, `sisu add` writes the
    newest release, `sisu update` raises the minimums, and `sisu.lock`
    holds commits and hashes but never chooses a version. Only `add`,
    `update` and `outdated` ask which versions exist; `build` downloads
    only what the lock or the selection names, and `--offline` turns that
    off.
  - A script declares its dependencies in a `---` fence at the top that
    holds a `sisu.toml` (Cargo's frontmatter, RFC 3503); `sisu lock` writes
    a lock file next to it, as `uv lock --script` does. Milestone 11
    reserves the fence.
  - Nothing runs at build time: no build scripts. C libraries wait for the
    FFI.
  - Before libraries ship: re-exports, project-level visibility, and enums
    that may gain variants without breaking users. Workspaces are open.
- **Number types.** Done for all ten number types (`i8`, `i16`, `i32`, `i64`,
  `u8`, `u16`, `u32`, `u64`, `f32`, `f64`)
  ([ADR 0056](adr/0056-number-types-convert-only-when-written.md)). A size type
  moves to the C FFI design.
- **Distributing `sisu`.** One line installs the newest nightly build on x86-64
  and ARM64 Linux and ARM64 macOS ([The nightly
  build](development.md#the-nightly-build)). The tarball holds `sisu`, the two
  runtime archives and the license files. `sisu` finds the archives beside its
  own executable (`link.rs`), and it links with `cc`, so users need a C
  toolchain. The Linux `sisu` is built on Ubuntu 22.04. It links LLVM statically
  but needs glibc, libstdc++, libgcc_s, libm, zlib and zstd. A compiled program
  needs glibc and libgcc_s. A stable release needs a version string that tells
  it from a nightly build. `releases/latest/download/` must then mean the stable
  release, so nightly builds stop marking themselves latest and get another
  install path. Static linking is a separate item. A fully static `sisu` built
  against musl needs LLVM built from source against musl. Static compiled
  programs need the runtime built for `x86_64-unknown-linux-musl` and a link
  against musl's C library.

[ADR 0027](adr/0027-what-sisu-is-for.md) (proposed) is the definition of 1.0:
what Sisu is for, three acceptance programs, what 1.0 requires and leaves
out, and what is still to decide, among it the platforms, the stability
promise and C FFI. The milestones after 12 follow from it once it is
accepted.

## Deliberately avoided

- Lifetimes and a borrow checker. Reference counting keeps Sisu in the Swift
  and Kotlin ergonomic camp. Inferring lifetimes without annotations does not
  remove the cost: it moves it into the compiler, whose analysis grows a new
  rule for each correct program it wrongly rejects.
- Full refinement types and loop `invariant` clauses (decided 2026-12-28). An
  SMT solver in the type checker and proof annotations on every loop add
  complexity and obscure errors. They hurt simplicity and verifiability
  ([ADR 0006](adr/0006-values-correctness-simplicity-readability-performance.md)),
  for the same reason Sisu avoids inferred lifetimes and index types.
- Toggleable run-time contracts, such as C++26 `ignore`, `observe`, and
  `enforce` (decided 2026-12-28). Changing check behavior across build modes
  breaks the rule that optimizations never change program meaning
  ([ADR 0006](adr/0006-values-correctness-simplicity-readability-performance.md)).
  Panicking preconditions also push against value-based failures
  ([ADR 0040](adr/0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md)).
- Header files.
- Unrestricted operator overloading.
- Function overloading. A closure variant gets its own name, such as `sum_of`
  beside `sum` ([ADR 0039](adr/0039-sisu-has-no-function-overloading.md)).
- Inheritance. A `struct` is a value type, not a hierarchy. Composition,
  enums (milestone 7) and interfaces (milestone 8) cover polymorphism, as in
  Rust and Go.
- Macros. They hide code from error messages, the formatter and the
  language server. Their jobs have other answers: generated conformances on
  request (milestone 10), `const` initializers and attributes (later goals),
  and, for bindings, a script that writes ordinary `.sisu` files that are
  committed, as Go's `go generate` does. Compile-time evaluation and
  reflection are an open decision ("Open decisions").
- Variadic parameters. An array costs two characters, `sum([1, 2, 3])`, and
  uses a type that already exists. `print` is built in, and formatting uses
  string interpolation.
- Pointers in Sisu code. Values, boxes and arrays cover data structures
  without raw pointers. A raw pointer exists only as `CPtr` behind the C FFI.
- Formatter options. One style ends style debates.
- A separate linter. Lints are compiler warnings.
- `import *`. A reader must always see where a name comes from.
- Gleam's pipe `|>` and function captures `add(1, _)`. Method chains,
  continuation lines (ADR 0001) and closures (milestone 9) already do this,
  and two ways to write one call break "one obvious way".
- Gleam's `use`, which turns the rest of a block into a callback. Gleam
  needs it because it has no early return; Sisu has `return`, and `?` in
  milestone 12.
- A `return` that names a function further up the call stack and leaves
  every function in between. Those functions would end early with nothing in
  their signatures to show it. `Result` and `?` (milestone 12) pass a failure
  up one visible step at a time. A `return` inside a closure is a separate,
  open question ("Open decisions").
- Separate float operators such as Gleam's `+.`. The checker knows each
  operand's type, so `+` can serve both, as long as milestone 6 keeps `i64`
  and `f64` from mixing without a conversion.
- Gleam's integer rules: on Erlang its `Int` has no size limit, and division
  by zero gives `0`. Sisu's fixed-size integers panic on overflow and on a
  zero divisor.
- Mutable memory shared between tasks (ADR 0010).
- A package registry, for a long time. A registry means hosting, security
  and name squatting. If dependencies come, path and Git dependencies come
  first.

## Open decisions

- **Before file handles.** Milestone 12 adds file functions but no file handle.
  User drop code and recovering from a panic are still due before a file
  handle exists.
- **Same-scope shadowing.** Resolved in milestone 4: allowed. `let n = n.trim()`
  in the same scope declares a new binding, and the old one stays visible to
  its own right-hand side.
- **Generic arguments and `<`.** Resolved in milestone 8
  ([ADR 0023](adr/0023-generics-are-monomorphized-and-checked-at-the-definition.md)):
  after a name in an expression, `<` starts a type-argument list only if a
  well-formed list follows and its closing `>` is followed by `(` or `.`.
  Otherwise it is a comparison, so `f(a < b, c > d)` stays two comparisons.
- **Interfaces as types.** Agreed 2026-10-14; milestone 8's spec confirms
  it. An interface is a generic bound, `T: Drawable`, dispatched statically
  after monomorphization. Bounds combine with `&`, as in `T: Drawable & Ord`.
  A list of different types that share an interface,
  such as a file and an in-memory buffer used as one `Writer`, needs an
  interface value as well:
  - The type is written `any Drawable`, so the box and the indirect call show
    where they cost, as Swift's `any P` and Rust's `dyn Trait` do. A bare
    interface name used as a type is an error whose help offers
    `T: Drawable` or `any Drawable`. `any` is a keyword only before a type,
    so `xs.any(...)` stays a method name. The relationship is called
    conformance: "`Point` does not conform to `Drawable`".
  - An `any` value is two words: a pointer to the data and a table of its
    methods, which also holds the drop code and ADR 0010's copy code. A class
    object is pointed at directly. A record, an enum or a number is boxed on
    the heap first, as Go does. `any` takes one interface. In milestone 8, an
    interface with a generic method, with `Self` outside the receiver, with
    an associated type, or with an inherited interface that has `Self` in its
    arguments can be a bound but not an `any` type. The first two follow
    Rust's dyn-compatibility rule.
  - Built in milestone 8, stage 10. An `any I` conforms to `I` and to every
    interface that `I` inherits (the user's decision, 2026-10-20), so
    `fn total<T: Shape>(xs: [T])` takes an `[any Shape]`, and `total<any Shape>`
    is one instantiation whose calls go through the table. The program cannot
    write or replace that conformance. `dbg` of an `any` shows what `dbg` of
    its value shows, a class's fields included, and `print` shows what `print`
    of the value shows. An `any` has no `==` or `<`. A value converts to `any I`
    when its type conforms to `I` and it is not an optional. An `X?` does not
    convert to `(any I)?`, and an optional does not convert to a bare `any I`;
    lifting either later breaks no program. Arguments bind a type parameter
    before the expected `any` type does, so `let s: any Shape = id(c)` makes
    `id<Circle>` and converts the result, and `pair(c, r)` against `any Shape`
    is a mismatch at `r`. Lifting that breaks no program either.
  - An interface with a `mut self` requirement can be `any` only when it is
    class-only (milestone 9 part 4): copies of a record share one box, so a
    `mut self` call would change every copy. Decided 2026-10-29:
    copy-on-write boxes, in a spec of their own after milestone 9 part 4 and
    before milestone 11 part 2. A `mut self` call through `any` first copies
    a box whose count is above 1, as an array write does (ADR 0007). With
    `any` of an interface whose associated types are bound, which that
    spec also settles, `-> any Iterator<Row>` can return one of two
    iterators chosen at run time. Later, when a program needs a list of
    mixed shapes, `any` can also take an interface with an associated
    type, whose results are erased to `any` (Swift SE-0309).
  - An interface may take type parameters as well as associated types. A type
    parameter fits when a type conforms several ways (`Convert<T>`); an
    associated type fits when it has one answer, as Rust and Swift use them.
    `Iterator` uses an associated type, so a type has one iterator and
    `for x in it` always knows the type of `x`:

    ```
    interface Iterator {
        type Item
        fn next(self) -> Item?
    }
    ```

    An interface can require `mut self` (built with structs, part 2).

  - A type declares its interfaces after its name: `class Tree: Display {`,
    and `record Point: Hash {` as milestone 10 writes them.
  - An `extend` block adds to a type declared elsewhere, as Swift's
    extensions do (agreed 2026-10-15). `extend string { ... }` holds extra
    methods. `extend string: Display { ... }` holds exactly `Display`'s
    methods: one interface per block. Only the prelude may write a plain
    `extend` of a built-in type. From milestone 11, a program may conform a
    built-in type to an interface when the program declares the interface
    or one of its arguments (decided 2026-10-29). When milestone 10 gives
    operators their interfaces, `extend f64: Mul<Vec2>` makes `2.0 * v`
    work, and a JSON library may write
    `extend string: ToJson`. A method such as `"hi".shout()` comes from a
    one-method interface that the program declares. When two libraries
    both add `shout` to `string`, `"hi".shout()` is ambiguous, and the
    qualified call `loud.Shout.shout("hi")` picks one, as Rust's
    `Trait::method(x)` does (decided 2026-10-29). Scoped extension
    methods, found only where their module is imported as in C# and
    Kotlin, stay a later option.
- **Operators on newtypes.** Resolved 2026-12-28 for milestone 10. A
  single-field struct such as `struct Meters(f64): Add, Sub, Ord` forwards
  `Ord`, `Hash`, and operators from a fixed compiler list on request. The
  compiler writes the forwarded methods, so this is not unrestricted operator
  overloading.
- **Attribute syntax.** Resolved by [ADR 0055](adr/0055-attributes.md): `@name`
  or `@name(label: value)` on its own line above a declaration, as in Swift and
  Kotlin. Tests use the `@test` attribute, not `test` blocks.
- **What a string is.** Resolved by
  [ADR 0014](adr/0014-strings-are-utf-8-values.md): UTF-8, always valid, a
  value shared until written, `len()` in bytes and no `s[i]`.
- **Substring views.** Resolved by [ADR 0042](adr/0042-a-slice-shares-its-block.md),
  with no separate `Substring` type: `s[a..b]` gives a `string` that shares the
  parent's bytes. The compiler copies a small part that can outlive its
  parent. Positions are bytes. Decided 2026-10-29: the methods that cut a
  string (`find`, `split`, `split_once`, `trim`, `starts_with`,
  `strip_prefix`, `char_positions`) come early, so a program seldom
  computes a position. A position found in `chars()` counts characters,
  and `s[..i]` counts bytes. On `"päivä=1"`, a character position used
  as a byte position gives the wrong part, `"päiv"`, with no panic.
- **Small-string optimisation.** Store short strings inside the variable's
  slot, as Swift and C++ do. Programs cannot observe it. Decide when a
  benchmark asks for it: the array of records with short and long strings
  in "Benchmarks keep up" is the first to measure it. Enum layout is a
  related choice. An enum takes the room of its largest payload ("Values
  with fields"), so an array of mostly small variants carries unused space;
  sizing each element by its variant or boxing large payloads would change
  that, and is decided the same way.
- **Values with fields.** Agreed 2026-10-14. Resolved for enums in milestone
  7 ([ADR 0019](adr/0019-enums-are-values-named-through-their-enum.md));
  records and tuples (milestone 10) reuse the mechanism and confirm the rest:
  - Records and tuples are values with their fields inline: the newtype
    promise (milestone 10) and ADR 0007 need that. An enum is the same: a tag
    and room for its largest payload, as in Rust and Swift. A heap object
    would make a second layout, and every `i64?`, an inline `{ i1, i64 }`
    pair today, would allocate once it becomes `Option<i64>` in milestone 8.
    Milestone 7 always stores a tag; using the null pointer as the tag of an
    enum with one empty variant and one that holds a class, a string or an
    array, as `T?` does today, is not built. Milestone 8 may add that niche
    for `Option`-shaped enums, since a program cannot see layout.
  - A payload cannot change in place. A pattern such as `Circle(r)` binds a
    copy, not a reference, so `let mut e` changes only by a new value:
    `e = Circle(2.0)`. Payloads have no place to assign to, because the
    variant is known only at run time, so a payload is not a place and cannot
    be a `mut` argument ([ADR 0043](adr/0043-mut-parameters-copy-in-and-out.md)).
    The copy is shallow: a string, an array or a class in
    a payload is a pointer and a count. To change one field without
    restating the others, milestone 10's update syntax covers labeled
    variants as well as records.
  - A variant that holds its own enum, such as `Add(Expr, Expr)`, gets its
    indirection without a keyword, unlike Swift's `indirect`. The compiler
    boxes every payload field whose enum type lies in the declaring enum's
    cycle, which may be more than the minimum. The
    box is counted and never changes, since a payload cannot change, so no
    program can tell it is there. A record that contains itself stays an
    error whose help says to use a class (milestone 10): its fields can
    change, so a box would need copy-on-write.
  - The copy and release code for a value whose fields hold references.
    Build it once for every value with fields, so enums, records and tuples
    share it and arrays of them release their elements.
  - That `None` of an optional class reference stays a null pointer, in an
    array too, so milestone 8's `Option<T>` changes no layout.
- **Exclusivity.** Decided 2026-10-30, as copy-in/copy-out
  ([ADR 0043](adr/0043-mut-parameters-copy-in-and-out.md)). A `mut self`
  method called on a field of an object, `obj.pos.move_by(1, 2)`, is a `mut`
  argument. So is handing an array field to a call (see "Later and stretch
  goals"). The call gets the value of the place and stores its final value
  back. There is no exclusivity check and no panic, and a write to the place
  by other code during the call is lost. Moving a value out of a place is the
  prelude function `exchange(mut x, v)`, as C++'s `std::exchange`. It shows at
  the call what the place holds meanwhile. `move x` (drop blocks)
  takes a local only. `self.cells = step(exchange(mut self.cells, []))` needs
  no check, and `step` copies nothing when the field held the only reference.
- **A conditional call through `?.` in a `mut` argument.** `fill(mut b?.cells)`
  runs only when `b` holds an object, as `xs?.push(x)` does. Its result is
  optional, a skipped call skips its later arguments, and the store-back is an
  [ADR 0037](adr/0037-assignment-through-optional-chaining.md) assignment.
  Until then the argument is a type error (E0170). Decide when a program needs it.
- **Names and namespaces.** Resolved for enums in milestone 7
  ([ADR 0019](adr/0019-enums-are-values-named-through-their-enum.md)): a
  variant is built as `Shape.Circle`, a pattern uses the bare name, and the
  type of the matched value decides which enum's variants are searched. Swift's
  `.circle` short form stays open for expressions only. A later ruling
  (2026-10-31, `docs/register.md`) takes a bare `Circle` instead, where the
  expected type is the enum. Resolved for modules
  in milestone 11
  ([ADR 0035](adr/0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)):
  each module has one scope of its items and its imports, an import binds
  only the names it shows, and every generated symbol carries its module
  path, as "Modules" describes.
- **Argument labels.** Resolved for enum payloads in milestone 7
  ([ADR 0020](adr/0020-labels-belong-to-the-declaration.md)): a variant
  labels all its fields or none, a call gives every label in declared order,
  as a class constructor does, and arguments are evaluated left to right as
  written. Still open, before records, named arguments and closures, which
  all pass labeled values. Today any other labeled argument is an error.
  Decide:
  - whether a record is built like a class, with every label;
  - which calls may leave labels out, and whether labels may come in a
    different order;
  - whether labels and default values belong to a function type, so a call
    through a closure keeps them. Swift dropped labels from function types;
  - that arguments are still evaluated left to right as written, which
    `mir` lowering already assumes, even when labels reorder them.
- **Closure syntax.** Resolved for `match` in milestone 7; the rest stays
  with milestone 9. The arm's pattern comes before its `=>` and an expression
  after it, so a closure inside an arm body, `n => xs.filter(x => x > n)`,
  parses as it reads. A guard ends at the first `=>` outside brackets, so a
  closure in a guard must be inside parentheses or an argument list,
  `Num(n) if xs.any(x => x > n) => ...`. An arm body may itself be a closure,
  and `=>` groups to the right: `F(n) => x => x + n`. Still to decide in
  milestone 9: the closure forms beyond these.
- **`return` inside a closure.** Decide in milestone 9. In a closure passed
  to a method such as `any` or `filter`, a `return` could leave the closure,
  as in Swift and Rust, or the function that wrote the closure, as in Kotlin's
  inline lambdas and Ruby's blocks. Leaving the function lets an iterator
  method read like a loop, but only works for a closure that does not escape,
  and the same word then means two things. Leaving the closure is the simpler
  rule; lazy iterators and `break` in a `for` loop cover early exit.
- **Recovering from a panic.** Decide with the concurrency design, and
  before milestone 12's file handles. Today a panic ends the process with
  exit code 101: right for a command-line tool, wrong for a server, where
  one request that overflows an `i64` ends every other connection. The
  candidates:
  - Never recover, and let a supervisor such as systemd restart the
    process, as with Zig's panics and Swift's `fatalError`.
  - A panic ends only its task, and `join` returns `Result<T, Panic>`, as an
    Erlang process dies alone. ADR 0010 makes this safe: a task shares no
    objects, so a dying task leaves no other task's data half changed. It
    needs a way to leave the task's frames (LLVM unwinding, or a heap per
    task freed whole), and the runtime must know which task owns each file
    handle so it can close them. Milestone 12 would have to record that
    owner, which is expensive to add to file handles later. A loop in the
    program restarts a task that died, and logs the panic message that
    `join` hands back, as an Erlang supervisor does. Freeing a task's heap
    whole runs no drop code, so whatever else the task opened, such as a
    socket or a C library's handle, stays open until user drop code closes
    it; decide the two together.
  - A `catch` inside a task, as Rust's `catch_unwind` and Go's `recover`
    do. It is a second way to handle errors beside `Result`.

  The tests scheduled right after milestone 6 (now `@test` functions) do not
  wait for this: running each test in a child process isolates its panic with
  no runtime support.
- **User drop code.** Decide before milestone 12's file handles, together with
  recovering from a panic. Today drop only frees memory; user drop code runs
  when a move-only struct (`NoCopy`) holds a file, socket or lock
  ([ADR 0046](adr/0046-structs-replace-classes.md),
  [ADR 0057](adr/0057-move-only-structs.md)). Decide its form, what happens on
  panic, and what a holder's drop sees while a field is taken.
- **Nested optionals.** Resolved in milestone 8
  ([ADR 0024](adr/0024-optionals-nest.md)): optionals nest, `??` and `if let`
  peel one layer, and `?.` flattens one.
- **Equality, hashing and order.** Resolved in milestone 8, except for
  function values:
  - Structs: [ADR 0046](adr/0046-structs-replace-classes.md) superseded
    [ADR 0022](adr/0022-classes-compare-by-identity.md). A copyable struct has
    generated `==` when every field has `Eq`.
  - Floats: [ADR 0017](adr/0017-floats-follow-ieee-754.md) settles them. `f32`
    and `f64` conform to `Eq` and `Ord` with IEEE semantics, so NaN is not equal to
    itself and `-0.0 == 0.0`, and it gets no `Hash`.
  - `Hash`'s shape is decided for milestone 11:
    `interface Hash: Eq { fn hash(self, h: mut Hasher) }`.
  - Function values: whether they have `==` and `print`, and so what a
    struct that holds one gets.
- **Integer widths and wrapping.** Closed by
  [ADR 0056](adr/0056-number-types-convert-only-when-written.md) and
  [ADR 0059](adr/0059-bitwise-operators-precedence-and-shifts.md). All eight
  integer widths, `f32` and `f64` are implemented, with explicit direct
  conversions, `T(wrapping: x)` wrapping conversions, bitwise operators, bit
  methods and `wrapping_add`, `wrapping_sub` and `wrapping_mul`.
- **Comprehensions.** Open again (the user's decision, 2026-10-27);
  milestone 3 had ruled them out. A form that fits the map literal is
  `[w: w.len() for w in words if w.len() > 3]`, sugar for an iterator chain
  and `to_map()`. Decide once milestone 9's iterator chains exist, so real
  code can be compared.
- **`mut` inside a pattern.** `let Rect(mut w, h) = s else { ... }`, and the
  same in `if let` and `match`, which do not take it either. Decide for the
  three forms together. Milestone 10's `let mut (a, b) = ...`, which makes
  every name mutable, answers part of it; until then let-else takes `let mut`
  only before a single name
  ([ADR 0044](adr/0044-let-else-and-jumps-are-expressions.md)).
- **Compile-time evaluation and reflection.** Open, to revisit once Sisu has
  grown (the user's decision, 2026-10-20); it was in "Deliberately avoided".
  Zig, C++, Rust and Mojo evaluate code at compile time, and Zig, C++26 and
  Mojo also reflect over types at compile time; Rust has a proposed project
  goal for it. These are two questions:
  - Compile-time evaluation. Today a `const` folds literals, operators and
    other constants. Each extension only accepts more programs, as C++'s
    `constexpr` grew from C++11 to C++20, so it can come in steps; the first,
    calls to plain functions, is in "Later and stretch goals". Decide before
    that step whether such functions are marked, as Rust's `const fn` is (the
    mark is a promise to callers), or any function without I/O may run, as in
    Zig (a change to a body can then break a distant constant); and whether
    LLVM's JIT or a mir interpreter runs them.
  - Reflection. From narrowest to widest: generated conformances only
    (milestone 10); a loop that the compiler expands over a type's fields, an
    enum's variants, a list of types or a list of constants, which leaves no
    metadata in the binary and runs no user code at compile time, so it does
    not wait for compile-time evaluation; compile-time reflection that
    generates typed code;
    compile-time reflection that produces a type description for run-time
    code to walk; run-time reflection with metadata in the binary, as Go has.
    The case for it is serialization, such as JSON for servers (ADR 0027),
    without a code-generation script. Milestone 10's generated conformances
    walk the same fields and variants as the expanded loop, so they can share
    that walk. Any design must report an error at the
    call, not inside a generic body (ADR 0023), keep private fields private
    (milestone 11's `pub`), and keep code reviewable (ADR 0027).
  - Specialization and type tests on `T`, such as `if T is i64`, belong to
    the same question. Until it is decided, a generic body is checked once,
    at its definition (ADR 0023).
