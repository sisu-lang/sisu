# Architecture

`sisu` compiles one Sisu source file into one native executable. It is a
pipeline: each stage takes what the previous stage produced and hands on
something closer to machine code. The stages run in one process, with LLVM
linked in as a library. Only the final link runs a separate program, the
system C compiler `cc`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="architecture/sisu-pipeline-dark.svg">
  <img alt="The Sisu compiler pipeline: source text flows through the lexer, parser, checker, mono, mir and codegen to LLVM, and the link step combines the object file with one of the two runtime archives into an executable." src="architecture/sisu-pipeline-light.svg">
</picture>

This page stays at the level of stages and the data between them. The code
and its comments hold the detail, and [GLOSSARY.md](../GLOSSARY.md) defines
the terms.

## The stages

**Driver** (`crates/sisuc/src/lib.rs`). Reads the command line, runs the
stages in order and prints diagnostics. `args.rs` parses the command line with clap into a `Mode`, one per subcommand plus `--version`
and the usage. `run/mod.rs` and `run/cache.rs` run clean programs from the executable cache,
or build in a private temporary directory, run them, and remove it. The `sisu` binary (`main.rs`) runs it on a thread with a 64 MiB
stack, and allocates with mimalloc. It reads at most 1 GiB of source,
so every span offset fits in a `u32`; a larger file is a tool error. The
commands `check` and `build` (without `--emit`) do not free the typed program,
the mir or the LLVM module: the process exits soon after, and the OS frees all
of its memory faster. `--emit`, `run` (which waits for the program) and the
fuzzer free them.
`fuzz.rs` runs the `check` path on raw bytes and asserts that every
diagnostic span and fix edit is well formed. It also asserts that every safe
fix, applied alone, deletes no comment, removes its diagnostic, and adds no
syntax error (ADR 0054). For an
input that checks clean, it also prints the typed tree, builds its mir and
runs codegen, and LLVM must verify the module. The program fuzzer adds two
modules, compiled only in tests and under the `fuzz` feature. `generate/`
turns fuzz bytes into a well-typed program, its standard input and a rewritten
copy that must print the same. `fuzz_program.rs` builds both at O0, at `-O2`
in one codegen unit, with `--rc-checks`, at `-O2 --codegen-units 4` and at O0
with `--no-take`. It runs each build and judges the runs
([ADR 0033](adr/0033-every-language-feature-has-a-generator-rule.md)).
`sisu check` and `sisu build --emit`
stop the pipeline early, as
[Developing Sisu](development.md#look-inside-the-compiler) lists.
`--format json` switches the diagnostics to JSON Lines, and `sisu explain <code>`
prints the explanation of a code and runs no stage. `lib.rs` builds one test
binary and `test_runner.rs` runs each `@test` function in a child process for
`sisu test` and `sisu verify`. `coverage.rs` numbers user coverage points before
`mono` and computes git diff scope.
`--timings` on `sisu build` and `sisu check` makes `timings.rs` record the
wall time of each stage that runs, and `report.rs` prints it to stderr.

**Lexer** (`lexer/`). Turns source text into tokens. A line break that can
end a statement becomes a `Newline` token, because statements end at
newlines ([ADR 0001](adr/0001-newline-terminated-statements.md)). A `;` between two statements on one line becomes a `Newline` too. An unnecessary one, such as a `;` at the end of a line, is dropped with W0007
([ADR 0028](adr/0028-a-semicolon-stands-in-for-a-line-break.md)). A `;`
after an attribute separates it from what follows. `@` also joins the item
starters that make a `;` before it unnecessary
([ADR 0055](adr/0055-attributes.md)). A `>` at
a line's end ends the statement when it closes a type annotation, as in
`b: Box<i64>`, or the type that `type Item = Box<T>` chooses. Any other `>`
there lets the line go on: a comparison, a header's type parameters, or a
call's type arguments. Function-type parameter lists stay open across newlines,
and a leading `->` continues a header or annotation. After a `)`, an identifier
does not continue a parameter list. A `??` at a line's end follows the same rule. It ends
the statement in `b: i64??`. Otherwise the line goes on to the operand of
`??`. A leading `|` (not `||` or `|=`) continues a header's type-parameter list or a `type Item:` bound list,
so multi-line `T | E` types stay open there. The lexer decodes a `char` literal and its escapes into one scalar value. It decodes a string literal into its text, so later stages never see the escape text. An integer
literal's token holds only its value; a diagnostic that quotes the literal as
written slices the source with its span. A string with `{expr}` parts
becomes a `StrHead` token, the expression's tokens, and `StrMiddle` or
`StrTail` tokens for the text between and after them. A `:` that ends an
interpolation's expression starts a `FormatSpec` token, which holds the spec's
text. The lexer interns each
name into a `Symbol` (`symbol.rs`), so the parser and checker copy, compare and
hash names as integers; `tir` and diagnostics hold the text as a `String`. After most errors
the lexer skips the bad text and goes on, so it records every one of them,
and the parser keeps the earliest per item. A bracket that is unclosed or does
not match is the exception: the run then reports one diagnostic and the parser
and checker do not run. A literal that is not closed can eat the closers after
it on its line, so after one, a closer also closes the brackets above its
opener that were opened before the literal, and the run goes on.

**Parser** (`parser.rs`, `parser/`, `ast.rs`). Turns tokens into a syntax tree, the AST.
It reports one error per broken item, then resumes at the next item. The
intact items go on to the checker, and a broken item keeps its name, so a use
of it is not reported as missing, and a second item of that name is reported
as defined twice. It parses a format spec's text into its alignment, width and precision, and
reports a malformed or unsupported one without breaking its item. An `enum` item parses into its variants, each with
an optional payload of labeled or unlabeled fields, and its methods. A `struct` item holds its fields, which have no `mut` (E0175), and its methods. A `match`
parses into its scrutinee and its arms, one per line, each a pattern, an
optional `if` guard, `=>` and a body; a pattern is one or more alternatives
joined by `|`. `if let` and `while let` take a pattern too, and so does
`let pattern = value else { block }` ([ADR 0044](adr/0044-let-else-and-jumps-are-expressions.md)).
The parser reads the value first, so a value that ends in `}` before `else` is
E0173 with a fix that puts the value in `( )`. The parser keeps a pattern with
no `else`; the checker reports it, as E0174 or by the value's type. `return`,
`fail`, `break` and `continue` are expressions, not statements. Each one takes
everything to its right that an expression can take, so
`a ?? return b ?? c` is `a ?? return (b ?? c)`. Postfix `?` parses as `ExprKind::Try`. A `?` followed by `.` (with optional
newlines between them) parses as `?.`. A lookahead leaves foreign ternary `? :`
to the foreign-infix diagnostic. It keeps `x? - 1` and `x?[i]` as postfix `?`.
An immediate `E0011` after `??` at the end of a line suggests `(x?)?`. A jump
at the end of an `if`, `while`, `for` or `match` header is an error if it would
take `{` as its value. A `name:` before
`loop`, `while`, `while let` or `for` is a loop label, which stays open to the end of
that loop's body; after `break` or `continue`, a name is the loop label when a
loop around the jump has it, and otherwise begins the value
([ADR 0034](adr/0034-loop-and-loop-labels.md)). A function, struct
or enum header may take type parameters, `<T, U>`, and a type may take type
arguments, `Stack<i64>`. A type parameter may take bounds, `T: Shape & Named`.
An `interface` item parses into its type parameters, the interfaces it
inherits after a `:`, and its requirements: a method signature with no body,
or an associated type, `type Item`. A struct or an enum lists the interfaces it
conforms to after its name, `struct Circle: Shape`, and may choose an
associated type, `type Item = i64`. An `extend` block,
`extend<T> Stack<T>: Eq { ... }`, parses into its type parameters, its target,
an optional interface and its methods; a broken one keeps the name of its
target. A `type Name<A, B> = T` item, a type alias, parses into its name, its
parameter names, which take no bounds, and the type it names; it ends at its
line, as a `const` does. In a type, `Self` is the conforming type, and `S.Item` is an associated type.
`any` before an interface name makes an interface value type, `any Shape`. A
type may stand in parentheses, `(any Shape)?`. A function type is `(T1, T2) -> R`, with optional `mut` or `move` parameter
modes. `->` groups to the right, and an optional function type needs
parentheses: `(() -> unit)?`. A result type is `T | E`, parsed as a flat chain
of error types so the checker can reject a second error type (`E0207`). `|`
binds tighter than `->` and is allowed inside type-argument lists. A closure parses as `x => expr`,
`(x: T) => expr`, or `(x, y) => { ... }`. A parameter can be named `_`. `any` is
a keyword only there, so `xs.any(...)` still names a method; `any Shape?` and
`any A & B` are E0165. In an expression, a `<` after a name starts type
arguments only when the tokens up to its `>` read as types and a `(` or `.`
follows, as in `first<i64>([])`; any other `<` compares. A `>=` that closes a
list, as in `let s: Stack<i64>= x`, splits into the `>` and the `=`. It reads
attribute lists (`@name` or `@name(label: value)`) before every declaration at
the top level and in a type body ([ADR 0055](adr/0055-attributes.md)). It rejects an item that nests deeper than
256 levels, because every later stage walks the tree recursively.

**Front end** (`front_end.rs`). Runs the lexer, parser and checker in order,
then `mono`, and returns the program and every diagnostic, in position order:
the checker's are merged in by position. The checker runs only when
every item has a name. `mono` reports E0030 for an associated type chain that
the checker's probe did not follow, and the front end then gives no program.
`sisu check` stops after the checker (`front_end::checked`), because it prints
no instantiation, so it does not find such a chain. `mono` also reports E0160
for a payload that can be 4 GiB or more (`payload_limit.rs`) when the checker
cannot measure it: an enum that holds an instance of a generic enum, or is one.
The checker finds the error for the other enums, so `sisu check` reports those.
`mono` reports E0163 when generic code passes its instance, array type or
expansion limits, and `sisu check` does not report it.

**Checker** (`check/`, `tir.rs`). Resolves every name, types every expression
and lowers sugar: `while`, `while let` and `for` become loops, `?.` and `??`
become `if let`, and `x += 1` becomes `x = x + 1`. A `+=` on a string field
or element, or an assignment that adds to its own field or element place,
becomes an `Append`. A local keeps `Assign` with `Concat` and appends in place
through the count-1 path of the join helper `@sisu_rc.concat.string`. A `push` on an array becomes a `Push`, and `xs?.push(x)` becomes a `Push` on a
`Some` place, not an `if let`. A compound write through `?.` becomes a
`Stmt::Compound` so lowering skips the operator on `None`. A `?.` `mut self`
call keeps its optional receiver and deferred arguments on `MutCall::safe`.
The checker emits `Place::Some` only where storage holds an optional. It folds
each top-level `const` to a literal and replaces every use of its name with that literal. A call to one of the
built-in prelude functions, `print`, `eprint`, `panic`, `read_line`, `dbg` and
`assert`, has its own rule. `panic(msg)` and `todo` become a `Panic` node of
type `never`, and `assert` becomes an `Assert` node of type `unit`. A format spec on a part becomes a padding and a precision. A precision on a
value that is not an `f32` or `f64` is an error. A method on an `f32` or `f64`, such as
`x.sqrt()` or `x.max(y)`, becomes a `Math` node, and a constant such as
`f64.pi` becomes a literal. The prelude file may extend a built-in type or a prelude or language interface,
and a user's file may not (E0155). So the integer types' `min`, `max`, `clamp` and
signed `abs` are Sisu functions in the prelude. The `contains` method on `[T]`
for `T: Eq` is too. A call of
one is a call of that function. `check/enums.rs` declares each enum and rejects
an enum or a struct that no value can be built of. `check/structs.rs` declares
each struct with its table indexed by `StructId`. One rule checks a write to a
field, to an
element of an array field, or to a field of a struct in a field. Its root must
be a `let mut` or a `mut` parameter. `check/moves.rs` runs the linear move check
for `NoCopy` types, `move` transfers, loop summaries, held reads and overlap
errors ([ADR 0057](adr/0057-move-only-structs.md)). `tir::layout_enums` then finds the payload
fields and the struct fields that close a cycle. These go behind a box. It also
finds the enums and structs that hold a counted part. An enum and a struct are
nodes of one holds-inline graph. In a generic enum the box goes on the declaring
enum's own field, not on one inside a generic type it names. Building a variant, `Expr.Num(2)`, becomes a `Variant` node
([ADR 0019](adr/0019-enums-are-values-named-through-their-enum.md)).
`check/names.rs` owns the maps from a top-level name to its item. Each position asks it one
question: what the name means here. The positions are a value, a callee, a type, a bound, a
pattern, a path and a path call. Each has an order of its own for the meanings, and a path and
a path call share one. In a call, the innermost binding wins, so a local hides a function and
reports `E0052` with the local's type and the hidden function. Declared user and prelude
functions can be used as values (`TypeKind::Function`); non-`fn` built-ins stay `E0105`. The module also poisons a rejected or broken item, so a use of it gives
no error of its own
([ADR 0049](adr/0049-one-name-resolver-and-one-poison-rule.md)).
`check/expectation.rs` holds `Expectation`, what the context expects of a value: nothing, a
required type, a poisoned context (`Poisoned`), or a member of a join. A required type holds an
`Origin`: the declaration, the earlier value or the language rule that made the context
ask for the type. An E0032 shows it. An origin is a declaration, an assignment to a local
name, or the first bare `break` of a loop. It can also be the argument that bound a type
parameter.
Other forms wait and hold no origin: operators, patterns, field, index and compound assignments,
`while` conditions and match guards. The fallback of `??`, a `Some` value, and a generic field,
payload or prelude parameter hold no origin either. `check/expectation.rs` maps an origin to its
fact, and the registry gives the words. A fact with a span in your code is a secondary label.
A fact with a span in the prelude is a note. An `if` condition or an index gets a primary label
that names its rule. A
mistake that follows from a poisoned context waits for the next run.
`check/reports.rs` holds `Diagnostics`, the checker's list of diagnostics, and `Reported`, a
zero-size token. Only an error and `proof` make one, and each poisoned value and each poisoned
item holds one. `proof` is a promise of an error. The end of the check verifies in a debug build
that each promise has an error in the list or a parser mark. A rollback cuts and puts back the
promises with the diagnostics, and the list has no `DerefMut`.
`check/pattern.rs` checks each pattern against the type at its position and
declares the names it binds. `if let` on an enum becomes a `match` whose `_`
arm is the `else`, and `while let` on one a loop around a `match` whose `_` arm
breaks. `check/stmt.rs` checks a let-else as one `tir::Stmt::LetElse`, not as
sugar: the value and the pattern go through the code of `if let`, the `else`
block is checked before the pattern binds anything and in its own scope, and
the names go in the enclosing scope. An `else` block that can finish is E0172.
A `return`, `break` or `continue` is an expression of type `never`, and
a jump where a value must be used is E0043. A `break` or `continue` names its loop in `tir` by depth, the number of
loops out from the innermost, and a `break` may carry a value; the loop's type
comes from its `break`s, and `while true` gets W0009. A `while` whose
condition nothing in the loop changes gets W0011. `check/exhaust.rs` runs
Maranget's usefulness algorithm over each
`match`'s arms: a `match` that misses a value is an error that names one it
misses as a pattern, such as `Mul(_, _)`, and an arm that no value reaches is
a warning. The same check rejects an `if let` or `while let` whose pattern
always matches. `check/recursion.rs` walks the `tir` of each function and gives
W0010 when the function calls itself on every path. After a check with no
error, `check/unused_names.rs` walks the uses that the checker records, out
from `main` and each function, method and constant whose name starts with `_`.
It gives W0012 for an item or an `extend` block that no live code uses. It gives W0013 for a field that live
code does not read or a variant that it does not build. It gives W0014 for a local
or parameter of live code that nothing reads. It gives W0016 for a `let mut` that only writes to a copy of a place.
`check/operator.rs` checks operators (arithmetic, comparison,
equality, `is` and `??`). `check/branch.rs` checks `if` and `if let`. `check/join.rs` finds the one type of a
join: the type of one member that each other member converts to. The members are the branches of an
`if`, the arms of a `match`, the elements of an array and the `break` values of a loop. They are also the
two sides of `??` or of an operator, and the arguments of one type parameter of a call.
`check/infer.rs` holds the inference table of a function. Each `None`, `[]`, integer literal and type
parameter of a call is a variable there until a join or a later use settles it. A `let` without a
type keeps those variables open for the uses in its body, and no variable reaches `tir`
([ADR 0052](adr/0052-a-join-takes-the-type-of-one-of-its-members.md),
[ADR 0053](adr/0053-a-type-comes-from-the-uses-in-its-body.md)). `check/use_report.rs` reports
disagreeing uses together, open uses that need a type at once, self-containing types, and closed
integer literals beside `f32` or `f64`. `check/call.rs` checks calls, method calls and constructors. `check/member.rs`
checks fields and methods found through `.` and `?.`,
including the methods of `extend` blocks.
`check/alias.rs` resolves each type alias before any signature, each after the
aliases that its body names, so a chain of any length needs no recursion; an
alias that reaches itself is E0161. An alias is a `Type`, never an item: a use
is `Type::subst` of the body over the arguments, through one memo for the whole
check, and the body names its parameters by place, so an alias applied to its own
parameters is its body. A written type stops at 256 levels (E0071) and at
100,000 distinct types (E0162). A bound or an associated type in a body that names
a parameter is checked at each use. A struct, an enum, an optional or a number
type that an alias names behaves like the target type. Later stages see no alias.
`check/generic.rs` handles type parameters. It checks a generic function,
struct or enum once, at its definition, with each type parameter an opaque
`TypeKind::Param`. A value of a type parameter can be moved, stored, passed,
returned, put in an array or a field, wrapped in `T?`, and called with the
methods of its bounds. An operator on one needs a bound that gives it:
`Eq` gives `==` and `!=`, and `Ord` gives `<`, `<=`, `>` and `>=`. Without
the bound, the operator is E0139. A call takes its type arguments written out, or
infers them from its receiver, its arguments, and the expected type. Later uses
on its `let` binding can settle them too
([ADR 0053](adr/0053-a-type-comes-from-the-uses-in-its-body.md)). `tir`
keeps the type parameters, and a call records the type arguments it chose.
`check/interface.rs` declares each interface, with its type parameters,
requirements and inherited interfaces, and reads each bound. A bound gives
the interfaces it names and every interface they inherit. `check/conform.rs`
records the conformances of structs, enums and `extend` blocks. It checks that
each meets its requirements and the
conformances it needs (E0152, E0154). `check/extend.rs` finds the methods of an `extend` block and checks
head-disjoint associated-type overloads. It also handles `extend I` blocks,
which add static methods to every conforming type (and `any I`). `check/assoc.rs` resolves
associated types and associated-type bindings (E0197 for disallowed
projections): it replaces an associated type of a known type with the type its
conformance chose. `check/closure.rs` checks closure expressions, infers
parameter types from context, and collects copy captures. `check/iterate.rs` lowers an `Iterator` loop to a hidden `let mut` local and a
`while let` loop. It emits `Stmt::ForIter` for any other `Iterable`, and keeps
`Stmt::ForArray` for arrays.
`check/bound.rs` checks a method call on a value
of type `T`: the name is a requirement of the interfaces of `T`'s bounds, and
the call becomes an `InterfaceCall` node in `tir`. `conformance.rs` finds the
conformance that covers a type, for the checker and for `mono`.
`check/any.rs` handles interface values. `any I` is `TypeKind::Any`. An
interface cannot be `any` when it, or an interface that it inherits, has a
generic method, a `Self` besides the receiver, an associated type, or an
inherited interface with `Self` in its arguments (E0164);
`why_not_any` keeps each answer, so a long chain of inheritance costs no more
than its length. A value converts to an `any` type wherever the checker expects
one: an annotation, an argument, a field, an element, a `return`, a tail, an
assignment, a branch join, a `break` value, a `??` default and a variant
payload. It gets a `ToAny` node when its type conforms to `I` and is not an
optional. An `any I` conforms to `I`, to every interface that `I` inherits and
to `Display`; a program cannot write or replace that conformance (E0155), and
`==` on one is E0159. An argument binds a type parameter before the expected
`any` type does (`check/generic.rs`). A method call on an `any` value is an
`InterfaceCall`, as through a bound. The walks that
follow the depth of a type grow the call stack when it is low (`stacker`), so a
deep type does not overflow it. A type argument that does not conform to a bound is an error at the call (E0154).
`lang.sisu` holds `Range<T>` and the language interfaces `Display`, `Eq`,
`Ord`, `NoCopy`, `Iterator`, `Iterable`, `Error` and `Convert<T>`. `Error`
has a default `source` method that returns `None`. The front end checks
`lang.sisu` before the prelude. `hidden.sisu` loads right after `lang.sisu` at `PRELUDE_BASE`. Its
type names start with `$`, which user source cannot lex. It declares
`$ArrayIter<T>`, `extend<T> [T]: Iterable`, and the `Range` conformances. It
also declares the lazy adapters (`$MapIter`, `$FilterIter`, `$TakeIter`,
`$TakeWhileIter`, `$FilterSomeIter`) and lazy `Iterable` methods (`map`,
`filter`, `take`, `take_while`, `filter_some`). `prelude.sisu` declares `Option<T>`, `Result<T: NoCopy, E: NoCopy & Error>`,
`extend string: Error {}`, `IoError`, `read_file`, and `write_file`. It also
declares the eager `Iterable` methods (`count`, `any`, `all`, `find`, `fold`,
`to_array`, and `sum` for all ten number types).
`check/prelude.rs` lowers prelude-only calls `file_read`, `file_write`,
`file_text` and `file_reason` to `tir::ExprKind::File`.
String `s.lines()` lowers to `tir::ExprKind::Lines`, and `s.lines().len()`
lowers in mir to `Rvalue::LenLines`.
For a result `T | E` (the same type as `Result<T, E>`), the checker rejects
a second error type (`E0207`), `any Error` (`E0208`), and a non-`Error` right
side (`E0154`). A plain value of type `T` lifts to one-layer `Ok`. `??`
unwraps a result to its success or fallback (`T` or `never`). Short patterns
in `if let`, `while let`, and `let ... else` report `E0131`. An unused result
reports `E0209`. Printing a result directly warns with `W0015`. `check/fail.rs` checks `fail`, `?`, and `?.` on results against the enclosing function or closure return type.
`fail` or `?` on a result needs a result return type (`E0213`).
`?` on an optional needs an optional return type (`E0214`).
`?` on a plain value reports `E0215`. A missing `Convert<F>` reports `E0216`.
It lowers `fail` to `return Err(conv(e))`, typed `never`.
It lowers `?` to a `match` that returns early on `Err` or `None`, before `tir::Expr::exits` is set.
When `main` returns `unit | E`, `build_entry` synthesizes a `$entry` wrapper (`tir::Program::entry`).
The wrapper calls `main`. On `Err`, it collects `to_string()` and up to 32 `source()` texts, calls `ExprKind::MainFailed`, and returns `1`.
On `Ok`, it returns `0`. `print`, `eprint`, an
interpolation and `to_string()` use `Display`, `==` and `!=` use `Eq`, and `<`,
`<=`, `>` and `>=` use `Ord`. The compiler generates conformances for
numbers, `bool`, `char`, `string`, arrays, optionals, structs and enums. A type
can replace a generated conformance with its own (E0152, E0159). `lang.rs` makes the
`tir` of an operator for a type it knows: the node that the operator always
had when the compiler wrote the conformance, and a call of the method when a
program wrote it. `NoCopy` marks a move-only struct or a generic parameter that accepts one. `print` of an optional gives W0015 and
`to_string()` does not
([ADR 0036](adr/0036-every-type-prints-and-printing-an-optional-warns.md)).
`check/cycle.rs` then rejects a program whose instantiations would never end
(E0140). Its graph has a node for each type parameter of every declaration,
a node for each interface, and an edge for each type argument that names a
parameter, with a weight: the depth at which the argument nests the
parameter, so `[T]` for `T` weighs 1. A call through a bound reaches every
conformance of its interface. A cycle with a total weight above zero is the
error ([ADR 0023](adr/0023-generics-are-monomorphized-and-checked-at-the-definition.md)). The checker
goes on after an error. A second mistake in one expression can wait for the
next run. Most expressions that fail return a poisoned value, typed when the source states its
type apart from the poisoned part and untyped otherwise. The goal is that
one mistake gives only true errors
([ADR 0049](adr/0049-one-name-resolver-and-one-poison-rule.md)). A call with a
failed part keeps the result type of its callee in one case. The receiver or a written type
argument must bind each parameter that the type names. Otherwise its result is untyped. Then
the checker still checks the code that uses a typed value. `check/attribute.rs`
checks each declaration's attribute list against one table (`ATTRIBUTES`):
unknown names, allowed declarations, duplicates, conflicts and arguments. It
stores `@inline`, `@noinline` and `@test` on the signature and warns with W0017
at each use of a `@deprecated` declaration. Deprecation does not reach `tir`.
In `CompileMode::Check`, `main` is optional when at least one `@test` exists.
`CompileMode::Test` and `CompileMode::Verify` never require `main`. `unused_names.rs` roots live code at `main`, every `@test`
function and `_`-prefixed items. A program with
no errors comes out as the typed tree, `tir`, which `mir` is built from. A type
in `tir` is a 4-byte `Type` handle into one table (`types.rs`), as a name is a
`Symbol`; its `kind()` gives the structure, and equal structures get the same
handle.

**mono** (`mono.rs`). Monomorphization. Starting from the declarations that are
not generic, it copies each generic function, struct and enum. It makes
one copy for each list of type arguments the program reaches. It substitutes
the arguments into every type. Each copy is named as a program writes it:
`first<i64>`, `Stack<string>.peek`, `Tree<i64>`. A method is copied only when a
call reaches it. `mono` then lays out the enums and
structs again with `tir::layout_enums`. An instantiation can close a cycle that
no declaration has. A call of a requirement through a bound is an
`InterfaceCall` in `tir`; `mono` replaces it with a call of the method of the
conformance that the type argument has, so `total<Circle>` calls `Circle.area`
directly and dispatch is static. It does the same for an operator on a `T`,
through `lang.rs`: `a == b` on a `T` that is a `Circle` with a written `Eq`
calls `Circle.eq`. It replaces an `InterfaceCall` on an `any`
receiver with a `DynCall`, a call through the table of the value, and each
`ToAny` makes it reach every method in the table of the converted type; a
`ToAny` whose operand already has the target type is removed. A `mut self` call
through `any` keeps `muts[0]` set on the `DynCall`, so lowering owns the
receiver. It also
replaces each associated type with the type its conformance chose. It reports E0030 for a loop or a chain of more than 128
choices that the checker's probe did not follow. It then gives no program. It stops with E0163 when generic code passes 16,000 instances
(`INSTANCE_LIMIT`), 16,000 distinct generic array types (`ARRAY_TYPE_LIMIT`) or
500,000 expansion units (`EXPANSION_LIMIT`). A method of an `extend` block that names an
interface puts the interface between its type and its name, as in
`Celsius.Convert<Fahrenheit>.convert`. Two conformances can then each hold a
method of one name. `mir` and codegen see only concrete types, and a program
with no generic declaration passes through, apart from those method names.
The first line of `--emit tir` says whether `mono` took this fast path.
A requirement can take `mut self` while the method that `mono` picks takes
plain `self`. Then `mono` rewrites the call. The receiver is no `mut` part any
more: its value is read before the call, and nothing is stored back.
`mono` starts from the user's functions only. It lowers `Stmt::ForIter` to a
`while let` loop, or directly to `Stmt::ForArray` when a type argument
resolves to `[T]`. In `CompileMode::Program`, it
omits `@test` bodies while keeping `FuncId`s remapped. In `Test` and `Verify`
modes, it roots at `@test` functions. A prelude function joins the program when a function that the program has calls it. `--emit tir` prints the
program after `mono`, with the prelude functions that it reaches.

**mir** (`mir/`). The mid-level IR between `tir` and LLVM IR
([ADR 0025](adr/0025-mir-holds-every-count.md)), built on the build path only,
so `sisu check` does not pay for it. `mir::build` lowers each function of `tir` to
typed locals and basic blocks (`lower.rs`). Every copy, move and release is its
own statement. `mir::build_with` takes `Takes::Off` for the hidden `--no-take`
switch. A plain, non-aliased local `mut` argument passes its slot directly with
no temporary copy. Lowering can also take a marked `mut` argument out of its
place with no copy. The path must go through struct fields, array elements and
boxes from a local root. After the call, lowering stores the value back with no
release. When two taken arguments on one root can overlap, lowering emits a
run-time index test.
The test branches between the take path and the copy path. Rule 6 in
`certify.rs` tracks open takes per root and index local. It accepts differing
integer literals and branch guards on the edge into the take block. Parameter inference (`params.rs`,
[ADR 0029](adr/0029-parameters-are-borrowed-unless-consumed.md)) then finds
counted parameters that their functions only read. It marks them borrowed and
passes those arguments in place. It receives `main: Option<FuncId>` from
`program.entry` (falling back to `f.name == "main"`). A function that tests an owned parameter with
`match` or `if let` is lowered again. After `params::rewrite`, `mir/adapt.rs` builds fixed-ABI wrappers.
Function-value thunks (`<name>.value`, or `<name>.value.<k>` for prelude
functions) take an opaque `env` pointer. Each thunk releases copyable plain
parameters that the wrapped function borrows. It copies plain move-only
parameters that the wrapped function owns, and never releases move-only plain
parameters. `mir/adapt.rs` also builds borrowing adapters (`<name>.borrow`)
for written `Display.to_string` and `Eq.eq` methods whose counted parameters are
owned. `Function::references` records both direct calls and `Rvalue::FuncRef`
so split builds export referenced targets. The call graph's strongly connected components come from
`graph.rs`, which the checker's search for recursive enums shares. The reuse
pass (`reuse.rs`, [ADR 0030](adr/0030-match-takes-its-scrutinee-apart.md)) runs
next, before the ownership pass, and builds each box of a construction into the
block that a `match` arm took apart when it held that box alone. The
ownership pass (`ownership.rs`) then decides each read of a counted local by liveness (`liveness.rs`): a read that is the local's
last use moves its reference instead of sharing it, so a later write to the
array it holds can skip the copy
([ADR 0007](adr/0007-arrays-are-values.md)). The hoist (`hoist.rs`) moves the
`make_unique` of an array a loop writes to the loop's pre-header
([ADR 0021](adr/0021-a-loop-makes-its-written-arrays-unique-before-it-starts.md)).
Precise drops (`drops.rs`) runs after the hoist and shares the per-local
liveness walk in `liveness.rs`. It inserts plain `release` and `free` statements
for copyable counted locals and reuse tokens. It places them at dead owned
parameters, dead definitions, last non-consuming reads, and branch entries. It
skips edges into always-aborting subgraphs dominated by the local's scope when
no aborting block redefines the local. It also skips `IfPresent`'s `none` edge,
and splits critical edges when needed. This moves dead drops
before recursive tail calls so LLVM `-O2` eliminates them.
An array `push` is a statement of its own. It decides on the block's count
itself, so the hoist neither moves it nor bars its array. It also counts as a
clobber for pair removal and for the quiet functions of the prelude.
A `push`, write, compound write or `mut self` call through `?.` uses
`if_present_all` and `rewalk_optional_place`. They test every optional step
before the right side or arguments run, and again before writing or storing
back. For multi-step chains, `if_present_all` emits one
`Terminator::TestPresentChain` so `mir`, codegen and the certifier stay linear.
When `sisu verify` records branch coverage, `TestPresentChain` carries per-step
coverage IDs that codegen emits along its cursor loop.
In the second pass, presence tests run before `MakeUnique`, so a `None` no-op
copies nothing. A `?.` `mut self` call on a local root takes when the take
rules hold. Using `--no-take`, or a same-root `mut` argument
copies in and tests again on store-back.
The certifier (`certify.rs`) proves each `Some` of `Store`, `Take`, `Copy`,
`Read`, `Push` and `MakeUnique` with such a test.
Elaboration (`elaborate.rs`) then removes each remaining scope release that
only empty paths reach. Remaining scope releases cover move-only non-token
locals and single-site guarded temporaries. It makes one that only owned paths
reach a plain release. Codegen therefore stores the zero value on a move only
for a local that a conditional release still tests (for every local under
`--rc-checks`).
Pair removal (`pairs.rs`) then turns a copy that is only borrowed within a block
into a borrow, and its release into an `end`. This includes intra-block `copy`
and `release` pairs that `drops.rs` brings together. A slice of such a copy that is not
`safe` reads it in place and holds no count; a `safe` slice keeps its copy. A
call of a prelude function that writes and frees nothing its caller can reach is
a quiet call (`params::quiet`), and a copy can become a borrow across it. A user
function is never quiet.
Shift elision (`shifts.rs`) upgrades shifts whose amount is a single-definition
masked or constant local in range to unchecked shifts.
Debug builds of the compiler end with the certifier (`certify.rs`), which
checks on every path that each owned reference is moved or released once and
that nothing writes or changes what a borrow reads.
Codegen also runs `nonneg.rs` on each function to find `i64` locals that never
hold a negative value.
Shared statement and terminator effect classification lives in `effects.rs`,
which `params.rs`, `liveness.rs`, `drops.rs`, `pairs.rs`, and `certify.rs` all share.
A call through the table of an `any` value (`dyn_call`) has a fixed convention, not an inferred
one: its receiver is borrowed and every other argument is owned, and the entry of the table adapts
to the method's own flags. It may run any written method, so it is a clobber, as a call is. A
conversion to `any` (`to_any`) consumes its operand. A call through a function
value (`Rvalue::CallValue`) uses a fixed convention too: copyable plain
parameters are owned, move-only plain parameters are borrowed as a read, `mut`
parameters cross as in-out pointers, and `move` parameters are owned.
`tir` carries no moves. In `CompileMode::Verify`, `mir` emits
`Statement::RecordAssert` for each `assert` and `Statement::Cover(id)` at each
coverage block entry. `--emit mir` prints the result.

**Codegen** (`codegen/`). Walks `mir` and builds an LLVM module through the
[inkwell](https://github.com/TheDan64/inkwell) bindings. Each Sisu function
becomes an LLVM function named `sisu.<name>`, and each method of a struct or an
enum one named `sisu.<Type>.<method>`; an instantiation keeps the name `mono`
gave it, as in `sisu.first<i64>`, `sisu.Stack<string>.peek` and
`sisu.Celsius.Convert<Fahrenheit>.convert`. Codegen also emits a C `main` function. The C startup code calls it to run
`mir.main` (`sisu.main`, or `sisu.$entry` when `main` returns `unit | E`). It
passes `args` (a `[string]` built from `argc` and `argv`) when the entry
function takes them, and returns its exit code. On a failing `main`,
`Rvalue::MainFailed` copies up to 33 `(ptr, len)` pairs and calls
`sisu_main_failed`. In `CompileMode::Test` and `CompileMode::Verify`, unit 0 emits a C
`main` that calls `sisu_test_init` and dispatches one `@test` function by index.
In `CompileMode::Verify`, unit 0 defines `@__sisu_cov` with external linkage
and hidden visibility, and every other unit declares it. Integer overflow
and division by zero call `sisu_panic` instead of wrapping
([ADR 0003](adr/0003-arithmetic-panics.md)). A `Panic` node, which `panic`
and `todo` lower to, calls `sisu_panic_message` with its location and
message, then ends the block with `unreachable`. A failing `assert` calls `sisu_panic_assert` or `sisu_panic_assert_cmp` from
a cold block. Comparison formatting uses a `noinline`, `cold`
`sisu_assert.format.<T>` helper per operand type. Codegen gives each prelude
function two more last parameters, a pointer and a length: the source location
of its caller. A panic in the function reports that location, so it names the
user's call and not a line of the prelude. The helpers that call a written
`to_string` or `eq` of a prelude type pass the location `<prelude>`, because
one helper serves every caller of its type. A `Math` node becomes an LLVM
intrinsic, except `hypot`, which calls `hypot` from `libm`.

`codegen/abi.rs` declares every runtime function from two tables: `RUNTIME`
for `crates/runtime`, and `ALLOCATOR_RUNTIME` for the fast allocator symbols in
both allocator archives. Unit tests read all three crates and fail when an
export has no row or a row's types differ from its signature. Without `--rc-checks`, blocks aligned to at most 8 bytes call `sisu_alloc_small` (for
constant sizes up to 128 pointer words), `sisu_alloc_fast`, and `sisu_free_fast`.
Large zero scalar fills (at least 128 KiB) call `sisu_alloc_zeroed`. With `--rc-checks`
or higher alignment, codegen calls
`sisu_alloc` and `sisu_free`. Both families carry LLVM's allocator attributes
as matched pairs. At `-O2`, LLVM may delete an allocation and its free when it
can compute every read without the heap block. For example, it can fold an
array's length or an element of a fill. The largest allocation the size checks allow
(about 2^63 bytes) aborts with exit code 134 when its allocator call remains;
at `-O0` every such allocation aborts. On Linux, a smaller request that the
machine cannot back can succeed in a default build, because mimalloc maps
memory without reserving it and the kernel overcommits; the program may then
end with 137, from the out-of-memory killer, once it touches memory the
machine cannot back. An allocation can still fail at once with 134, when the
kernel refuses a request far beyond RAM plus swap
([ADR 0031](adr/0031-compiled-programs-allocate-with-mimalloc.md)).

`codegen/layout.rs` defines value layouts in memory. It holds LLVM types, box,
array, and string block layouts, and count-word helpers (`load_count`,
`load_string_count`, `store_count`, `init_count`). It also holds optional
accessors (`empty`, `has_value`, `optional`, `optional_value`) and `niche`.
Last come array and string word helpers (`value_block`, `value_data`,
`value_len`, `make_value`, `load_words`, `load_live_words`), `heap_size`, and
TBAA tags with their tagged loads and stores. Without `--rc-checks`, count loads
carry `!range` and `!noundef` (`[1, 2^63)`, or wrapping to include `i64::MIN`
for strings). Proven-live loads of non-optional array and string pointers carry
`!nonnull` and `!noundef`.

Heap blocks such as arrays, strings and boxes carry a reference count in front of their data
([ADR 0005](adr/0005-reference-counting.md)). Codegen emits `sisu_rc.retain` and the
per-type release and drop helpers.

An enum value has no heap block of its own. It is a tag and its variant's
payload, held inline in `%sisu.<Enum>`, with a struct `%sisu.<Enum>.<Variant>`
per variant laid over the payload storage. An enum with no field in any variant
is its tag integer, with no struct. A stored tag load with spare bit patterns
carries `!range` and `!noundef`. A payload field that closes a cycle
holds a box instead: a counted heap block, `%sisu.box.<Enum>`, that holds a
value of the enum. Each enum gets `sisu_rc.eq.<Enum>`, and an enum with a
counted part also gets `sisu_rc.retain.<Enum>` and `sisu_rc.release.<Enum>`,
which switch on the tag. A box whose count reaches zero is not freed by
recursion. It joins a pending list, linked through its dead count word, and
`sisu_rc.drain.<Enum>` frees the boxes on the list one by one, so the stack
stays the same size for a value of any depth. A field of an enum on the same
cycle that is held inline, such as `Two<Expr>.Both`'s `Expr` in
`enum Expr { Pair(Two<Expr>) }`, is walked in place with the same lists.

A struct value has no heap block, no tag and no count. It is `%sisu.<Struct>`,
with its non-empty fields inline in the order of the declaration. A copy copies the
fields. A field that closes a cycle holds a box, `%sisu.box.<Struct>`, as a
payload field of an enum does. The struct and the enums on the cycle share the
pending lists and `sisu_rc.drain`. A struct over 256 bytes stays in memory. In
`mir`, a struct is an `Rvalue::Struct`, and a field is a `Projection::StructField`.
A write to a path first makes each outer array and box on it unique, from the
outermost, with `MakeUnique`. Whole-field overwrites of a boxed struct field
drop the old box into a reuse token via `sisu_rc.drop_box.<F>`, then store into
it. So a copy keeps the value that it had.

A drop that recurses through an array, an enum or a struct outside the cycle
counts its depth ([ADR 0038](adr/0038-deep-drops-defer-past-a-depth-limit.md)).
`codegen/deep.rs` finds the drop functions that count, and the drop weight of
each. A counting drop function adds its weight to the global `sisu_rc.depth`,
and puts the depth back before it returns. At or above the depth limit, 256,
it gives its block and its own address to the runtime's `sisu_drop_defer`,
sets the global `sisu_rc.deferred`, and returns. The drop that brings the
depth back to 0 calls `sisu_drop_drain` when that flag is set.

An `any` value (`codegen/any.rs`) is two pointers: the data and a table. The
value sits in a counted box, `{ i64 count, T value }`, shared by copies.
`sisu_any.drop.<T>` releases it when its count reaches zero. The table is one constant global for each conforming type
and `any` type, such as `sisu.Circle:Shape`. Slot 0 holds the drop helper.
Slots 1 and 2 hold the `print` and `dbg` helpers. Slot 3 (`COPY`) holds the
box copy helper. Then follow one entry for each requirement of the interface,
its inherited interfaces and `Display`. Last follow pointers to each other
interface's table, so an upcast allocates nothing. A `DynCall` calls an entry
indirectly and adapts to the concrete method's flags. For a `mut self` call
(`muts[0]` true), lowering owns the receiver. Codegen calls
`@sisu_any.unique` before the entry call. That helper copies a shared box and
keeps an unshared box. `(any I)?` stores `None` as a null data pointer.

A function value (`codegen/closure.rs`) is `{ ptr code, ptr env }`. Named
functions and capture-free closures store a null `env` and allocate nothing.
Capturing closures allocate one counted block `{ i64 count, ptr drop, slots... }`
with an internal `sisu_env.drop.<func>` helper in the creating unit and deep-drop
accounting in `codegen/deep.rs`. Optional function types store
`None` as a null `code` pointer. Indirect calls use `CallSig::emit_call` with
`raw_receiver` set, and release calls `sisu_rc.release.fn`, which checks for a
non-null `env`. `codegen/show.rs` prints a function value as `<(T1, T2) -> R>`,
and `show_written` and `call_written_eq` call the MIR borrowing adapters.

`mir/lower/pattern.rs` lowers `match`, `let ... else`, and `if` or `while`
condition clauses. It lowers short-circuit `&&`, `||`, `!`, and `is` clauses
directly to branch targets with no temporary `bool` values. For `match`, it
evaluates the scrutinee once into an owned temporary. It then tests the arms'
patterns against it in order, reading a boxed field through its box. An arm with
alternatives tries them in order. A failed guard falls through to the next
alternative, and then the next arm. The first arm that matches adds
1 to each value it binds, releases the temporary and runs its body. Each arm
assigns its value to the same local. `codegen/matching.rs` emits the switches
on a tag or a value that the tests become, and after the last arm a call to
`llvm.trap`: the checker has proved that some arm matches, and a checker bug
must not become undefined behaviour.

The same file lowers a `tir::Stmt::LetElse`. It tests the pattern as a `match`
arm does, runs the `else` block on the fail edge, and binds the names on the
pass edge. The names last to the end of the enclosing block, not to the end of
an arm. Each jump out of the block releases move-only bindings and ends
borrowed ones; `mir::drops` drops copyable bindings and reuse tokens. A
`let mut` name takes no borrow: it copies its value.

An array is one counted heap block too: a header of three `i64`s, the count,
the length and the capacity, then the elements. A new block's capacity is its
length. An array value is three words, `{ block, data, len }`: the block, its
first element and its length. A value that covers its whole block has `data` at
the block's first element and `len` equal to the header's `len`. A function
takes an array as three scalar parameters, and its length parameter carries
`noundef` and `range(i64 0, largest() + 1)` (`range(i64 0, 2^63)` for a string).
A function returns the three words, and its caller assumes with `llvm.assume`
that the returned length is in that range. A
`[T]?` keeps its `None` in a null `block`. Each array type gets the same helpers, such as
`sisu_rc.release.[i64]`, plus `sisu_rc.unique.[i64]`, which copies the block
before a write when another holder shares it. A loop makes the arrays it
writes unique once, before it starts, when nothing in the loop shares them,
so the writes inside it skip the count check (ADR 0021). An index out of
bounds calls `sisu_panic_bounds`. Bounds checks use a signed compare for indices
that `mir/nonneg.rs` proves non-negative, and an unsigned compare otherwise.
Codegen tags array header fields, count updates, and count checks with one TBAA
tag. It tags array elements with another, so LLVM knows an element write leaves
header fields unchanged. A length load also carries `!range`
and `!noundef`, so LLVM knows that an array length is in `[0, largest()]`
(and a string length is in `[0, 2^63)`); `xs.len()` reads the length word of
the value, with no load. `init_array_header` (called by `alloc_array` and
`define_array_fill`), `array_push`, and `array_pop` are the only writers of a
length. `array_push` stores `len + 1` only after it checks that this many
elements fit, and `array_pop` stores `len - 1` only when `len > 0`. Equality on
`[u8]`, `[i64]`, `[char]` and `[bool]` arrays compares their bytes with `memcmp`.

A string is one counted block with a header of three `i64`s: the count, the
length and the capacity, then the UTF-8 bytes. A string value is three words
too, as an array value is: the block, the first byte and the length. A literal
is a read-only private global, deduplicated within each LLVM module. Its count
is the immortal sentinel `i64::MIN`, so `CopyStr` writes no count.
`sisu_rc.retain.string`, `sisu_rc.release.string`, and array fill sharing skip
negative counts. With `--rc-checks`, they compare for exact `i64::MIN`, so a
corrupted negative count faults. `sisu_rc.trim.string` skips read-only blocks
and leaves the count check to `sisu_rc.release.string` on its copy path. `+` appends in
place when the left operand's count is 1, growing the block through
`sisu_realloc`, and copies otherwise. A literal's count is `i64::MIN`, so it is
never reused in place. An `Append` reads its place, evaluates the text, and
checks the count last. It appends in place only when nothing else holds the
string or an array on its path. `chars()` and `bytes()` build a new array from the
string, and `string(cs)` encodes a `[char]` into a new block. An interpolation
allocates one block sized for the most text each part can give, plus the width
of each padded part, then writes the parts into it, padding each part in place. With `--rc-checks`, these helpers check each count before they
change it, and `main` calls `sisu_rc_check_exit` before it returns.

**Large values and `mut` parameters** (`codegen/layout.rs`, `codegen/abi.rs`,
[ADR 0048](adr/0048-a-large-value-stays-in-memory.md)). A value of an LLVM
struct type over 256 bytes stays in memory: in codegen it is a pointer to a
stack slot, and each copy is a `memcpy`. A plain parameter over the limit is a
pointer to the caller's memory. A result over the limit goes to a pointer that
the caller gives as the last argument. Every `mut` parameter crosses as one `noalias noundef nonnull` in-out pointer in
its own position and mutates the caller's slot in place. Non-empty `mut`
pointers also carry `writable` and `dereferenceable(size)`.

**LLVM 23**. When `sisu` builds an executable, the LLVM context of each
unit discards the names of values, such as `%call`. Only the IR text shows
them, so `--emit ir` and `--emit ir-raw` keep them. A debug build of `sisu` verifies the module first; a release
build does not. Runs `always-inline,mem2reg` (`always-inline,function(mem2reg),asan`
with `--sanitize address`). That pipeline inlines `@inline` functions and turns
stack slots into registers. With `-O2` or `-O3`, it runs `default<O2>` or `default<O3>`. Then it splits
small struct `phi` nodes into scalar `phi`s and cleans up each changed
function. At `-O0`, after the first size check, it checks for any remaining
`alwaysinline` definition. If it finds one, it runs `always-inline` alone, runs
the size check again, and then runs the rest of the pipeline. Then it
emits object code for the machine `sisu` runs on, x86-64 or ARM64. Four
limits keep the build time linear in the size of a function. Without `-O`,
codegen ends a block with a `br` after 256 statements. LLVM's fast instruction
selector and register allocator slow down on a long block. Also without `-O`,
`mem2reg` skips a function whose entry-block allocas times its blocks are more
than 5,000,000: the function is `optnone`. The `==` helper of an array 8 or
more layers deep is `noinline`. So `-O2` does not inline a deep chain of
helpers into one loop nest. The fill helper (`sisu_rc.fill.[T]`) of an array is
`noinline`. This keeps `-O2` build time linear, at the cost of skipping
allocation elision on short-lived fills.

**Codegen units** (`codegen/units.rs`, [ADR 0045](adr/0045-codegen-units-split-by-default.md)).
A large program splits into codegen units: one LLVM module each, which codegen,
the optimizer and the object writer handle on their own thread. The count comes
only from the size of the program in `mir`, at most 8 by default.
`--codegen-units` replaces that maximum with a number from 1 to 64. A function with one call site joins the group of its caller, up to a cap.
Then the largest group goes to the unit with the least size. At `-O2` and
`-O3`, a unit gets an `available_externally` copy of each small function of
another unit that it calls. At every level, a unit also gets an `internal` copy of each
`@inline` function that it calls. LLVM inlines and deletes it without
exporting the owner's link. Codegen declares each `@inline` function
after its `@inline` callers, except in a cycle, so `always-inline` stays
linear at `-O0`. A function is external, with hidden visibility,
only when another unit refers to it (`Function::references` includes
`Rvalue::FuncRef`); all others are internal. Split builds also pin MIR
borrowing adapters (`mir.adapters()`). The units are
named and linked in unit order, so the executable does not depend on the
threads.

**Link step** (`link.rs`). Before it reads the source, the driver checks
that the runtime archive exists, and that the output's directory and the
temporary directory exist. `sisu run` reads the source first, and a cache hit
skips the checks of the temporary directory and `cc`. The temporary directory must be writable. For the
output, either the existing file or its directory must be writable, and a
symbolic link is not checked. On macOS, the existing file must be writable,
because Apple's `ld64` does not replace it. If its directory cannot be
written, a regular file must also be executable: `ld64` then writes into the
file and keeps its mode. Without `--linker`, it checks for an executable
`cc` on `PATH` when `PATH` is set, falling back to `cc --version`. On Linux,
with `--linker`, it checks that `cc` finds the named linker. A failed check
stops the build at once, not after the compile. `--allocator` picks the archive: `libsisu_runtime_mimalloc.a` by
default, `libsisu_runtime_system.a` for `--allocator system`. A build with
`--sanitize address` uses the System archive, because ASan sees only blocks
from `malloc`. In that build the optimizer first marks each function with a
body `sanitize_address`. Then it runs the `asan` pass after its pipeline. `cc`
gets `-fsanitize=address`, which links the ASan runtime. The link step
writes the object code of each codegen unit to a fresh temporary file and
runs `cc` on them together with that archive. `cc` adds the C startup code and libc and writes the
executable, through its default linker or the one `--linker` names. On Linux,
`cc` also gets `-Wl,-S` and `-Wl,--gc-sections`. Sisu emits no debug
information, so `-Wl,-S` skips the runtime archive's own. `-Wl,--gc-sections`
drops uncalled sections of that archive. The
temporary files are removed whether or not the link succeeds.

**Runtime** (`crates/runtime`). A `#![no_std]` Rust library with a C ABI, built
over `alloc` and direct libc calls. The two static
archives `sisu-runtime-mimalloc` and `sisu-runtime-system` link it, and every
program links one of them. Generated code calls it to print values, to read
lines, to panic and to allocate and free boxes, arrays and strings:
`sisu_print_int`, `sisu_print_u64`, `sisu_print_f32`, `sisu_print_f64`, `sisu_print_bool`,
`sisu_eprint_int`, `sisu_eprint_u64`, `sisu_eprint_f32`, `sisu_eprint_f64`, `sisu_eprint_bool`,
`sisu_flush_stdout`, `sisu_panic`, `sisu_panic_message`, `sisu_panic_bounds`, `sisu_panic_shift`,
`sisu_panic_assert`, `sisu_panic_assert_cmp`, and `sisu_main_failed` (`exit.rs`).
`heap.rs` holds `sisu_alloc`, `sisu_realloc`, `sisu_free`, `sisu_rc_check_exit`,
and `sisu_rc_fault`. Standard output, standard error, and panic paths do no heap
allocation, and `sisu-runtime` splits them into separate codegen units from
`heap.rs` and `repair.rs`. Allocation-free programs therefore drop mimalloc at
link time. Each allocator archive also
exports `sisu_alloc_small`, `sisu_alloc_fast`, `sisu_alloc_zeroed`, and
`sisu_free_fast` for the default fast path: `sisu-runtime-mimalloc` forwards
them to `mi_malloc_small`, `mi_malloc`, `mi_zalloc`, and `mi_free`, and
`sisu-runtime-system` forwards them to `malloc`, `calloc`, and `free`. Text
lives in `text.rs`:
`sisu_print_char`, `sisu_print_str`, `sisu_eprint_char`, `sisu_eprint_str` and
`sisu_str_compare`. Interpolation calls `sisu_write_int`, `sisu_write_u64`, `sisu_write_bool`,
`sisu_write_char` and `sisu_write_str` (`float.rs` adds `sisu_write_f32` for an
`f32`, `sisu_write_f64` for an `f64`, and `sisu_write_f64_fixed` for one with a
precision). `sisu_pad` pads a
part with a width in place. Each of these writers and `sisu_pad` returns the
end of its text. The next part starts there. `chars()` and `string(cs)` call
`sisu_utf8_count`, `sisu_utf8_decode`, `sisu_utf8_len` and `sisu_utf8_encode`.
`words()` calls `sisu_words_scan`, falls back to `sisu_word_next` past its stack
buffer, and slices the source block without trimming each word. Storing a word
at a trim point still trims it. `s.words().len()`, written as one expression,
calls only `sisu_words_count`. `lines()` calls `sisu_lines_count` and
`sisu_line_next`, and `s.lines().len()` calls only `sisu_lines_count`.
Integer string conversions (`T(s) -> T?` for `i8`..`u64`) call
`sisu_parse_i64` or `sisu_parse_u64` and range-check narrower types in codegen.
`file.rs` holds `sisu_file_read`, `sisu_file_write`, `sisu_file_text` and
`sisu_file_reason`, which `read_file` and `write_file` call. `stdin.rs` holds
`sisu_read_line`, which `read_line()` calls. `args.rs` holds `sisu_args_len`
and `sisu_arg`, which the generated `main` calls to build `args` when
`sisu.main` takes it.
`stack.rs` holds `sisu_stack_grow`, which runs a generated show or `==` helper
on a new stack segment when the stack is low
([ADR 0047](adr/0047-deep-show-and-equality-grow-the-stack.md)). `deferred.rs`
holds the queue of deferred drops: `sisu_drop_defer` puts a
block and its drop function at the back, and `sisu_drop_drain` drops each one
in order until the queue is empty.
`print(x)` and `"{x}"` share one formatter per
type. The text of an array, a struct, an enum or an optional goes through a
sink in `show.rs`: generated `sisu_show.<type>` helpers call `sisu_show_int`,
`sisu_show_u64`, `sisu_show_str`, `sisu_show_quoted`, `sisu_show_open`, `sisu_show_sep`,
`sisu_show_close` and the other `sisu_show_*` functions. One sink writes into
the buffer of standard output, and another builds the block that becomes a
string. `sisu_show_pretty` starts a pretty sink over one of them, for
`{x:#}` and `dbg`: it records the text, and `sisu_show_pretty_finish` lays
it out over lines into that sink. The `sisu_print_*` functions write into a buffer that the runtime owns,
and `main` calls `sisu_flush_stdout` before it returns. The `sisu_eprint_*`
functions write each value at once, in one write to standard error. The
runtime counts the blocks that are allocated and not yet freed. A program
built with `--rc-checks` calls `sisu_rc_fault` when a count check fails. It
calls `sisu_rc_check_exit` at a normal exit, which fails when that count is
not zero. Both exit with code 102. `test_support.rs` holds `sisu_test_init`,
`sisu_test_record_assert` and `sisu_test_finish_report`, which writes the
child's report file on exit or panic.

**Source positions** (`source.rs`). `Span` is a byte range of the source, kept
as two `u32` offsets; `MAX_SOURCE`, 1 GiB, is the longest source that keeps
them in range. `LineIndex` turns a byte offset into a line and column for
people with a binary search. Every stage imports these: the lexer and parser
make spans, the checker carries them, codegen turns them into debug-info
lines, and the diagnostics and the report show them.

**Diagnostics** (`diagnostic/`, `report.rs`). The lexer, parser and checker
report problems as diagnostics. `diagnostic/registry.rs` holds the code table
and every message, label, help and fix: a stage builds a `DiagnosticKind`, and
the registry turns it into a `Diagnostic` with a stable code
([ADR 0013](adr/0013-diagnostics-have-stable-codes.md)). `diagnostic/render.rs`
writes it in the style of `rustc`: the message, the `file:line:col`, and the
source line with the code underlined. Before it renders a long ASCII line with
every span on it, it cuts the line to the bytes near the spans. The renderer
gets only those bytes. The text is the same as for the whole line. Labels at most 3
lines apart share one snippet. A label farther away gets its own snippet, with a
`:::` header. The snippet of the primary span comes first. Each note is a
`= note:` line. Each
diagnostic still scans the line once for its checks (a `shortcut:` in
`render.rs`). `diagnostic/json.rs` writes the same
diagnostic as one JSON line, and `diagnostic/suggest.rs` finds the closest
name for a did-you-mean fix. `report.rs` writes diagnostics and tool errors
as text or JSON, counts them and ends with the summary. `sisu test` and
`sisu verify` write all JSON Lines to one stdout stream and embed
`explanations` in `test_summary` or `verify_summary`. Before it writes one, `front_end::sound_fixes` drops any fix of a lexer or
parser diagnostic that makes lexing or parsing worse. It also makes unsafe any
safe fix whose edits cover a comment or another lexer error. Each
judgement parses the source again, so it judges only the first 100 fixes and
drops the rest. It judges a checker fix only at a line's end or around a
dropped `;`, where the fix can change where a statement ends. Judging every one
would cost a parse for each, and the checker runs only on items that parse. The fuzz
target checks that no fix shown makes the syntax worse. A test applies each fix that a
fixture shows, and fails when the result has a syntax error that the source does not have. The explanations in
[`docs/diagnostics`](diagnostics/README.md) are what `sisu explain` prints.

**Module order.** `crates/architecture/tests/architecture.rs` puts the top-level
modules of `crates/sisuc/src` in layers, in `LAYERS`. The shared modules,
such as `source` and `diagnostic`, come first. The stages and the IR
modules they share come next, in pipeline order. The modules that run the
stages, such as `lib.rs` and `front_end`, come after them, and the fuzz
modules come last. A module uses only its own layer and earlier ones,
so a stage does not depend on what comes after it. The test fails on a use
of a later layer outside test code. Its `BACK_EDGES` list holds the few uses
that stay, each with its reason, and the test fails on an entry that no use
needs. The same file fails when `sisuc` turns on a feature in a package that
the runtime archives link. `make build` builds both in one cargo run, which
would give the feature to every compiled program.

## Updating the diagram

The diagram's source is
[`architecture/sisu-pipeline.json`](architecture/sisu-pipeline.json), written
for the [archify](https://github.com/tt-a1i/archify) diagram tool. After a
change to the pipeline:

1. Edit the JSON.
2. From `docs/architecture`, render it with archify's command-line tool,
   where `<archify>` is your archify checkout, or the directory of the
   `archify` agent skill when it is installed (`~/.agents/skills/archify`):
   `node <archify>/bin/archify.mjs finalize architecture sisu-pipeline.json
   sisu-pipeline.html --quality showcase`. The HTML lands next to the JSON.
   With `ARCHIFY_CHROME` set to a Chrome or Chromium binary, `finalize`
   also runs archify's browser check.
3. Export both SVGs over `sisu-pipeline-light.svg` and
   `sisu-pipeline-dark.svg`: run `ARCHIFY_CHROME=<chrome> node
   export-svgs.mjs`, which clicks the viewer's **Export → SVG · Light** and
   **Export → SVG · Dark** in headless Chrome. Without Chrome, open the HTML
   and use those two menu items by hand.

The SVGs show the nodes and edges only; the JSON's `cards` appear in the HTML
viewer. A change to cards alone needs step 1 and nothing more.

The rendered HTML is not committed. It is over the 500 KB limit of the
`check-added-large-files` hook, and the JSON regenerates it.
