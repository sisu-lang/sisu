# Correctness, then verifiability, then simplicity, then performance

Status: accepted; amended 2026-12-28.

Sisu's goal is reliable native software that is simple to write, pleasant to
use, and easy to verify for people and agents. Four values serve that goal, in
this order. A design choice that trades one for another follows this order:

1. **Correctness.** A program never gives a silent wrong answer. The compiler
   catches mistakes it can prove before a program runs. Run-time checks stop on
   overflow, division by zero, and bad indexes with the source line. There is
   no null and no implicit numeric conversion.
2. **Verifiability.** A reader can judge a line from that line and the
   signatures it uses. Every effect on another value is visible where it
   happens. Value semantics prevent hidden aliasing, and `mut` and `move`
   arguments show at the call site. Exception: a method call does not mark its
   receiver, because the method's signature declares `mut self` or `move self`.
   Plain-word diagnostics, stable codes, and structured fixes make mistakes
   cheap to check and repair.
3. **Simplicity.** Few concepts, rules without special cases, and one obvious
   way to do a thing. Code reads top to bottom with little punctuation. Sisu
   leaves out a borrow checker, classes, macros, and a garbage collector.
4. **Performance.** Sisu builds fast native LLVM binaries with predictable
   memory and fast compile-and-check loops, without user ceremony.
   Optimizations never change what a program means.

Convenience, such as truthiness or implicit conversions, is welcome only when
it costs none of the first three.

Verifiability ranks above simplicity because people and coding agents now write
and review code together. Adding one visible word, such as `mut` or `move` at
a call site, makes code easier to verify locally. Plain-word errors and
structured fixes let both people and agents repair mistakes fast.

## Considered options

- **Productivity or developer experience as a ranked value**: every feature
  claims it, so it cannot settle a trade-off. Good developer experience comes
  from the four values working together.
- **Readability as a separate ranked value**: earlier versions of this ADR
  ranked readability third. Clean syntax now sits under simplicity, while local
  reasoning and plain-word diagnostics sit under verifiability.
- **Robustness as its own value**: as used here it means "fail loudly instead
  of going wrong quietly", which is correctness seen from the user's side.

## Consequences

- Earlier decisions follow this order. Checked arithmetic puts correctness above
  performance (ADR 0003). Call-site `mut` and `move` put verifiability above
  simplicity (ADR 0043, ADR 0057). Reference counting puts simplicity above
  performance (ADR 0005).
- Value semantics (ADR 0046) serve both correctness and verifiability by
  removing hidden aliasing and reference cycles.
- Every new feature names the value it serves and what it costs the values
  above it.
