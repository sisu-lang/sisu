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
- function types `(T1, T2) -> R` with optional `mut` or `move` parameter modes,
  and closures (`x => expr`, `(x, y) => { ... }`). Declared user and prelude
  functions work as values, and non-`fn` built-ins stay `E0105`. Closures
  capture outer locals by copy into a counted environment; capture-free closures
  allocate nothing. Optional function types need parentheses, as in
  `(() -> unit)?`. Indirect calls take `mut` and `move` arguments. Function
  values have no `==` (`E0047`) and print as `<(T1, T2) -> R>`. A parameter can
  be named `_`. In a call, the innermost binding hides a function (`E0052` names
  it)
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
  widths have bit, checked, saturating, wrapping, rotation and endian byte
  methods. Signed types also have `shift_right_zero`, `checked_neg`,
  `checked_abs`, `saturating_neg`, `saturating_abs` and `wrapping_abs`
  ([ADR 0059](adr/0059-bitwise-operators-precedence-and-shifts.md))
- optionals such as `i64?` and `Node?`, with `None`, `?.`, `??`, `if let` and
  `while let`; `T?` is short for the prelude enum `Option<T>`, with the bare
  names `Some` and `None`; an optional can hold an optional, such as `i64??`,
  and `??`, `?.` and `if let` take off one layer at a time; an assignment
  such as `c?.n = 2` or `c?.n += 1` writes only when every `?.` step holds a
  value, and else does not run its right side
  ([ADR 0037](adr/0037-assignment-through-optional-chaining.md))
- the prelude enum `Result<T: NoCopy, E: NoCopy & Error>`, with the bare names
  `Ok` and `Err`, and the shorthand `T | E` (milestone 12, stages 2 to 4).
  `string` conforms to `Error`. `fail`, `?`, `?.` on results, and `??` work on
  results. A plain value lifts to one-layer `Ok`, and `if let`, `while let` and
  `let ... else` require `Ok(...)` or `Err(...)` (`E0131`). A result has one
  error type (`E0207`) and rejects `any Error` (`E0208`). Unused results are
  errors (`E0209`), invalid `fail` or `?` are errors (`E0213` to `E0216`), and
  printing a result warns (`W0015`). `main` can return `unit | E`. On failure,
  it writes `error: ` and up to 32 `caused by:` lines from `source()` to
  standard error and exits with code 1. `IoError`, `read_file`, and
  `write_file` return results instead of panicking, and `T(s)` parses a
  `string` into a `T?` for all eight integer types (`i8` to `u64`). `AnyError`,
  `.context()`, `@from`, and `SISU_BACKTRACE` are still planned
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
  `Expr.Num(2)` builds a value. Contextual `.Num(2)` does the same where the
  expected type supplies the enum (`.Some(x)` and `.None` work on `T?`, and
  `.Variant` wraps one `E?` layer; `E0212`). An enum has methods and compares
  with `==`. A recursive enum such as `Add(Expr, Expr)` needs no annotation,
  and stores recursive fields behind counted boxes. Enum values never change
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
  interface. `extend I { ... }` adds static methods to every type that conforms
  to a user-defined interface `I` (including `any I`). Bounds and `extend`
  targets accept associated type bindings such as `I: Iterator<Item = i64>`.
  `E0197` rejects disallowed projections. Extensions of one interface may share
  a method name when they bind the same associated type to different outer type
  constructors
  ([ADR 0065](adr/0065-interface-extensions-and-iterators.md)). Generic code calls the methods of its bounds, and `S.Item` names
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
- the language interfaces `Display`, `Eq`, `Ord`, `NoCopy`, `Iterator`,
  `Iterable`, `Error` (with default `source` returning `None`) and `Convert<T>`
  in `lang.sisu`. `print`,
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
- `selfhost/lexer.sisu`, Sisu's lexer written in Sisu. It uses generics,
  interfaces, closures, and `Iterator`. The tests check that it prints the same
  tokens as `sisu build --emit tokens` for every test program that lexes without
  errors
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
  one it misses, such as `Mul(_, _)`. An arm that no value reaches warns
  (`W0006`). `value is pattern` tests a pattern as a `bool` with no bindings
  (`E0210`, `E0131`). `if` and `while` chain `let` clauses and `bool`
  expressions with `&&` (`E0211`)
  ([ADR 0067](adr/0067-pattern-expressions-let-chains-and-array-patterns.md)).
  `if let` and `while let` take the same patterns on an enum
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
  `min`/`max`/`clamp`, signed `abs`, bit-order, checked, saturating, wrapping
  and endian byte methods. `f32` and `f64` have all 33 methods (25 math,
  `to_bits`, `from_bits` and endian byte methods) and 8 constants. They also
  have IEEE 754 arithmetic and `[f32].sum()`/`[f64].sum()`.
  Number types have direct conversions, wrapping conversions (`T(wrapping: x)`),
  and typed literal arguments (`u32(5)`, `f32(0.1)`)
  ([ADR 0056](adr/0056-number-types-convert-only-when-written.md))
- `Iterator`, `Iterable`, `Range<T>` values, `for` over iterators, and lazy and
  eager iterator methods. `a..b` and `a..=b` build a `Range<i64>` struct value
  that conforms to `Iterator<Item = i64>`. Every copyable `Iterator` and every
  array of copyable elements conforms to `Iterable`. `for` walks any `Iterable`
  or `Iterator` (with explicit `move` for move-only iterators, and `E0035` for
  non-iterables); `string` and `[File]` are not iterable. Lazy methods are
  `map`, `filter`, `take`, `take_while`, and `filter_some`. Eager methods are
  `count`, `any`, `all`, `find`, `fold`, `to_array`, and `sum` on all ten number
  types ([ADR 0065](adr/0065-interface-extensions-and-iterators.md))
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
  or `None` at the end of the input; `s.words()`, a `[string]` of the runs
  between white space; and `s.lines()`, a `[string]` split at `\n` or `\r\n`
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
  here and closed under "Deliberately avoided".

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

- `site/programs/run/total.sisu` compiles and runs (milestone 12, stage 4).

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
  name, and a box held alone becomes a reuse token. A construction of the same
  enum or struct builds into that token
  ([ADR 0030](adr/0030-match-takes-its-scrutinee-apart.md), which supersedes
  ADR 0019's rule that `match` moves nothing out). Boxed `F?`, `F??`, and
  boxed struct bindings produce reuse tokens too. An arm whose `|` alternative
  binds a counted name or tests a box keeps ADR 0019's copying commit,
  including counted `|` bindings inside `Some(...)`.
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
| `+ - *`, unary `-` on any integer type | the result overflows | call checked, saturating or wrapping methods |
| `/` and `%` on any integer type | the divisor is zero, or a signed minimum divided by `-1` | check the divisor first, or call `checked_div` / `checked_rem` |
| `x.abs()` on a signed integer type | `x` is the type's minimum | call `checked_abs`, `saturating_abs` or `wrapping_abs` |
| `x << n`, `x >> n`, `x <<= n`, `x >>= n`, `x.shift_right_zero(n)` | `n` is negative, or at or above the bit width | call `checked_shl`, `checked_shr`, `wrapping_shl` or `wrapping_shr`, or test `0 <= n < bit width` |
| `xs[i]`, `xs[i] = v` | `i` is outside the array | check `0 <= i < xs.len()`, or call `xs.get(i)`, which gives `None` |
| `[v; n]` | `n` is negative, or the array would be too large to allocate (`[0; 9223372036854775807]`) | check `n` first, and keep it to a size the program can use |
| `xs.sum()` on an integer array | the sum overflows | gap |
| `panic(msg)`, `todo` | always | they are the deliberate panics |
| `assert(cond)`, `assert(cond, msg)` | `cond` is `false` | check the condition first |
| `print`, `eprint`, `read_line` | the write or read fails | none for these; `read_file` and `write_file` return `IoError` |
| Conversions | never | they return an optional |
| `f32` and `f64` arithmetic, methods, comparisons | never | IEEE 754 ([ADR 0017](adr/0017-floats-follow-ieee-754.md)) |
| `x.clamp`, `x.min`, `x.max` | never | |
| Bit, checked, saturating, wrapping, rotation, float-bit and endian byte methods | never | |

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
import std.env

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

    let name = env.var("USER") ?? "stranger"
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
so it does not wait for later horizons:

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
  "Modules"), when per-file objects are worth keeping. `sisu run` caches its
  built executable, done as a standalone early-tooling task. An unchanged file
  or inline program starts without a rebuild. The cache lives under
  `$XDG_CACHE_HOME/sisu/run` when `XDG_CACHE_HOME` is absolute, else
  `~/.cache/sisu/run` on Linux or `~/Library/Caches/sisu/run` on macOS. `SISU_CACHE_DIR` overrides the location,
  and `SISU_CACHE_MAX_SIZE` sets the size cap (default 1 GiB). Its key hashes
  source kind, path and bytes, build flags, compiler identity, and runtime
  archive identity. Writes use atomic renames and LRU eviction. Builds with
  warnings skip the cache. `--no-cache` bypasses the cache once, and `-v` or
  `--verbose` logs cache decisions to stderr.
  No manifest at first: a single file, or a directory whose entry point is
  `main.sisu`, builds without one. A `sisu.toml` arrives when a project needs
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
- Editor syntax highlighting moves to a Tree-sitter grammar in Horizon 2.
  It serves GitHub, Neovim, Zed, and Helix, with a TextMate grammar if VS Code
  needs one.
- ARM64 Linux and ARM64 macOS as hosts work: `scripts/install-llvm.sh` picks
  LLVM's `Linux-X64`, `Linux-ARM64` or `macOS-ARM64` build by `uname -s` and
  `uname -m`. CI's "Test (ARM64)" job runs the tests on an `ubuntu-26.04-arm`
  runner and "Test (macOS)" on a `macos-26` runner, on each push to `main`.
  macOS has no Valgrind and no ASan run, so leaks are checked on Linux. On
  macOS, the `--rc-checks` run finds a retain or release of a count below 1,
  and an object still live at exit. It also finds a read of a moved-out string, class or array
  local. The tests that need `/dev/full`, GNU ld or gcc run only on Linux. LLVM publishes no
  build for Intel Macs.
- Retired: `--leaks` targeted class reference cycles under ADR 0008.
  [ADR 0046](adr/0046-structs-replace-classes.md) removed classes and `weak`,
  and `--rc-checks` already detects any leaked heap block at normal exit.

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

## Capability horizons

Status: agreed 2026-12-29 ([ADR 0027](adr/0027-what-sisu-is-for.md)). Sisu
grows through four capability horizons instead of rushing a premature 1.0
release. High-scale I/O, advanced `sisu verify` gates, `const fn`,
static reflection, and self-hosting all land before any stability freeze.

| Horizon | Focus | Key deliverables |
| --- | --- | --- |
| Immediate standalone | Fast script iteration | Done: `sisu run` build caching (`SISU_CACHE_DIR`, `SISU_CACHE_MAX_SIZE` default 1 GiB, atomic writes, LRU eviction, skip on warnings, `--no-cache`, `-v`/`--verbose`) |
| Horizon 1 | Core language and correctness | `M9` -> ergonomics and agent tools (`.Variant`, `is`, `let`-chains, `for a in mut xs`, `sisu fix`, `sisu guide`) -> `M12` -> `NoCopy` implicit `drop` -> `M10` -> core language completeness -> `M11` incremental-ready modules, `--emit api`, and core primitives (`string` methods, `Map`, `Set`, `Deque`, `Heap`, `Bytes`) |
| Horizon 2 | Systems and application bring-up | Array patterns, `FixedArray<T, N>`, `Simd<T, N>`, full `std` (`io`, `fs`/`path`, `process`, `env`, `signal`, injectable `time` and `rand`, `net`, `json`), colorless high-scale I/O (reactor -> M:N + `Shared<T>`), C FFI ([ADR 0060](adr/0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)), `sisu.toml` packages with capability guards, `sisu fmt`/`lsp`/`bench`, DWARF/stack traces, Tree-sitter, musl/`--target`, `selfhost/parser.sisu` |
| Horizon 3 | Verification, metaprogramming, and self-hosting | Advanced `sisu verify` (determinism, `@property`, `@fuzz`, `--mutate`, struct `where` invariants, `input {}` / `output {}` contracts, offline Z3 verifier, `--report-*`), `const fn` on MIR interpreter + static reflection, `--lib` exports, `wasm32-wasip1` (+ browser playground), Windows, full self-hosted `sisuc` via LLVM C FFI |
| Horizon 4 | Stability and maturity | Formal specification (100% [ADR 0050](adr/0050-reference-rules-have-ids-that-tests-name.md) rule IDs + grammar), stability and editions policy, stable release promotion |

## Horizon 1: Core language and correctness

Execution order: **Milestone 9 (Done) -> Ergonomics and agent tools -> Milestone 12 -> Resource cleanup -> Milestone 10 -> Core language completeness -> Milestone 11**.
Bug fixes run continuously alongside feature work.

| # | Milestone | Done when | Status |
| --- | --- | --- | --- |
| 9 | Function types (plain, `mut`, `move`), closures that capture by copy, interface extensions, associated type bindings, `Iterator`/`Iterable`/`for`, `Range<T>` values, and lazy/eager iterator methods (`map`, `filter`, `take`, `take_while`, `filter_some`, `count`, `any`, `all`, `find`, `fold`, `to_array`, `sum`) | `closures.sisu` passes (including move-only parameters and `for line in move lines`), `words.filter(w => w.len() > 3).count()` runs, and the lazy pipeline runs within 10% of the hand-written loop | Done |
| Ergonomics and agent tools | Done: contextual `.Variant`, `is` patterns and `let`-chains ([ADR 0067](adr/0067-pattern-expressions-let-chains-and-array-patterns.md)). Remaining: in-place `for a in mut accounts` loops, `sisu fix`, and built-in `sisu guide` | `selfhost/lexer.sisu` drops boilerplate `match` predicates and `Kind.` prefixes, `for a in mut xs` updates elements in place, `sisu fix` applies safe fixes, and `sisu guide` prints a tested quick guide | In progress |
| 12 | Error handling: `T \| E` (`Result<T, E>`), `?`, `fail`, `AnyError`, `@from`, `.context(string)`, and basic file functions ([ADR 0051](adr/0051-a-failure-is-written-t-or-e.md)) | File I/O code has no nested error checks | In progress (stages 1–2 done) |
| Resource cleanup | Implicit `drop { ... }` blocks on move-only `NoCopy` structs ([ADR 0057](adr/0057-move-only-structs.md), [ADR 0062](adr/0062-nocopy-structs-use-implicit-drop-blocks.md)), with no `defer` keyword | A `NoCopy` wrapper closes its handle automatically on scope exit, overwrite, and early return | Planned |
| 10 | Named arguments, default parameters, label shorthand (`name:`), named patterns (`Rect(h:, w:)`), tuples, newtypes with opt-in forwarding, update syntax, `p as name`, operator interfaces, and generated `Ord` and `Hash` | Named arguments, defaults, label shorthand, tuples, newtypes, update syntax, operators, and `Hash` run cleanly | Planned |
| Core completeness | Bitwise operator interfaces on user types, and done: raw/multiline strings (`r"..."`, `"""..."""`), byte literals (`b'a'`, `b"..."`, `br"..."`), checked/saturating/wrapping integer ops, float bit conversions, and endian byte conversions (`to_le_bytes`, `from_be_bytes`) | Bitwise operator interfaces and binary/text helpers compile cleanly | In progress |
| 11 | Modules and `pub` ([ADR 0035](adr/0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)) shaped for incremental checking and LSP from day 1, `--emit api` ([ADR 0069](adr/0069-advanced-verify-gates-and-compiler-introspection.md)), plus early core primitives: everyday `string` methods (`split`, `trim`, `find`, `replace`, `starts_with`, `ends_with`, `from_utf8`), `Map` (insertion-ordered), `Set`, `Deque`, `Heap`, sorting, and `Bytes`/`ByteBuf` | Two modules with same-named structs build cleanly, `--emit api` prints compact public signatures, and Advent of Code style word/graph tools read like Python | Planned |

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
lexer, written in Sisu, and later its parser. It breaks Horizon 3 self-hosting
into steps.

- Milestone 8 starts it, with tokens as an enum and the lexer over the
  `chars()` of its input, read from standard input (milestone 5). It waits
  for generics and interfaces, which make the token type and its printing
  read well. Done in milestone 8, part 7: `selfhost/lexer.sisu` exists, and
  the tests check it (see "The growing proof program" in
  [Developing Sisu](development.md#the-growing-proof-program)). It uses
  generics (`Stack<T>` over a linked class, `take_while<C: CharClass>`) and
  interfaces (`CharClass`, the generated `Display` of `Kind`). Milestone 9
  later replaced `CharClass` with `(char) -> bool` closures and conformed
  `Text` to `Iterator`.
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
  - Milestone 12, then Horizon 2: `main` returning an error (milestone 12) and
    `env` exit codes (Horizon 2). The lexer sets no exit code yet, so it panics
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
| Milestone 9: closures and function types | Done ([ADR 0061](adr/0061-closures-capture-by-copy.md)) | Iterator methods (9), concurrency |
| Milestone 9: lazy iterator methods | Done ([ADR 0065](adr/0065-interface-extensions-and-iterators.md)) | The standard library (11) |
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
  what is left of argument labels (records and named arguments), and values
  with fields for records.
- **Closures**: done in milestone 9. Function values, closures that capture by
  copy, interface extensions, and lazy iterators are built.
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
- **Tooling**: everything under "Early tooling", plus parser error recovery,
  lints, making `lld` the default linker, and debug info from Horizon 2.

Milestones 8 and 9 are done, so milestone 12 and the Sisu prelude can start.
Generated conformances on request can start once records are done too. The
standard library comes after them, and concurrency last.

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
  `interface Hash: Eq { fn hash(self, mut h: Hasher) }`, which is Swift's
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
  `next()` until it returns `None`. That lowering runs before `mir`, so a
  `break` or `return` inside the loop still releases what the loop holds.
  `Range<T>` is a struct value that can be passed and stored
  ([ADR 0065](adr/0065-interface-extensions-and-iterators.md)).
- Milestone 9: iterator `sum` uses one `extend Iterable<Item = N>` block per
  active number type. This needs no `where` clause
  ([ADR 0065](adr/0065-interface-extensions-and-iterators.md)).
- Milestone 9: function types, written `(i64, i64) -> i64` as in Swift and
  Kotlin. A named function and a closure have the same type, so a function
  can take, return and store either. A closure that captures nothing is a
  function pointer: codegen passes it a null environment. There is no split
  into Rust's `Fn`, `FnMut` and `FnOnce`, because reference counting keeps
  the captured values alive. A closure captures by value, so it gets a copy
  of a record or an array (ADR 0007), and assigning to a plain capture is a
  compile error. Swift and Kotlin share a captured variable, which is
  hidden shared state; only Swift's capture list copies one. Sisu always
  captures by copy ([ADR 0046](adr/0046-structs-replace-classes.md),
  [ADR 0061](adr/0061-closures-capture-by-copy.md)), with no capture list.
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
  have no `==` (`E0047`) and print as `<(T1, T2) -> R>` (milestone 9). The list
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
  `if let Page(..) as p = doc { doc = Page(..p, title: "New title") }`. Label
  shorthand (`area(width:, height:)`, `Token(kind:, line:)`) passes local
  variables of the same names, and named patterns (`Rect(h:, w:)`) bind by
  field name.
- Milestone 10: default parameters, as in Kotlin. Parameters in any position
  can take a default, and a named argument can skip one. The default expression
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
records the design. Part 1 is modules and `pub`; part 2 is core primitives
(`string` methods, `Map`, `Set`, `Deque`, `Heap`, sorting, and `Bytes`).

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
- Separate compilation and per-module object caching arrive in Horizon 2.
  A cache needs a stable assignment of functions to units, such as one unit
  per Sisu module (ADR 0045). Inferred ownership
  ([ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md)) and
  monomorphized generics need the whole program, so a cache key must cover
  more than one file's source.
- A small prelude is visible in every file without an import, and no module
  may declare a prelude name.
- Later, with projects: `sisu.toml`, path and Git dependencies chosen by
  minimal version selection, and a lock file of hashes. Scripts declare
  dependencies in a `---` fence at the top (see "Packages and projects").

## Concurrency

Status: core model and architecture proposed in
[ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md)
(2026-12-30) for Horizon 2; exact module names and APIs wait for the Stage 1
and Stage 2 concurrency specs. The memory isolation rule is
[ADR 0010](adr/0010-tasks-share-no-objects.md) (proposed). Concurrency needs generics for channels (milestone 8), closures for `scope`
and `spawn` (milestone 9), and tuples for `(Sender<T>, Receiver<T>)`
(milestone 10). It also needs `T | E` for `Panic` and `ChannelClosed`
(milestone 12), plus `drop` blocks for auto-closing handles
([ADR 0062](adr/0062-nocopy-structs-use-implicit-drop-blocks.md)). Move-only
handles such as sockets cross into a task by a move
([ADR 0046](adr/0046-structs-replace-classes.md),
[ADR 0057](adr/0057-move-only-structs.md)).

The model takes isolation from Elixir and typed channels from Rust and Go:

- **Tasks share no objects ([ADR 0010](adr/0010-tasks-share-no-objects.md)).**
  Every copyable value that crosses into another task deep-copies once per
  crossing. Move-only handles move across via `spawn_with` or channels.
  Channel, task, and scope handles are runtime-synchronized. Reference counts
  stay non-atomic, and data races cannot happen in safe Sisu.
- **Split `NoCopy` bounded channels ([ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md)).**
  `channel<T>(capacity: n)` returns `(Sender<T>, Receiver<T>)` with explicit
  `.clone()` for multiple producers or consumers. Dropping the last `Sender`
  auto-closes the channel, including during panic unwind. `send` returns
  `unit | ChannelClosed` and `recv` returns `T?`.
- **Actors are a library pattern, not a language feature**: a task that loops
  over a `Receiver<Msg>` of enum messages with `match`. Its state lives in that
  one task and needs no lock.
- **Compile-time structured tasks ([ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md)).**
  `Scope` is a `NoCopy` plain parameter to `scope`, so it cannot escape its
  call without a borrow checker or lifetimes. When `scope` returns `T | E` and
  the body returns `Err`, `scope` cancels siblings automatically. `scope_with`
  moves outer `NoCopy` handles in. `s.spawn_with(move conn, handle,
  isolated: true)` (or `s.spawn(isolated: true, ...)`) isolates per-connection
  panics in long-running servers.
- **One colorless concurrency model across every scale (decided 2026-12-29).**
  Sisu uses structured tasks (`scope`, `spawn`, `spawn_with`, split channels,
  `select`, cancellation, and timeouts) with no `async`/`await` function
  coloring. The Stage 1 spec also tests whether a narrow one-shot move closure
  removes `*_with` twins.
- **Stage 1: 1:1 OS threads plus a non-blocking I/O reactor.** The runtime
  starts tasks on `std::thread` and drives sockets and pipes through
  `epoll`, `kqueue`, or `io_uring`. That gives clean timeouts and cooperative
  cancellation from the start.
- **Stage 2: M:N work-stealing stackful scheduler and `Shared<T>`.** High-scale
  I/O upgrades the runtime under the same syntax, multiplexing stackful tasks
  over OS threads. It adds preemption polls, automatic OS-stack switching on
  `extern fn`, `blocking` offloads, and global deadlock detection. Zero-copy
  read-only `Shared<T>` gets its own Stage 2 ADR so no non-atomic count ever
  touches a shared block.
- **Task-isolated panic recovery with LLVM DWARF unwinding ([ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md)).**
  A panicking task unwinds through generated LLVM `invoke`/`landingpad`
  (never crossing Rust runtime frames), runs `NoCopy` `drop` blocks, and
  returns `T | Panic` from `join(move self)`. Every `mut` parameter uses a
  uniform in-place `*mut T` pointer ABI so panicking inside a `mut` call keeps
  holder `drop` blocks sound.

```rust
fn produce(move tx: Sender<string>) {
    for line in read_lines("big.txt") {
        let Ok(_) = tx.send(line) else { return }
    }
}

fn count_words(move rx: Receiver<string>) -> i64 {
    let mut words = 0
    while let line = rx.recv() {
        words += word_count(line)
    }
    words
}

fn main() -> unit | Panic {
    let total = scope(s => {
        let (tx, rx) = channel<string>(capacity: 100)
        let producer = s.spawn_with(move tx, produce)
        let mut workers: [Task<i64>] = []
        for _ in 0..4 {
            workers.push(s.spawn_with(rx.clone(), count_words))
        }
        drop(move rx)
        let mut sum = 0
        while let w = workers.pop() {
            sum += w.join()?
        }
        producer.join()?
        sum
    })?
    print("words: {total}")
}
```

How Stage 1 uses the machine:

- **CPU-bound work** wants about one task per core (`cpu_count()`). Linux
  spreads the threads across the cores, so the work runs in parallel.
- **A blocked task** sleeps on a condition variable or reactor wait and uses
  no CPU.
- **Stage 1 thread scale.** In Stage 1 (1:1 threads), thousands of tasks are
  practical, not millions. Measured on Linux with Rust `std::thread`
  (2026-10-10): starting and joining a thread takes about 30 µs, and 1,000
  waiting threads use about 11 KB of memory each. Stage 2's M:N scheduler
  lifts that limit.

The copy follows [ADR 0010](adr/0010-tasks-share-no-objects.md) and
[ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md).
Codegen copies each counted part, using one visited map per crossing so shared
blocks keep their shape. Slices copy only their visible range, while read-only
string literals share in O(1). A move-only value crosses by a move
([ADR 0046](adr/0046-structs-replace-classes.md)).

The Stage 1 and Stage 2 specs settle the remaining details:

- Exact module placement (`std.task` or `std.sync`), `select` syntax, `Panic`
  fields, `spawn(isolated: ...)` signatures, and the `*_with` versus one-shot
  closure choice.
- Exact reactor integration, stack-pool sizing, preemption poll placement,
  and global deadlock-report format. `Shared<T>` gets its own Stage 2 ADR.

Later, each with its own design:

- `Mutex<T>` and atomics. Defer them: tasks share no mutable data.

## Horizon 2: Systems and application bring-up

Horizon 2 turns Sisu into a full systems and application language above the OS
kernel ([ADR 0027](adr/0027-what-sisu-is-for.md)). It preserves Sisu's core
boundary: no borrow checker, no lifetimes, no allocator parameters on core
types, and no shared mutable memory across tasks.

Three bring-up proof programs validate this horizon: a directory
file-processing tool, a subprocess-driving script under `sisu run`, and a
concurrent TCP service with graceful shutdown and task-isolated panic recovery.

### Language additions

- **Array patterns (split from Horizon 1 `is` and `let`-chains).**
  [ADR 0067](adr/0067-pattern-expressions-let-chains-and-array-patterns.md)
  (accepted for Horizon 1 on 2027-01-01). `is` pattern expressions and `&&`
  `let`-chains are built in Horizon 1 right after Milestone 9. Array patterns
  (`[]`, `[a, b]`,
  `[first, ..rest]`, `[..init, last]`) land in Horizon 2 alongside
  `FixedArray<T, N>`. Copyable `[T]` binds O(1) ADR 0042 slices, copyable
  `FixedArray<T, N>` binds inline `..rest`, and both `NoCopy` `[T]` and
  `NoCopy` `FixedArray<T, N>` are test-only in V1.
- **Conditional compilation (`@cfg`, superseded).** Replaced by top-level
  `const if` over `std.target.*` in
  [ADR 0068](adr/0068-compile-time-evaluation-uses-const-and-mir.md), keeping
  [ADR 0055](adr/0055-attributes.md) attributes purely declarative.

### Systems data and performance

- **`FixedArray<T, N>` and portable `Simd<T, N>`.** Proposed in
  [ADR 0066](adr/0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)
  (2026-12-30). `FixedArray<T, N>` stores inline fixed-size arrays with no
  header, count, or heap allocation. It supports `NoCopy` elements, C
  `extern struct` fields, and expected-type `[...]` and `[v; N]` literals.
  `Simd<T, N>` and `SimdMask<N>` lower portable vectors (up to 64 bytes)
  directly to LLVM vector IR, with IEEE 754 float lanes and wrapping integer
  lanes. Generic code over `N` joins once Horizon 3 adds `const fn` evaluation.
  `Arena<T>` stays on hold until real programs require it
  ([ADR 0046](adr/0046-structs-replace-classes.md)).
- **Runtime and LLVM performance.** Make `lld` the default linker when
  installed (`--linker lld` already ships) and evaluate hot-runtime IR inlining
  or LTO. Keep `mir` optimizations measured by benchmarks: ADR 0029 borrowed
  parameters, ADR 0030 box reuse, ADR 0043 takes, and uniqueness or
  bounds-check analysis.

### Concurrency and high-scale I/O

Colorless structured tasks, split `NoCopy` channels, `select`, timeouts, and
task-isolated panic recovery land here. The Stage 1 reactor to Stage 2 M:N
scheduler upgrade also lands here
([ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md);
see [Concurrency](#concurrency)).

### Standard library battery

Horizon 1 delivers `string` methods, `Map`, `Set`, `Deque`, `Heap`, sorting,
and `Bytes`/`ByteBuf`. Horizon 2 completes the OS, I/O, and data battery:

- **`io`:** `Reader` and `Writer` interfaces plus buffered readers and writers.
- **`fs` and `path`:** directory walking, scoped writer helpers (`with_writer`)
  as the default alongside `NoCopy`/`MustConsume` file handles with implicit
  `drop`, metadata, path manipulation, and atomic temp files.
- **`process`:** spawning subprocesses, pipes, stdout/stderr capture, working
  directory, environment overrides, exit status, and timeouts.
- **`env` and `signal`:** environment variables, exit codes, and clean
  `SIGINT`/`SIGTERM` handling for services.
- **`time` and `rand`:** monotonic and wall clocks, durations, seeded PRNG,
  and OS CSPRNG. Both accept injected providers so `sisu verify` runs tests
  deterministically.
- **`net` and `json`:** TCP, UDP, and Unix domain sockets on the non-blocking
  reactor, plus a standard `json` parser and encoder.

HTTP servers/clients, TLS, SQLite, full regex engines, crypto suites, and GUIs
stay outside `std`. Programs use packages or C FFI for those.

### C FFI

[ADR 0060](adr/0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md) defines
the C boundary:

- Module-level `import unsafe` and exact per-call `unsafe`, with no `unsafe`
  blocks.
- Typed opaque pointers (`CPtr<T>`) with no dereference or pointer arithmetic.
- Explicit C-layout structs (`extern struct`) without layout-changing
  attributes ([ADR 0055](adr/0055-attributes.md)).
- Standalone `sisu-bindgen` tool generating committed `.sisu` files from C
  headers.

### Packages and projects

Status: proposed in
[ADR 0064](adr/0064-packages-use-sisu-toml-mvs-and-capability-guards.md)
(2026-12-30). "Deliberately avoided" defers a central package registry and puts
path and Git dependencies first
([ADR 0035](adr/0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)):

- **Manifest, MVS, and lockfile:** `sisu.toml` defines `[project]`, `[[bin]]`,
  `[lib]`, `[dependencies]`, `[permissions]`, and `[profile.*]` (including
  `codegen-units` and `lto`) with a `src/` root. Path and Git dependencies
  resolve by single-version MVS with content-hashed `sisu.lock` files.
  `sisu init`, `add`, `update`, `lock`, and `clean` ship with `--offline`,
  `--locked`, and zero build scripts.
- **Script frontmatter:** standalone entry scripts support `#!` shebangs and a
  top `---` TOML fence with an optional sidecar `<script>.lock` via
  `sisu lock`.
- **Workspaces and library evolution:** `pub import` re-exports,
  `pub(project)` visibility, and `@non_exhaustive` on `pub enum` in Stage 1;
  multi-project `[workspace]` repos and incremental object caching in Stage 2.
- **Supply-chain capability guards:** dependencies start with zero
  capabilities. They cannot import or reference `unsafe`, `std.fs`, `std.net`,
  `std.process`, `std.env`, or `std.signal` (directly or via `pub import`)
  unless the root `sisu.toml` grants them per project. Silent transitive
  delegation is forbidden, and declarative `[native]` C links require
  `"unsafe"`.

### Core developer experience and tooling

- **Incremental front end and `sisu lsp`:** M11 shapes module boundaries and
  body-level parser recovery upfront. Horizon 2 adds per-module object caching,
  incremental query checking, and `sisu lsp`.
- **Formatter:** zero-option `sisu fmt` (keeping comments in the lexer for
  formatting). `sisu fix` and `sisu guide` land earlier in Horizon 1, and
  `--emit api` lands in Milestone 11.
- **Debugging and profiling:** DWARF debug info (`gdb`/`lldb` skipping RC
  helpers), panic stack traces, safe stack-overflow reporting in place of
  `SIGSEGV`, `sisu bench` (`@bench`), and build profiles (`debug`/`release`,
  LTO, strip).
- **Editor grammar and lints:** a Tree-sitter grammar for GitHub, Neovim, Zed,
  and Helix (plus TextMate if VS Code needs it). Built-in compiler warnings
  add unused imports, tuple index lints, and `@allow(...)`.
- **Targets and proof:** static musl Linux builds, `--target <triple>`
  cross-compilation, and `selfhost/parser.sisu` checked against `--emit ast`.

## Horizon 3: Verification, metaprogramming, and self-hosting

Horizon 3 builds Sisu's strongest verification gates, compile-time evaluation,
static reflection, additional platforms, and full self-hosting before any
stability freeze.

### Advanced `sisu verify` gates

Building on [ADR 0058](adr/0058-tests-run-in-isolated-processes-with-compiler-coverage.md),
verification gates and compiler introspection are proposed in
[ADR 0069](adr/0069-advanced-verify-gates-and-compiler-introspection.md)
(2026-12-31).
Struct `where` invariants and function contracts stay in separate Horizon 3
ADRs:

- **Determinism gate ([ADR 0069](adr/0069-advanced-verify-gates-and-compiler-introspection.md)):**
  default `--repeat 2` and `--seed` using Horizon 2's injectable `time` and
  `rand` providers (`--sisu-seed`), checking identical status, panic text,
  assertions, `@__sisu_cov`, and output.
- **Property testing and fuzzing ([ADR 0069](adr/0069-advanced-verify-gates-and-compiler-introspection.md)):**
  `@property` using a shrinkable `std.testing.Gen` choice stream with
  parent-driven shrinking, and `@fuzz` targets replaying
  `testdata/fuzz/<target>/` by default and fuzzing via `@__sisu_cov` under
  `--fuzz`.
- **User-code mutation testing ([ADR 0069](adr/0069-advanced-verify-gates-and-compiler-introspection.md)):**
  opt-in `sisu verify --mutate` compiles diff-scoped mutant switches into one
  binary (`@__sisu_mutant_id`) and filters tests by baseline `@__sisu_cov`.
- **Machine and performance introspection ([ADR 0069](adr/0069-advanced-verify-gates-and-compiler-introspection.md)):**
  `--report-checks`, `--report-copies`, and `--report-allocs` report surviving
  MIR checks, copies, and allocations, and `--emit mir-json` outputs versioned
  concrete MIR. `--emit api` lands earlier in Milestone 11 (Horizon 1).
- **Struct `where` invariants (separate Horizon 3 ADR, decided 2026-12-28,
  amended 2026-12-31):** single-field newtypes and structs declare invariants
  such as `self.start <= self.end`. The plain constructor checks constant
  arguments at compile time via
  [ADR 0068](adr/0068-compile-time-evaluation-uses-const-and-mir.md) and
  returns `T`. A dynamic argument (including a `const fn` parameter) is a
  compile error naming `T.checked(...)`, so expression types stay predictable.
  `T.checked(...)` checks dynamic inputs and returns `T?` or `T | E`. No code
  gets unchecked field writes: assignment, `mut` arguments, `exchange`, mutating
  field methods, element writes, and `mut self` field writes fail. An
  `extern struct` cannot declare `where`, update syntax checks the invariant,
  and whole-value replacement stays legal.
- **Function contracts and offline formal verifier (separate Horizon 3 ADR,
  decided 2026-12-31, amended 2027-01-01):** functions can declare pure,
  side-effect-free `input {}` preconditions and `output {}` postconditions.
  `input {}` rejects constant violations at compile time and always panics on
  dynamic programmer bugs (no build-mode toggle). `sisu test` and `sisu verify`
  run `output {}`, while executables from `sisu build` omit it. Alongside
  `@checkfree` and `@noalloc`, the offline Z3 verifier checks `input {}` and
  `output {}` over `--emit mir-json` up to a loop bound. Normal `sisu build`
  and `sisu check` never depend on Z3. Proofs never remove run-time checks, and
  `@checkfree` audits only. The obligation generator is trusted code with a
  written threat model. Every `mut` argument, `mut self`, and loop-written
  place becomes unknown across calls or loops. The verifier never assumes
  `output {}` across direct or mutual recursion cycles. Unsupported forms
  report `not proved`, and bounded runs report `no counterexample up to bound N`,
  never `verified`. A false-claims test suite lands before the verifier.

### Compile-time evaluation and static reflection

Split into two bounded Horizon 3 layers that preserve
[ADR 0023](adr/0023-generics-are-monomorphized-and-checked-at-the-definition.md)
and [ADR 0006](adr/0006-values-correctness-simplicity-readability-performance.md):

- **Compile-time evaluation (`const NAME = expr`, `const fn`, top-level
  `const if`, and `const N: T`).** Proposed in
  [ADR 0068](adr/0068-compile-time-evaluation-uses-const-and-mir.md)
  (amended 2026-12-31). Plain `const NAME = expr` stays for top-level and local
  constants with no `const let` break. Top-level `const if` replaces `@cfg`.
  Pure `const fn` runs in a deterministic, step-bounded `mir::eval` interpreter
  independent of host architecture, emitting frozen aggregates as read-only
  globals with `STATIC_COUNT`. Results feed lookup tables, generic
  `FixedArray<T, N>` and `Simd<T, N>` lengths
  ([ADR 0066](adr/0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)),
  and struct `where` invariants.
- **Static compile-time reflection (separate Horizon 3 ADR).** Adds body
  `const if`, `const for`, and compiler-checked introspection (`fields_of<T>()`,
  `variants_of<T>()`) respecting `pub` privacy with zero runtime metadata.
  Waits for static interface methods and Milestones 10 and 11 before its
  dedicated ADR.

### Library builds, platforms, and self-hosting

- **Library builds and C ABI exports:** `--lib` compiles static and shared
  libraries without `main` and exports C ABI functions for embedding Sisu into
  C, Rust, Python, and Swift hosts. This work needs the exports and
  foreign-thread ADR named in
  [ADR 0060](adr/0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md).
- **WebAssembly (`wasm32-wasip1`):** WASI builds linked with `wasm-ld` and
  tested under `wasmtime`, unlocking an in-browser Sisu playground.
- **Windows:** native COFF executables linked via `link.exe` or `lld-link`.
- **Full self-hosting:** `selfhost/` grows from `lexer.sisu` and `parser.sisu`
  to a full Sisu compiler (`sisuc`) written in Sisu, targeting LLVM through
  Horizon 2's C FFI.

## Horizon 4: Stability and maturity

Sisu freezes language stability only after Horizons 1 to 3 prove the language
on real systems software and self-hosting:

- **Formal specification:** `docs/reference/` reaches 100%
  [ADR 0050](adr/0050-reference-rules-have-ids-that-tests-name.md) rule-ID
  coverage alongside a complete grammar page.
- **Stability and editions policy:** clear rules for backwards compatibility,
  deprecation windows, and optional editions.
- **Stable distribution:** `releases/latest/` switches from nightly builds to
  stable releases, with nightlies on a separate install channel.

## Deliberately avoided

- Lifetimes and a borrow checker. Reference counting keeps Sisu in the Swift
  and Kotlin ergonomic camp. Inferring lifetimes without annotations does not
  remove the cost: it moves it into the compiler, whose analysis grows a new
  rule for each correct program it wrongly rejects.
- `defer` statements (decided 2026-12-29). Deterministic resource cleanup uses
  implicit `drop` blocks on move-only `NoCopy` structs so Sisu keeps one
  cleanup model.
- `async`/`await` function coloring (decided 2026-12-29). Concurrency uses one
  colorless structured task model across both 1:1 threads and M:N high-scale
  I/O.
- A prose doc-site generator (`sisu doc` and `///` prose doc comments; decided
  2026-12-29). Hand-written prose comments drift fast in agentic workflows;
  compiler-generated `--emit api` stays accurate by construction.
- Full refinement types and loop `invariant` clauses (decided 2026-12-28). An
  SMT solver in the type checker and proof annotations on every loop add
  complexity and obscure errors. They hurt simplicity and verifiability
  ([ADR 0006](adr/0006-values-correctness-simplicity-readability-performance.md)),
  for the same reason Sisu avoids inferred lifetimes and index types.
- Toggleable run-time contracts, such as C++26 `ignore`, `observe`, and
  `enforce` (decided 2026-12-28, clarified 2026-12-31). Changing check
  behavior across build modes breaks the rule that optimizations never change
  program meaning
  ([ADR 0006](adr/0006-values-correctness-simplicity-readability-performance.md)).
  Always-on `input {}` checks cover cross-parameter programmer bugs, while
  recoverable outside-data failures still return `T?` or `T | E`
  ([ADR 0040](adr/0040-a-failure-the-caller-can-handle-is-a-value-not-a-panic.md)).
  An `output {}` condition has no side effects, so omitting it from `sisu build`
  executables removes only the test-time check. This is a deliberate narrow
  exception to the rule above, with no user toggle.
- Strict Mojo-style linear types with no implicit `drop` (decided 2026-12-31).
  Rejecting `?` while a handle is live hurts Milestone 12 error handling and
  conflicts with task unwinding
  ([ADR 0063](adr/0063-colorless-structured-concurrency-and-task-unwinding.md)).
  The `MustConsume` marker pairs compile-time normal-path drop errors with
  `drop` cleanup on `?`, `fail`, and unwinding (`docs/register.md`).
- Header files.
- Unrestricted operator overloading.
- Function overloading. A closure variant gets its own name, such as `sum_of`
  beside `sum` ([ADR 0039](adr/0039-sisu-has-no-function-overloading.md)).
- Inheritance. A `struct` is a value type, not a hierarchy. Composition,
  enums (milestone 7) and interfaces (milestone 8) cover polymorphism, as in
  Rust and Go.
- Macros. They hide code from error messages, the formatter and the
  language server. Generated conformances (milestone 10), `const fn` and static
  reflection (Horizon 3), attributes, and committed generated bindings cover
  their jobs.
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
- Comprehensions such as `[w: w.len() for w in words if w.len() > 3]` (decided
  2026-12-31). Lazy iterator chains ([ADR 0065](adr/0065-interface-extensions-and-iterators.md))
  and `to_map()` already cover this, and a second iteration syntax breaks
  "one obvious way".
- A `return` that names a function further up the call stack and leaves
  every function in between. Those functions would end early with nothing in
  their signatures to show it. `Result` and `?` (milestone 12) pass a failure
  up one visible step at a time. Inside a closure, `return` leaves the closure
  only ([ADR 0061](adr/0061-closures-capture-by-copy.md)).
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

- **Before file handles.** Resolved 2026-12-29. Milestone 12 adds file
  functions first. Horizon 1 then adds implicit `drop` on `NoCopy` structs,
  and Horizon 2 adds task-isolated panic unwinding before full file handles.
- **`Map` iteration order.** Resolved: `Map<K: Hash, V>` keeps insertion order
  (dense entries array, like Python dicts and IndexMap), while `Set<T: Hash>`
  leaves iteration order unspecified.
- **`FixedArray<T, N>` literal syntax.** Proposed in
  [ADR 0066](adr/0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)
  (2026-12-30): expected-type `[...]` and `[v; N]` build `FixedArray<T, N>`
  inline, while untyped literals remain `[T]` and explicit `FixedArray(...)`
  infers `N`.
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
        fn next(mut self) -> Item?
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
  argument. So is handing an array field to a call (Horizon 2 performance).
  The call gets the value of the place and stores its final value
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
  type of the matched value decides which enum's variants are searched. A
  2026-12-31 ruling (`docs/register.md`, replacing bare `Circle`) adopts
  leading-dot `.Circle` in expressions when the expected type is the enum.
  Contextual lookup stays visible and never collides with locals. A line cannot
  start with `.Circle` after a statement because ADR 0001 joins it to that
  statement; write `Shape.Circle` there. Resolved for
  modules in milestone 11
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
- **Closure syntax.** Resolved for `match` in milestone 7 and completed in
  milestone 9 ([ADR 0061](adr/0061-closures-capture-by-copy.md)). The arm's
  pattern comes before its `=>` and an expression after it, so a closure inside
  an arm body, `n => xs.filter(x => x > n)`, parses as it reads. A guard ends
  at the first `=>` outside brackets, so a closure in a guard must be inside
  parentheses or an argument list, `Num(n) if xs.any(x => x > n) => ...`. An
  arm body may itself be a closure, and `=>` groups to the right:
  `F(n) => x => x + n`.
- **`return` inside a closure.** Resolved by
  [ADR 0061](adr/0061-closures-capture-by-copy.md): `return` leaves the closure
  only, and `break` and `continue` stay inside loops within the closure.
- **Recovering from a panic.** Decided 2026-12-29 for Horizon 2 concurrency.
  A panic ends only its task, unwinds its frames to run `NoCopy` `drop`
  blocks, and returns a failure to `join`. The exact stackful unwinding
  mechanics wait for the concurrency spec.
- **User drop code.** Proposed in
  [ADR 0062](adr/0062-nocopy-structs-use-implicit-drop-blocks.md) for Horizon 1
  (right after milestone 12). Any move-only `NoCopy` struct
  ([ADR 0057](adr/0057-move-only-structs.md)) can declare one `drop { ... }`
  block. Callers and composite structs get automatic cleanup in `mir` on scope
  exit, overwrite, and early return, with no `defer` keyword. A later
  `MustConsume` marker (`docs/register.md`, decided 2026-12-31) implies
  `NoCopy` on a `drop` struct without inheriting from `NoCopy`. It rejects
  every implicit normal-path `drop` and adds imperative `discard self`.
- **Nested optionals.** Resolved in milestone 8
  ([ADR 0024](adr/0024-optionals-nest.md)): optionals nest, `??` and `if let`
  peel one layer, and `?.` flattens one.
- **Equality, hashing and order.** Resolved in milestones 8 and 9:
  - Structs: [ADR 0046](adr/0046-structs-replace-classes.md) superseded
    [ADR 0022](adr/0022-classes-compare-by-identity.md). A copyable struct has
    generated `==` when every field has `Eq`.
  - Floats: [ADR 0017](adr/0017-floats-follow-ieee-754.md) settles them. `f32`
    and `f64` conform to `Eq` and `Ord` with IEEE semantics, so NaN is not equal to
    itself and `-0.0 == 0.0`, and it gets no `Hash`.
  - `Hash`'s shape is decided for milestone 10:
    `interface Hash: Eq { fn hash(self, mut h: Hasher) }`.
  - Function values: no `==` (`E0047`), and they print as `<(T1, T2) -> R>`
    (milestone 9).
- **Integer widths and wrapping.** Closed by
  [ADR 0056](adr/0056-number-types-convert-only-when-written.md) and
  [ADR 0059](adr/0059-bitwise-operators-precedence-and-shifts.md). All eight
  integer widths, `f32` and `f64` are implemented, with explicit direct
  conversions, `T(wrapping: x)` wrapping conversions, bitwise operators, bit
  methods and `wrapping_add`, `wrapping_sub` and `wrapping_mul`.
- **Comprehensions.** Closed 2026-12-31 (moved to "Deliberately avoided").
  Lazy iterator chains ([ADR 0065](adr/0065-interface-extensions-and-iterators.md))
  and `to_map()` cover this with one obvious syntax.
- **`mut` inside a pattern.** `let Rect(mut w, h) = s else { ... }`, and the
  same in `if let` and `match`, which do not take it either. Decide for the
  three forms together. Milestone 10's `let mut (a, b) = ...`, which makes
  every name mutable, answers part of it; until then let-else takes `let mut`
  only before a single name
  ([ADR 0044](adr/0044-let-else-and-jumps-are-expressions.md)).
- **Compile-time evaluation and reflection.** Compile-time evaluation is
  proposed in
  [ADR 0068](adr/0068-compile-time-evaluation-uses-const-and-mir.md)
  (amended 2026-12-31).
  Plain `const NAME = expr` stays for top-level and local constants alongside
  `const fn`, top-level `const if` (replacing `@cfg`), and `const N: T` generic
  parameters.
  A deterministic `mir::eval` interpreter runs pure `const fn` code and emits
  frozen read-only globals.
  Body `const if`, `const for`, and static reflection (`fields_of<T>()`,
  `variants_of<T>()`) stay in a separate Horizon 3 ADR once static interface
  methods and Milestones 10 and 11 settle.
  Generic bodies stay definition-checked
  ([ADR 0023](adr/0023-generics-are-monomorphized-and-checked-at-the-definition.md)),
  with zero runtime metadata in the binary.
