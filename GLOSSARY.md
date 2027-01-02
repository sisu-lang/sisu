# Sisu

Sisu is a small, statically typed language compiled to native code. These are
the terms its spec, compiler and docs use.

## Language

**Binding**:
A name introduced by `let`, `let mut` or a function parameter.
_Avoid_: variable (for a `let` or a plain parameter)

**Variable**:
A binding declared with `let mut`, or a `mut` parameter: the kinds that can
be reassigned.
_Avoid_: mutable binding, `var` (the keyword before milestone 4)

**Place**:
A local, a parameter, `self`, or a path from one of them through fields,
elements and `?.`. It names storage. It can stand on the left of `=` when its
root can change, such as `grid[i][j]`. A `mut` argument is any place except a
path through `?.`: if `x = v` compiles and `x` has no `?.`, `f(mut x)` does. A
path through `?.` is a place, but it is not a `mut` argument (the error E0170).
In mir, a place can also name a payload field under a known variant, which only
`match` reads.
_Avoid_: lvalue

**Root of a place**:
The local, parameter or `self` at the start of a place. The root decides
whether a write through the place is allowed. The glossary's **Root** is the
import root, and it stays.

**Read binding**:
A name that `for`, `if let`, `while let`, `let ... else` or `match` binds to a
part of a place. It reads the part and does not own it.

**Held read**:
An active read of a root path kept by a **Read binding** or a call argument
until its block or call ends. A move, write or take that overlaps a held read
is `E0188`.

**Move-only**:
A type with no copy, such as `struct File: NoCopy` or a type that holds one.
A value of a move-only type has one owner and moves with `move`.
_Avoid_: linear, affine

**Move**:
The language expression `move place` that hands ownership of a value over and
leaves its place empty. See **Last-use move** for mir's consuming read.

**NoCopy**:
The built-in interface in `lang.sisu`. On a struct declaration it removes the
copy. In a bound (`T: NoCopy`), it accepts both copyable and move-only types.

**`mut` parameter**:
A parameter written `mut name: T`. The function can change it, and the change
goes back to the caller's place. Inside the function it is a variable. A
`mut` parameter lives for one call: a closure cannot share it, and the
function cannot return it as a place.

**`mut` argument**:
The argument for a `mut` parameter, written `mut place`, as in
`set(mut b.cells, i)`. The `mut` is required at every call, and the argument
must be a place of exactly the parameter's type.

**Copy-in/copy-out**:
The meaning of a `mut` argument. Before the call, the value of the place goes
to the function. After the call, the final value of the parameter is stored
back into the place.
_Avoid_: pass by reference, `inout` (Swift's keyword)

**Store-back**:
The write after a call that puts the final value of a `mut` parameter into the
place of its `mut` argument. It runs on every return path of the function.

**Block value**:
The value of a block's last statement when that statement is an expression. A
block with no tail is a `unit` value. An `if` with no `else` whose branch is not
`unit` or `never` has no value.

**Separator**:
What ends one statement, field, variant or arm and starts the next: a
line break, or a `;` between two of them on one line. Any other `;` is
redundant: the compiler warns about it, and its fix, when it has one, removes it.
_Avoid_: terminator (no Sisu line needs a `;` at its end)

**Unused value**:
The value of an expression statement that nothing uses. The compiler warns
about one; `let _ = e` discards a value on purpose.
_Avoid_: dropped value (dropping is what a reference count does)

**Unconditional recursion**:
A function that calls itself on every path, so it can never return; the
compiler warns about it.

**Live code**:
Code that `main`, a **Test function**, or a function, method or constant whose name starts with `_`,
can reach through calls and constant names. Only a use in live code counts as a
use for the unused-name warnings.

**Loop label**:
The name written before a loop (`outer: for ...`) that a `break` or
`continue` names to leave or restart that loop instead of the innermost one.
_Avoid_: label (alone), tag

**Comparison chain**:
Two or more comparisons in one direction written together, such as
`a < b <= c`, meaning each adjacent pair holds.

**`unit`**:
The type with one value, printed as `()`; the return type of a function that
writes no return type; an ordinary type that can be a type argument.
_Avoid_: void

**`never`**:
The type of an expression that does not finish, such as `return`, `fail`, or a
`loop` or `while true` with no `break`; it matches any type.

**Conversion**:
A call written with a type's name, `T(x)`, that turns a value into another
type, such as `u8(n)`, `i64(c)` or `f64(n)`. A conversion that can fail
returns `T?`. Parsing a string into any integer type, such as `i64(s)` or
`u8(s)`, is a conversion returning `T?`. The `Convert`
interface that `?` and `fail` use is separate from `T(x)`.
_Avoid_: cast, fallible conversion, `as`

**Integer type**:
`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32` or `u64`. Signed names start with
`i`, unsigned with `u`.

**Float type**:
`f32` or `f64`.

**Number type**:
An integer type or a float type.

**Bit width**:
The number of bits of a number type (8 for `i8`, 32 for `f32`, 64 for `u64`).
_Avoid_: width alone

**Bitwise operator**:
`&`, `|`, `^`, `~`, `<<` or `>>`, working on the bits of an **Integer type**.
`~` is the unary one.

**Shift amount**:
The right operand of `<<` or `>>`, or the argument of `shift_right_zero`. It is
always an `i64`.

**Exact conversion**:
A conversion between number types whose target holds every source value with no
rounding or loss. That covers wider same-sign integers, unsigned to wider
signed integers, `i8`/`u8`/`i16`/`u16` to `f32`, `i8..=i32`/`u8..=u32` to `f64`,
and `f32` to `f64`.
_Avoid_: widening, promotion, lossless conversion

**Wrapping conversion**:
An integer-to-integer conversion written with `wrapping:`, such as
`u32(wrapping: h)`. It keeps the low bits and never fails.
_Avoid_: truncation, bit cast, `as`

**Panic**:
The program stopping at runtime with `sisu: panic at <file>:<line>:<col>:
<message>` on stderr and exit code 101. A failed write to standard output or
read from standard input has no location: `sisu: panic: <message>`. A panic in
a function of the prelude, such as `sum`, names the line of the user's call.
_Avoid_: trap, crash, abort

**Prelude**:
The names visible in every file without an import. Most are declared in Sisu,
in the prelude file, `crates/sisuc/src/prelude.sisu`, which the compiler checks
and builds into every program.
The file declares `Option`, `Result` and `IoError`, and the functions
`read_file` and `write_file`. It also extends built-in types.
All eight integer types have `min`, `max` and `clamp`. Signed integers also
have `abs`. Iterables of any number type have `sum`, and `[T]` has
`contains` when `T: Eq`. A user's file may not extend a built-in type or a
prelude or language interface (E0155).
A panic in a function of the prelude names the call in the user's file.
The names `print`, `eprint`, `panic`, `read_line`, `dbg` and `assert` stay built in: the
checker and codegen write them. The **Language interface**s and `Range<T>` are
in `lang.sisu`, and internal iterator helpers (whose `$` type names user source
cannot lex) are in `hidden.sisu`; the compiler checks both before the prelude.

**Type alias**:
Another name for a type, declared with `type`: `type Grid = [[char?]]`. A
`Grid` is a `[[char?]]` everywhere; for a distinct type, use a newtype.
_Avoid_: typedef

**RC check**:
A check that `--rc-checks` builds into a program. It rejects a retain or
release of a count below 1. It also rejects a read of a moved string, box or
array local, and any block still allocated at a normal exit. Read-only string
literal blocks carry an immortal `i64::MIN` count, so retain and release checks
skip them. A failed check prints `sisu: rc check: <what>` on stderr and exits
with code 102.

**Language reference**:
The pages that state what each construct of Sisu means and its rules, with
checked examples.
_Avoid_: spec, manual

**Reference rule**:
One item of a list of rules on a language reference page: one statement of what
a program does, which a test can prove.
_Avoid_: rule (alone), requirement, spec item

**Joined page**:
A language reference page whose rules have rule IDs, and which the `rules` trial
checks. A page other than the index joins when a list item starts with `{#`.

**Rule ID**:
The name of a reference rule, such as `strings.text.null`. It starts with the
page's name and does not change when the rule's wording changes.

**Rule marker**:
A comment in a test, `r[verify <id>@<hash>]`. It names the reference rule that the
test proves. It also holds the hash of the rule's text when the test was last read.
_Avoid_: marker (alone; the diagnostic markers of the examples have that name)

**Attribute**:
A marker on a declaration, `@name` or `@name(label: value)` on its own
line above it. It changes how the program is built, checked or
reported, never what it computes. Only the compiler defines attributes.
_Avoid_: annotation, decorator, pragma; for LLVM's, say "LLVM attribute"

## Arrays

**Array**:
A growable sequence of values of one type, written `[T]`, stored side by side
in one block. An array is a value: binding it, passing it or storing it
behaves as a copy. A value can share its block with a slice of it.
`push` adds an element. The other methods that change an array come later.
_Avoid_: list, vector

**Copy-on-write**:
How arrays and strings behave as values without copying eagerly: holders
share one block, and a write (to an array element, or `+=` on a string)
copies the block first when another holder exists. The copy holds only the
elements that the value covers, not the whole block. A loop that writes an array
it never shares checks the count once, before it starts, and copies there if
needed.
_Avoid_: lazy copy

**Last use**:
A read of a local after which the local is not read again before it is
reassigned or goes out of scope. A last use hands over its reference instead
of sharing it, so a write that follows can skip the copy.
_Avoid_: move (see **Last-use move**: the compiler's name for how mir hands it over, not the language rule)

**Range**:
A generic struct value `Range<T>` with fields `start`, `end`, `inclusive` and
`done`. `a..b` and `a..=b` build a `Range<i64>`, which conforms to
`Iterator<Item = i64>` and works in `for`, as an index and in `s.get(r)`.
Partial ranges (`a..`, `..b`, `..=b` and `..`) stay syntax-only.

**Slice**:
The array or string that a range index gives, as in `xs[a..b]` or `s[a..b]`.
It is an ordinary `[T]` or `string`, not a type of its own, and it shares its
elements with the value it was taken from until one of them is written
([ADR 0042](docs/adr/0042-a-slice-shares-its-block.md)).
_Avoid_: sub-array, view, window

**Substring**:
A slice of a string.
_Avoid_: string view

**Slicing**:
Taking a slice with a range index.

**Trim**:
The compiler's copy of a small slice into a block of its own, made where the
slice is placed inside another value.
_Avoid_: compaction, which suggests garbage collection

## Text

**`string`**:
A sequence of bytes that is always valid UTF-8. A string is a value, like an
array. Two strings are equal when their bytes are equal; there is no Unicode
normalisation.
_Avoid_: str, text

**`char`**:
One Unicode scalar value: a code point that is not a surrogate. It is written
between single quotes, as in `'a'` or `'\u{1F600}'`. It compares by code point
and has no arithmetic: `i64(c)` and `char(n)` convert.
_Avoid_: character (readers take it to mean what they see, which can be
several scalar values)

**Interpolation**:
A `{expr}` inside a non-raw string literal. The expression is evaluated and turned
into text, and the whole literal becomes one new `string`.
_Avoid_: formatting, templating

**Raw string**:
A string literal written `r"..."`, `r#"..."#`, `r"""..."""` or `r#"""..."""#`.
It skips escape processing and interpolation.

**Multiline string**:
A string literal delimited by `"""..."""`, `r"""..."""` or `r#"""..."""#`.
It normalizes `\r\n` to `\n` and strips the closing delimiter's indentation.

**Byte literal**:
A single byte written `b'a'`, of concrete type `u8`.
_Avoid_: byte character literal, byte char

**Byte string literal**:
A single-line byte sequence written `b"..."`, `br"..."` or `br#"..."#`, of
type `[u8]`.

**Format spec**:
The `#`, or the `[align][width][.precision]`, after a `:` that ends an
interpolation, as in `{x:#}` or `{x:>8.2}`.
_Avoid_: format string, format specifier

**Shadowing**:
Declaring a `let` or `let mut` with the name of a binding that is already
visible, in the same scope or an outer one. The new binding replaces the old
one from its declaration onwards, and its right-hand side still sees the old
one.
_Avoid_: redeclaration, rebinding

**Constant**:
A named value declared at the top level with `const` and folded at compile
time. It is typed, and a local binding with its name shadows it. It is
neither a `let` binding nor a literal: each use becomes the literal its value
folds to.
_Avoid_: global, static

**Reserved keyword**:
A word that the lexer already treats as a keyword for a feature that comes in
a later milestone, such as `import` or `pub`. Using one as a name is an
error, so a program written today does not break when the feature lands.
`class` is also reserved to report that Sisu has no classes: use `struct`.
_Avoid_: future keyword

## Structs and values

**Struct**:
A named value with fields, held inline, declared with `struct`. It has no
identity and no count of its own. Binding, passing or storing one behaves as a
copy, as an array does. A field has no `mut`: the root of the place decides
what can change. A field that closes a cycle holds a **Box**.
_Avoid_: record, data class

**Box**:
A counted heap block that holds one value. A field that closes a cycle holds a
box, such as each `Expr` in `Add(Expr, Expr)`. An `any` value holds its value in
a box. Copying the holder shares the block until a write makes a unique copy. A
program never names one.
_Avoid_: indirection, `Box<T>`, pointer

**Field**:
A named, typed slot in every value of a struct, declared on its own line in
the type's body. A field has no `mut`: the root of the place decides what can
change.
_Avoid_: property, member variable, attribute

**Method**:
A function declared inside an enum or struct, or in an `extend` block, whose
first parameter is `self`, called as `receiver.name(args)`.
_Avoid_: member function

**Mutating method**:
A method of a struct, an enum or an array that takes `mut self`, such as
`move_by` or `push`. It changes the value in the place it was called on. That
place must be able to change. Its receiver is taken or copied in and out like
a `mut` argument.
_Avoid_: `inout`, `mutating`

**Receiver**:
The expression before `.` or `?.` in a field read or a method call: the `a`
in `a.f` and `a.m()`.

**Constructor**:
The call `Struct(field: value, ...)` that creates a struct value, naming every
field in declaration order.
_Avoid_: initializer, init

**Drop**:
Freeing a heap block when its last holder goes away, after releasing the
counted values inside it.
_Avoid_: deinit, destructor, finalizer

**Drop function**:
The generated function that drops one heap block whose count is 0:
`@sisu_rc.drop.<T>` for a box of `T`, and `@sisu_rc.drop.[T]` for an array of
`T`. It takes the block's address.

**Recursing part**:
A counted field, element or payload whose release can call a **Drop
function** with no bound that the source fixes. Every counted type is one,
unless ADR 0038 lists its type as bounded. A drop function with a recursing
part counts the drop depth.

**Drop weight**:
The constant that a counting **Drop function** adds to the drop depth: 1,
plus the largest number of helper frames that one of its parts can open
before the next counting drop function starts.

**Deferred drop**:
A heap block, with its **Drop function**, that a counting drop function put
on the runtime's first-in first-out queue at the **Depth limit**. The drop
that brings the drop depth back to 0 empties the queue.
_Avoid_: trashcan, postponed

**Depth limit**:
The drop depth, in frames, at which a counting **Drop function** stops
recursing and makes a **Deferred drop** (ADR 0038).

**Structural equality**:
`==` on a value comparing it part by part: struct fields, array elements,
variant payloads, an optional's contents.

## Enums and patterns

**Enum**:
A type whose every value is one of a fixed list of variants, declared with
`enum`. An enum value never changes after it is built.
_Avoid_: tagged union, sum type, discriminated union

**Variant**:
One case of an enum, such as `Expr.Num`, or `.Num` where the expected type
supplies the enum. It may carry a payload.
_Avoid_: case, constructor, member

**Payload**:
The fields a variant carries, all labeled or none: `Num(i64)`,
`Rect(w: i64, h: i64)`.
_Avoid_: associated value, data

**Scrutinee**:
The value a `match`, `is`, `if let` or `while let` tests against a pattern:
the `e` in `match e { ... }`. A `match` evaluates it once, before it tries any
arm.
_Avoid_: subject, matched value

**Arm**:
One case of a `match`, on its own line: a pattern, an optional guard, `=>`, and
a body, which is an expression, an assignment, `return`, `break`, `continue`
or a block. The arms are tried top to bottom, and the first whose pattern
matches and whose guard holds runs.
_Avoid_: case, branch (the two sides of an `if`)

**Pattern**:
The shape a `match` arm, `is`, `if let`, `while let` or `let ... else` tests
a value against. A pattern can bind names to the parts it matches, except in
`is`.
_Avoid_: matcher, case

**`let`-chain**:
An `if` or `while` condition of `&&`-separated boolean expressions and
`let pattern = value` clauses, evaluated left to right with short-circuiting.

**Alternative**:
One of the patterns joined by `|`, at the top of a pattern or inside one:
`Red | Amber => ...`. The pattern matches when any alternative does, and every
alternative binds the same names.

**Guard**:
An `if` condition after an arm's pattern. The arm runs only when the pattern
matches and the guard holds.
_Avoid_: filter, where clause

**Exhaustive**:
Covering every value of the scrutinee's type. Every `match` must be
exhaustive, or the program does not compile.
_Avoid_: total, complete

## Optionals

**Optional**:
A value of type `T?`, short for `Option<T>`, holding either a `T` or `None`.
Optionals nest: `i64??` is `Option<Option<i64>>`.
_Avoid_: nullable, maybe

**`None`**:
The optional that holds no value.
_Avoid_: nil, null

**Unwrap**:
Getting the value out of one layer of an optional when it holds one, with
`if let`, `while let`, `let ... else`, `?.` or `??`. Unwrapping an `i64??` gives an `i64?`.

**Let-else**:
A `let` whose pattern can fail to match, written `let pattern = value else { ... }`. When the
pattern does not match, the `else` block runs, and that block must not finish.
_Avoid_: guard, let-else statement

**Niche**:
A bit pattern that a type's values never use, in which an `Option`-shaped
enum stores its empty variant with no separate flag: null for a reference,
`0x110000` for a `char`.

## Generics and interfaces

Milestone 8 adds these.

**Type parameter**:
A name for a type that a generic function, struct, enum, interface or alias
takes in angle brackets, such as `T` in `fn largest<T: Ord>(xs: [T])`.
_Avoid_: generic parameter

**Generic call**:
A call of a generic function or method, a construction of a generic struct, a
generic enum variant, `Ok` or `Err`. Each type parameter of it is an *inference
variable*. A written type argument is not one. A type parameter that the
receiver's type gives a method is not one either.

**Type argument**:
The type given for a type parameter at a use, written out (`Stack<i64>`) or
inferred (`largest([3, 9, 2])`).

**Bound**:
An interface a type parameter must conform to, written after it: `T: Ord`,
`T: Shape & Ord`. Inside a generic body, a value of type `T` supports only
what its bounds give it. `NoCopy` is the exception: it removes the default
copy requirement, so `<T: NoCopy>` accepts every type.
_Avoid_: constraint

**Instantiation**:
One compiled copy of a generic function or type for one list of type
arguments, such as `largest<i64>`. Diagnostics, such as E0163, call one an
instance.
_Avoid_: specialization

**Monomorphization**:
Compiling a generic definition once for each instantiation the program
reaches, so that generic code runs as fast as a copy written by hand for
each type.

**Expansion unit**:
The compiler's size unit for generic instantiation during monomorphization. It
counts generic bodies, fields, variants, patterns, text payloads, type
substitutions and interface tables against the E0163 limit.

**Interface**:
A named set of method signatures and associated types, declared with
`interface`. An interface is used as a bound, or after `any` as the type of
an interface value; on its own it is not a type.
_Avoid_: trait, protocol

**Conformance**:
A type's declaration that it meets an interface, with the methods the
interface requires: `struct Circle: Shape { ... }` or
`extend Celsius: Convert<Kelvin> { ... }`. A type conforms to an interface
with the same arguments at most once. From milestone 11, a conformance lives
in the project that declares its type, its interface or an argument of its
interface.
_Avoid_: impl, implementation

**Generated conformance**:
A conformance the compiler writes, such as `Display` for every type, or `Eq`
for an enum whose payloads are all `Eq`. A conformance the program writes
replaces it.
_Avoid_: derived, synthesized, auto-implemented

**Language interface**:
An interface that the language itself uses. `Display` is for `print` and
interpolation. `Eq` is for `==` and `!=`. `Ord` is for `<`, `<=`, `>` and `>=`.
`NoCopy` marks a move-only struct or a generic parameter that accepts one.
`Iterator` and `Iterable` are for `for` loops.
`Error` is for the right side of `|` and for `main`. `Convert` is for `?` and `fail`.

**Requirement**:
A method signature (a method requirement) or associated type an interface declares, which each
conforming type meets: a method with the same signature, or a choice such as
`type Item = i64`. The word appears in diagnostics as the missing parts of a
conformance (E0152).
_Avoid_: obligation

**Associated type**:
A type an interface names and each conforming type chooses once, such as
`type Item` in `interface Source`. Outside the interface it is written
through the type: `S.Item`. Inside a conformance, the choice is written
`Item`.

**`extend`**:
A block that adds methods to a type declared elsewhere (`extend T { ... }`)
or one conformance (`extend T: I { ... }`). `extend I { ... }` adds static
methods to every type that conforms to a user-defined interface `I`. Only the
prelude may write a plain `extend` of a built-in type or extend a prelude or
language interface. From milestone 11, a block without an
interface lives in its type's module. A program may then conform a built-in
type to an interface when it declares the interface or one of its
arguments.

**Interface value**:
A value of type `any I`: a value of any copyable type that conforms to `I`,
whose methods are called through a table. The value goes into a **Box**. An
interface value conforms to `I`. A `mut self` call copies a shared box and
changes an unshared box in place.
_Avoid_: trait object, existential

## Functions and closures

**Function type**:
The type of a function value, written `(i64, i64) -> bool`: the parameter
types in order, then the return type. It has no labels.
_Avoid_: signature (a declaration's), delegate

**Function value**:
A value of a function type: a named function used without a call, or a
closure. It can be stored, passed, returned and called.
_Avoid_: function pointer, callable

**Closure**:
A function written as an expression, such as `x => x + n`, that can use the
locals around it. It has no name.
_Avoid_: lambda, anonymous function, block

**Capture**:
An outer local, parameter or `self` that a closure's body names. A capture is
a copy made when the closure is created, and the closure cannot change it.
_Avoid_: upvalue, closed-over variable

**Environment**:
The counted heap block that holds the copied captures of a closure. A named
function or capture-free closure uses a null environment pointer.

## Iterators

**Iterator**:
A value that conforms to `Iterator` and gives its elements one at a time
from `next`, until `next` returns `None`.
_Avoid_: generator, enumerator, cursor

**Iterable**:
A value that conforms to `Iterable`, so `for` can walk it: `iter()` gives
an iterator over it. Arrays of copyable elements, `Range<i64>` and copyable
iterators are iterable. Move-only iterators, arrays of move-only elements
such as `[File]`, and `string` are not iterable.
_Avoid_: sequence, collection

**Adapter**:
An iterator that wraps another and changes what it gives, such as the
result of `map` or `filter`.
_Avoid_: combinator

**Lazy method**:
An `Iterable` method, such as `map`, `filter`, `take`, `take_while` or
`filter_some`, that returns an adapter. It does no work until a `for` loop or
an **Eager method** consumes it.

**Eager method**:
An `Iterable` method, such as `count`, `any`, `all`, `find`, `fold`,
`to_array` or `sum`, that consumes an iterator right away and returns a
result.

## Results

Milestone 12 adds these.

**Result**:
A value of type `T | E`, short for `Result<T, E>`: a success holding a `T` or
a failure holding an `E`.
_Avoid_: union, either

**Success**:
The `Ok` side of a result. A plain value converts to a success where a
result is expected.

**Failure**:
The `Err` side of a result, made by `fail`. A failure passes up with `?`.
_Avoid_: exception, error (the error is the value a failure holds)

**Error type**:
The type on the right of `|`: a type that conforms to `Error`, such as
`IoError` or `string`.
_Avoid_: failure type

**Unused result**:
An unused value whose type is a result. Unlike other unused values it is
an error, not a warning; `let _ = e` ignores it on purpose.

**`AnyError`**:
The struct that holds any error, for a failure that no caller matches. It is
not the same as `any Error`, an interface value.

**Source**:
The error that caused another error, given by `source()`. The sources of an
error, in order, are its **chain**.

**Error return trace**:
The sites that a failure passed through, from `fail`, `Err(...)` or the first
`?`. A failing `main` prints it when `SISU_BACKTRACE` is set.
_Avoid_: backtrace, which names a stack of calls

## Modules

Milestone 11 adds these.

**Module**:
One `.sisu` file. Its path from the root names it: `report/table.sisu` is
`report.table`.
_Avoid_: "module" alone for the compiler's unit of LLVM code; say "LLVM
module"

**Package**:
A folder of modules, whose front door is its `pkg.sisu`.
_Avoid_: crate, for a folder

**Front door**:
The file `pkg.sisu` of a package: `import cli` opens `cli/pkg.sisu`.

**Project**:
A root folder with a `sisu.toml`: the unit that other code depends on.
Until projects land, every program is one project without a manifest.
_Avoid_: crate, package, for a root with `sisu.toml`

**Root**:
The folder that import paths start from: the entry file's folder, or the
folder of the project's `sisu.toml`.

**Entry file**:
The file that `sisu run`, `sisu build` or `sisu check` gets. Only its `main`
runs.

**Import**:
A line that binds a module, or `pub` items of a module, in a file:
`import report.table` binds `table`.

**`pub`**:
The mark that makes an item, a field or a method visible to other modules.
Without it, a name is private to its module.
_Avoid_: export, public

## Testing

**Test function**:
A top-level function marked `@test` that takes no parameters and returns `unit`.
`sisu test` and `sisu verify` run each one in isolation, and normal builds omit it.
_Avoid_: test case, unit test (when naming the declaration)

**Verification gate**:
One check that `sisu verify` must pass before the target is accepted, such as
clean compilation, assertions, RC checks or coverage.
_Avoid_: check (alone), verify step

**Coverage point**:
One tracked execution point in non-test code — a function entry, `if` branch,
`match` **Arm**, loop outcome or short-circuit path — that `sisu verify` records
when tests run.
_Avoid_: branch (for non-`if` sites), coverage region

## Compiler

**Stage**:
One step of the compiler, in this order: lex, parse, check, mono, mir,
codegen, optimize, object, link. Each stage reads what the stage before
it made.
_Avoid_: pass (that is LLVM's), phase

**Codegen unit**:
One of the modules that codegen splits a program into. LLVM optimizes
each one and writes its object independently of the others, so several
run at once on several threads. A small program is one codegen unit.
_Avoid_: part, unit (alone), CGU, partition, shard

**Front end**:
The stages that make the typed tree that codegen needs: lex, parse,
check and mono. `sisu check` runs the front end without mono.
_Avoid_: frontend

**Typed tree (`tir`)**:
The program as the checker understood it: names resolved, every expression
typed, sugar such as `while` and `?.` lowered. mir is lowered from this.
_Avoid_: IR (that is LLVM's), HIR

**mir**:
The mid-level IR between the typed tree and LLVM IR: a control-flow graph of
**Basic blocks** whose statements hold every count (copy, release, move).
Codegen lowers it as written. `--emit mir` prints it.
_Avoid_: MIR (write it in lower case, like `tir`), IR (that is LLVM's)

**Basic block**:
A run of mir statements with one entry and one terminator (a jump, a branch,
a return) that says where control goes next.
_Avoid_: node, label

**Certifier**:
The check, run on every function in debug builds of `sisu`, that mir's
counts are sound: each owned reference is consumed exactly once, no empty
local is read, no borrow outlives its owner, and nothing writes or changes what
a borrow reads.
_Avoid_: verifier, linter

**Scope release**:
A release of a local at the end of its scope, made only if the local still
owns its reference.
_Avoid_: drop (that is freeing a heap block)

**Last-use move**:
How mir hands over a **Last use**: a consuming read that leaves the local
empty. Distinct from the language's **Move** (`move x`).
_Avoid_: transfer

**Reuse token**:
The block of a box that a `match` took apart, or a whole-field overwrite
dropped, while it held the box's only reference. A later construction or store
builds a new box of the same enum or struct into it, or frees it.
_Avoid_: reset, hole

**In-out slot**:
The caller-owned slot that a `mut` parameter mutates in place. The parameter
crosses as one in-out pointer in its own position, carrying `noalias`,
`nonnull`, and `noundef` (plus `writable` and `dereferenceable` when non-empty).
For a plain non-aliased local `mut` argument, the slot is the local itself; for
a taken field or element or a copy-in place, it is a caller-frame temporary
slot. `Out` and `SetOut` stay in mir as ownership markers.
_Avoid_: out parameter, out slot, return slot

**Borrowed read**:
A read of a local that uses its value without owning a reference. Nothing can
release or replace the local before the use ends. Examples are array length, a
box field, or a field or element across a **Quiet call**. It costs no retain
and no release.
_Avoid_: borrow (Rust's checked borrow, which Sisu does not have)

**Quiet call**:
A call of a prelude function that writes and frees nothing its caller can
reach, such as `sum`. A copy of an element or a field can become a **Borrowed
read** across it. A prelude function is not quiet when it runs a written
method, as `contains` does for a struct with a written `eq`.
_Avoid_: pure call

**Borrowed parameter**:
A counted parameter that the function only reads, never keeps: the caller
holds its reference for the whole call, and neither side counts it. The
compiler decides this for each parameter; one that the function stores,
returns or hands on to a function that keeps it is owned instead.
_Avoid_: reference parameter, `&` parameter

**Take**:
A call moves a `mut` argument or `mut self` receiver out of its place. The
path uses struct fields, array elements, boxes and `?.` steps from a local
root. After the call, it stores the value back with no copy and no release.
When two taken arguments on one root can overlap, the call tests their
indexes. If any pair matches, it falls back to a copy. More than 6 `mut`
arguments on one root copy in instead. A `?.` `mut self` call that copies in
tests the optional again on store-back and drops the value if it became
`None`. The hidden `--no-take` flag turns it off for differential checks. No
program spells a take.
_Avoid_: move out (that is `move x`), in-place call

**Symbol**:
A name as the parser and checker hold it: a small integer that stands for the
name's text. The lexer interns each name, so equal names get the same symbol.
_Avoid_: atom, interned string

**Poisoned value**:
The result of an expression that broke a rule. Its error is reported already, so
each check that reads it stays silent about that error. It is *typed* when the
source states its type apart from the poisoned part, and *untyped* otherwise.
_Avoid_: failed value, poison type, error type

**Promise**:
A record, made by `proof`, that an error exists by the end of the check. An
error in the checker's list, or a parser mark, keeps it.
_Avoid_: delayed error, pending error

**Diagnostic**:
An error or a warning the compiler reports about the source. An error stops
the build; a warning does not.
_Avoid_: report, message

**Diagnostic code**:
The stable name of one kind of diagnostic, such as `E0007` or `W0002`. A code
is never reused, and the same code always reads the same way.
_Avoid_: error code (warnings have codes too)

**Help**:
Advice in a diagnostic that cannot be written as an edit, such as "optionals
do not nest".

**Label**:
A span in a diagnostic, with a short text. The primary label marks the mistake.
A secondary label marks a reason, such as the declaration that sets the expected
type.

**Snippet**:
The source lines that a diagnostic shows, with their labels under them. A
label far from the others gets its own snippet, with a `:::` header.

**Note**:
Text in a diagnostic, with no span, that says why.

**Fix**:
An edit to the source, with a message, that resolves a diagnostic. A fix is
either safe or unsafe: a safe fix removes the diagnostic that carries it and
adds no lexer or parser error, and a tool may apply it without asking. It may
remove or shift another diagnostic in a multi-error file (ADR 0054). An
unsafe fix is applied only when the user picks it.
_Avoid_: suggestion, quick fix, guess, certain fix

**Explanation**:
The long-form page for one diagnostic code: the rule, why Sisu has it, and a
broken and a fixed example.
_Avoid_: error index entry

**Broken item**:
A function, struct, enum, interface, constant, type alias or method that
contains a syntax error. Its body is not checked, and a use of it is never
reported as unknown or mistyped. It still takes its name: a second item of
that name is defined twice (E0034).

**Poisoned item**:
A broken item, a top-level name defined twice, or an alias whose target fails. A
use of it gives no error. A language interface's name stays the language's: at a
bound, a conformance, an inheritance list or an `any`, it names the prelude's
interface.

**Position**:
The place in a program where a name is written. It decides what the name can
mean: a value, a callee, a type, a bound, a pattern, a path or a path call. The
name resolver (`check/names.rs`) tries the meanings of a name in an order of the
position's own. A path and a path call share one order.

**Cascade**:
An error that follows from a guess about code that failed, and not from what the
source states.
_Avoid_: follow-on error, knock-on error

**True error**:
An error that follows from what the source states. One repair can remove more
than one true error.

**Injected mistake**:
One edit that the program fuzzer makes to a valid generated program. The
generator knows the errors that the edit must give. The single-mistake check
ensures that the checker reports each expected error, and reports both
mistakes in two functions together (ADR 0054). Extra errors are allowed.

**Inference variable**:
A type that the checker does not know yet, which the uses of a value settle.
_Avoid_: variable, type variable, hole

**Join**:
The values that one expression combines into one type. These are the branches
of an `if`, the arms of a `match`, the elements of an array and the `break`
values of a loop. The two sides of `??` or of an operator, and the arguments of
one type parameter of a call, are joins too. Their type is the type of one of
them, which each of the others converts to. The join-order check of
the program fuzzer swaps the two blocks of each `if` that has an `else` block,
but not of an `if let`. It also swaps the first and last elements of each array
literal. The checker must still accept the program.
_Avoid_: unify, merge, anchor

**Expected type**:
The type that the context asks of an expression. It is required: a mismatch is
an error. A literal without an expected type takes its type from its *join*,
and from later uses. A poisoned context asks for nothing, and a mistake that
follows from it waits.

**Origin**:
The declaration, earlier value or language rule that makes a context require a
type.

**Foreign idiom**:
A habit from another language, such as `var` or `len(xs)`, that has its own
diagnostic code naming the Sisu way.

**Generator rule**:
The part of the program fuzzer that writes one kind of syntax, type or built-in into generated programs. A language feature is done only when it has one.
_Avoid_: fuzz rule, grammar rule

**Generator gap**:
A function that a valid program in `tests/run` or `tests/run-fail` reaches and no fixed seed of the program fuzzer reaches. `fuzz/known_gaps.txt` lists the gaps that have a reason.

**Fixed form**:
Text that the program fuzzer's generator writes to reach a generator gap. It draws no byte of the input, so it moves no other part of a program. `every_variant_should_be_generated` does not read it, so a language feature needs a generator rule.

**Reference count**:
The number of references to a heap block; the block is freed when it reaches 0.
_Avoid_: refcount, retain count

**Counted type**:
A type whose values hold counted parts: arrays, strings, boxes, interface
values, and structs or enums with a counted part, and optionals of these.
Copying such a value retains each counted part. `i64`, `f64`, `u8`, `bool`,
`char` and structs or enums with no counted part are copied whole.
_Avoid_: reference type, heap type

**Owned reference**:
A reference that its holder must release exactly once. Every expression of a
counted type yields one; for an enum value, that is one reference to each of
its counted parts.

**Inline program**:
A whole program given on the command line with `-e` in place of a file.
Its diagnostics and panics name the source `<inline>`.
_Avoid_: one-liner, script

**Growing proof program**:
The one Sisu program that grows with the language: Sisu's own lexer in
`selfhost/lexer.sisu`, and later its parser. Each milestone is done only when
the program uses the milestone's feature where the feature fits. The tests
check that it prints the same tokens as `sisu build --emit tokens` for each
Sisu file of the compiler's tests that lexes without an error.
_Avoid_: self-hosting (the compiler is still written in Rust), bootstrap

**Nightly build**:
A build of `sisu` and its runtime archives from the newest `main` commit whose
CI passed, published once a day as a GitHub release. Sisu has no other releases.
_Avoid_: nightly (alone), release (alone), snapshot

**Install line**:
The `curl | sh` command that runs `install.sh` from `releases/latest/download/`.

**Sanitized build**:
An executable built with `--sanitize`. When it runs, it reports memory errors
and leaks.
