# Attributes mark declarations

Status: accepted, 2026-11-14.

Sisu needs one general way to mark a declaration.
This record sets the form, the placement, and the limits of attributes.
It also closes the roadmap's open decision "Attribute syntax".

## Decision

- **Form and placement.**
  An attribute is `@name` or `@name(label: value)` on its own line above a declaration, as in Swift and Kotlin.
  A declaration may carry any number of attributes, stacked one per line.
  Their order does not matter, because no attribute reads another.
  Comments and blank lines are allowed between attributes and before the declaration.
  Attributes come before every modifier, such as `pub`.
  A space before `(` is allowed, as in a call.
  A space after `@` is a syntax error.
  `@name()` is a syntax error with a safe fix that deletes the `()`.
  There is no comma form.
  An attribute on the same line as its declaration needs a `;` between them.
- **The `;` rules and statement-reset rule.**
  A `;` after an attribute separates it from what follows, as a line break does ([ADR 0028](0028-a-semicolon-stands-in-for-a-line-break.md)).
  A `;` at the end of an attribute's line is redundant (W0007).
  When the lexer judges a `;`, the last token of an attribute ends a statement.
  This rule covers `;` only: a line break after a reserved word or keyword still emits no `Newline` token.
  `@` joins the item starters of `between_items`. So a `;` between an item that ends in `}` and an attribute on the same line is redundant.
  `selfhost/lexer.sisu` keeps the same two rules.
  These rules and the attribute statement-reset rule grow the lexer-layout debt row in [docs/register.md](../register.md).
- **Closed set and reserved dotted names.**
  Only the compiler defines attributes.
  Any other name is a check error.
  Dotted names such as `@json.derive` parse, and the checker reports them as unknown.
  This reserves dotted names for a later tool namespace without breaking programs that compile today.
- **Literal arguments.**
  Arguments are labelled `label: value`, in any order, as constructor arguments are.
  Values are literals only: strings, integers, `true`, or `false`.
  No expressions, constants, or negative numbers are allowed until an attribute needs one.
  This keeps attributes out of type checking and constant folding.
- **What an attribute may do.**
  An attribute never changes what a correct program computes.
  It never changes a type's layout, copy or move semantics, or the behavior of existing code.
  It changes only how the program is built (`@inline`, `@noinline`), checked, or reported (`@deprecated`).
  Compiler-generated conformances such as `@from` ([ADR 0051](0051-a-failure-is-written-t-or-e.md)) are a permitted category.
  Attributes are never read at run time, so there is no reflection ([ADR 0009](0009-runtime-owns-io.md)).
- **No macros and the bar for library attributes.**
  Sisu has no macros ([docs/roadmap.md](../roadmap.md)).
  Attributes are markers, not code generators.
  A later design may let a library declare attributes that the compiler checks and tools read, like Go's struct tags.
  That work waits for closures (milestone 9) and modules (milestone 11), and needs its own ADR.
  A library attribute may never run code inside the compiler.
- **Conditional compilation.**
  Conditional compilation is not part of this work.
  It is the likely first attribute to break the rule above, because it removes declarations.
  Its design must amend that rule in a new ADR.
  The preference is to type-check every branch, like Kotlin's `expect` and `actual`.
  Rust's `cfg`, Swift's `#if`, and Go's build tags leave removed code unchecked.
  The grammar already parses `@cfg(os: "linux")`.
- **Forced inlining is a named exception.**
  A chain of `@inline` functions where each calls the one below it twice gives 2^n calls.
  At depth 12, a 1,200-byte source gives 4,096 calls and 57 M instructions in LLVM 23.1.3's always-inline pass, which has no size limit.
  Rust's `#[inline(always)]` and clang's `always_inline` behave the same way.
  A chain with a loop around each call inlines into a loop nest as deep as the chain.
  At `-O2` and `-O3`, LLVM's passes are superlinear on it.
  In LLVM 23, it takes 0.41 s, 3.5 s, and 22.8 s at depth 200, 400, and 800.
  Without `@inline`, those depths take 0.1 s to 0.2 s.
  At `-O0`, the second size check keeps it linear.
  This is a named exception to the linear-IR rule in [CODING_STANDARDS.md](../../CODING_STANDARDS.md).
  The cost appears only when the author marks each level.
  The program generator keeps its programs linear: a generated `@inline` function or method holds at most one written call to any `@inline` function or method.
- **`@inline` on a recursive function is not an error.**
  The function may not be inlined.
  This matches Rust's `#[inline(always)]` and Swift's `@inline(__always)`, not Kotlin's `inline`.
- **A modifier is an argument.**
  A modifier belongs inside the attribute it modifies, as in `@test(timeout: 5)`, not beside it as `@timeout(5)`.
  The checker table then needs no "requires" relation.
- **Tests use `@test` on a function.**
  Tests are ordinary functions marked `@test`, not `test "name" { ... }` blocks.
  The testing design settles the rules for `@test` later.

## Considered options

- **Python decorators:** rejected.
  They run arbitrary code at run time and can change what a function computes.
- **Rust `#[...]` syntax:** rejected.
  It adds more punctuation than Swift's and Kotlin's `@name` form, and Rust pairs it with procedural macros.
- **Java and Kotlin run-time annotations:** rejected.
  They keep metadata for reflection, which Sisu avoids ([ADR 0009](0009-runtime-owns-io.md)).
- **An open set of library attributes now:** rejected.
  It delays the core table and needs closures and modules first.
- **`inline fn` keyword:** rejected.
  In Kotlin, `inline` also changes lambda arguments, while `@inline` only marks the function for LLVM.
- **`test "name" { ... }` blocks:** rejected.
  Marking an ordinary function reuses the declaration grammar and avoids a separate block form.

## Consequences

- A later attribute such as `@test` or `@discardable` ([ADR 0041](0041-special-cases-are-attributes-not-compiler-name-lists.md)) adds a row to the checker table.
  It also adds the code that acts on it.
  It changes no part of the lexer, the parser, or the AST shape.
- The ruling "Tests use the `@test` attribute, not `test` blocks" moves here from [docs/register.md](../register.md).
- The lexer-layout debt row in [docs/register.md](../register.md) grows by the attribute `;` rules and statement-reset rule.
- [docs/roadmap.md](../roadmap.md) closes "Attribute syntax".
- [ADR 0027](0027-what-sisu-is-for.md) changes `test` blocks to `@test` on a function.
- [ADR 0051](0051-a-failure-is-written-t-or-e.md) cites this ADR beside [ADR 0041](0041-special-cases-are-attributes-not-compiler-name-lists.md).

## Reconsider when

- The testing design needs an attribute that changes what a program computes, such as an expected-panic test.
- A library needs its own attributes.
- Conditional compilation lands and removes declarations, which requires a new ADR to amend the rule on what an attribute may do.

Note (2026-12-28, ADR 0051): `@from` on an `Error` enum is a named exception to "never changes what a correct program computes". It also sets the enum's generated `to_string` and `source` as [ADR 0051](0051-a-failure-is-written-t-or-e.md) states.
