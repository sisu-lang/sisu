# Pattern expressions (`is`), `let`-chains, and array patterns

Status: proposed, 2026-12-30. Amends
[ADR 0044](0044-let-else-and-jumps-are-expressions.md) decision 1. Builds on
[ADR 0001](0001-newline-terminated-statements.md),
[ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md),
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0014](0014-strings-are-utf-8-values.md),
[ADR 0019](0019-enums-are-values-named-through-their-enum.md),
[ADR 0024](0024-optionals-nest.md),
[ADR 0030](0030-match-takes-its-scrutinee-apart.md), and
[ADR 0042](0042-a-slice-shares-its-block.md).
Also builds on
[ADR 0044](0044-let-else-and-jumps-are-expressions.md),
[ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md),
[ADR 0057](0057-move-only-structs.md),
[ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md),
[ADR 0059](0059-bitwise-operators-precedence-and-shifts.md),
[ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md), and
[ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md).

Everyday Sisu code tests values against patterns without needing a full
`match`, chains multiple unwraps with conditions, and takes arrays apart by
shape.
Today, testing a variant or character class takes a two-arm `match` or
repeated `==` checks.
Chaining two `if let` checks nests blocks, and arrays cannot be destructured
in patterns.
This record defines `is` pattern expressions, `&&` `let`-chains, and array
patterns while keeping Sisu's single-way pattern model and ownership rules
intact.

## Decision

1. **`is` is a non-binding boolean pattern test (`expr is pattern`).**
   Horizon 2 re-reserves `is` as a keyword (`TokenKind::Is` in
   `crates/sisuc/src/lexer/mod.rs` and `selfhost/lexer.sisu`).
   `TokenKind::Is` is added to `is_word` so attribute labels still parse.
   It stays out of `can_end_statement` so a line break after `is` continues
   the expression ([ADR 0001](0001-newline-terminated-statements.md)).
   - **Precedence and parsing.**
     `is` sits at level 3 beside `==` and `!=` in
     `crates/sisuc/src/parser/expr.rs`.
     It explicitly rejects an unparenthesized `ExprKind::Compare` on its left
     and rejects trailing `<`, `<=`, `>`, `>=`, `==`, `!=`, or `is` after its
     pattern.
     Unparenthesized `a == b is true`, `a < b is true`, `a is P < b`,
     `a is P == true`, and `a is P is Q` are syntax errors requiring
     parentheses.
     `check_bitwise_mixes` adds an `ExprKind::Is` arm so
     `flags + 1 & 2 is 0` keeps `E0195`.
     Its right side parses a full pattern (`PatternSite::Is`) including `|`
     alternatives, so `ch is 'a'..='z' | 'A'..='Z'` and
     `x is A | B && y is C` need no parentheses.
     Bitwise `|` stays on the left side at level 6 (`flags & mask is 0 | 4`)
     with no ambiguity
     ([ADR 0059](0059-bitwise-operators-precedence-and-shifts.md)).
     A line ending in `|` continues; a line break before `|` ends the
     statement unless inside parentheses.
     In `crates/sisuc/src/parser/pattern.rs`, `braced_pattern` skips `{` only
     when `self.header && self.pattern_site == PatternSite::Is`.
     `sub_patterns` parses under `headed(false)` so
     `if x is Some(Rect { w, h }) { ... }` and `match` inside headers keep
     `E0123`.
     `pattern_ends` adds `PatternSite::Is` and adds `]` to `PatternSite::Sub`.
     `PatternSite::Is` ends before `&&`, `||`, `==`, `!=`, `<`, `<=`, `>`,
     `>=`, `is`, `=>`, `if`, `,`, `)`, `]`, `}`, `;`, `Newline`, and `Eof`.
     Unary `!` binds tighter than `is`, so negation is `!(x is Pat)`.
     Writing `!x is Pat` on a non-`bool` `x` reports a targeted error with a
     fix to `!(x is Pat)`.
   - **No bindings and no always-matching tests.**
     Any binding name inside `is` is a compile error, guiding the author to
     `_` for a test or `if let` to bind.
     A misspelled payload-free variant (such as `state is Idl`) therefore
     fails at compile time instead of matching every value.
     An irrefutable `is` pattern (such as `x is _` or `opt is Some(_) | None`)
     is a compile error (`E0131`).
     `is` takes no `if` guard.
   - **Optional peeling and inference.**
     `is` follows the `match` pattern rules
     ([ADR 0019](0019-enums-are-values-named-through-their-enum.md)).
     On `T?`, `None` and `Some(p)` test the optional itself.
     A variant, literal, range, or array pattern peels `Some` and tests the
     payload (`opt is 5` tests `Some(5)`).
     Under [ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md),
     concrete sub-patterns settle open scrutinee inference variables as in
     `match`.
   - **Ownership and lowering.**
     On a place scrutinee (including a `NoCopy` local, field, or parameter),
     `x is Pat` borrows and tests in place without moving `x`
     ([ADR 0057](0057-move-only-structs.md)).
     On a temporary scrutinee, `is` evaluates it, tests the pattern, and drops
     the temporary before returning the `bool`
     ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
     AST and TIR carry `ExprKind::Is`, which lowers in `mir` directly to
     pattern-test blocks yielding a `bool`.
     `ExprKind::Is` carries no extra coverage probe beyond enclosing `if`,
     `while`, `&&`, or `||` sites.

```sisu
let is_ident_start = ch is 'a'..='z' | 'A'..='Z' | '_'
let is_op = tok is Plus | Minus | Star | Slash
assert(parse(src) is Ok(_))
if !(handle_opt is None) {
    process(move handle_opt)
}
```

2. **`let`-chains extend `if` and `while` headers with `&&` clauses.**
   An `if` or `while` header accepts one or more `&&`-separated clauses, where
   each clause is either a `bool` expression or `let pattern = expr`, in any
   order.
   - **Grammar and precedence.**
     Each `let pattern = expr` value parses at level 3 and above
     (`binary_from(3)`, which also runs `check_bitwise_mixes` per ADR 0059)
     and stops before `&&` and `||`.
     A `return` or `break` inside a clause value still takes everything to
     its right ([ADR 0044](0044-let-else-and-jumps-are-expressions.md)), so a
     jump before `&&` needs parentheses (`if let x = (a ?? return 0) && x > 0`).
     When a header has any `let` clause, top-level unparenthesized `||` is a
     syntax error that points to parentheses `(a || b)`.
     Plain boolean headers without `let` (`if a && b || c`) keep today's
     precedence.
     `let pattern = expr` is not a general expression; it is rejected inside
     `||`, `!`, parentheses, and `match` guards (which can use `x is Pat`).
     `header_body` checks the last clause's expression for a block-taking jump.
   - **Scoping, evaluation, and optional peeling.**
     Clauses evaluate strictly left to right with short-circuiting.
     Each `let` clause's bindings enter scope for all later clauses and for
     the `then` or loop body, and never for `else`.
     Same-scope shadowing works across clauses (`if let x = f() && let x = g(x)`).
     Each `let` clause keeps the existing `if let` peeling rule
     ([ADR 0019](0019-enums-are-values-named-through-their-enum.md)): on `T?`,
     a bare name `let x = opt` unwraps one `Some` layer, while `Some(p)`,
     `None`, variant, literal, range, and array patterns match directly.
     Accepted scrutinee types expand from `Option` and `Enum` to include `[T]`
     and `FixedArray<T, N>` (and Milestone 10 tuples and structs once they
     land).
     A bare name `let x = expr` on a non-optional type still reports
     `UnwrapNeedsOptional`.
   - **Irrefutable clauses (`E0131`).**
     A single-clause `if let` or `while let` with an always-matching pattern
     remains `E0131`.
     In a multi-clause chain, an irrefutable structural `let` (such as
     `let [a, b] = fixed_pair`) is allowed alongside a boolean or refutable
     clause.
     A chain whose every clause is an irrefutable `let` is `E0131`.
   - **Moves, read bindings, and lowering.**
     On a `NoCopy` place scrutinee, a `let` clause creates read bindings that
     hold the root (`E0188`) across later clauses and the body
     ([ADR 0057](0057-move-only-structs.md)).
     The hold ends when a later clause fails or the body exits.
     On an owned `NoCopy` scrutinee (`move opt` or a temporary), unbound
     parts of that scrutinee drop right after its clause commits, before the
     next clause runs.
     If a later clause fails, earlier clauses' bound locals drop in reverse
     order before `else` runs
     ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
     A place that a clause moves may be empty in `else` and after the `if`
     (`E0184`), because an earlier clause can fail first.
     A stack drop flag drops that place at scope exit when its moving clause
     did not run
     ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)).
     AST and TIR store a unified `clauses: Vec<CondClause>` on `If` and
     `While`.
     MIR lowers all clauses into one shared `then`/body block and one shared
     `else`/exit block without duplicating `else`.
     Failure edges thread through one shared reverse-drop cleanup chain into
     `else`/exit so `n` `needs_drop` bindings keep drop IR `O(n)`.
     Copyable counted bindings keep early last-use releases on each failure
     edge (up to `n(n - 1) / 2` for `n` clauses, as nested `if let` does
     today).
     This is recorded as a `shortcut:` unless `drops::place` shares those
     releases.
     Each clause boundary keeps its own short-circuit coverage probe on its
     failure edge before jumping to the shared `else`/exit block
     ([ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md)).
     This applies to both `let`-chains and plain `if`/`while` `&&` headers,
     avoiding `else` duplication and keeping branch coverage exact
     ([ADR 0044](0044-let-else-and-jumps-are-expressions.md)).

```sisu
if let user = lookup(id) && user.active && let Ok(role) = parse_role(user.role) {
    allow(user, role)
} else {
    deny()
}

while let line = read_line() && !line.is_empty() {
    process(line)
}
```

3. **Array patterns match `[T]` and `FixedArray<T, N>` across all pattern sites.**
   Array patterns work in `match`, `if let`, `while let`, `let ... else`,
   `is`, plain irrefutable `let`, and nested sub-patterns.
   - **Syntax.**
     An array pattern is `[]` or `[p0, p1, ...]` with an optional trailing
     comma.
     It may include at most one rest element, `..` or `..name`, in any
     position: `[first, ..rest]`, `[..init, last]`, `[first, ..mid, last]`,
     `[..]`, or `[..all]`.
     Two rest elements in one array pattern, `..=`, `.._` (fix to `..`), and
     Rust's `name @ ..` (fix to `..name`) are compile errors.
     Inside `[...]`, `..` before `,` or `]` is anonymous rest, `..ident`
     before `,` or `]` is named rest, `[..10]` stays `RangeBoundMissing`, and
     `[0..10, ..rest]` parses unambiguously.
   - **Types and sites.**
     `matchable(ty)` in `crates/sisuc/src/check/pattern.rs` adds `[T]` and
     `FixedArray<T, N>`.
     `if let`, `while let`, and `let ... else` accept `[T]` and
     `FixedArray<T, N>` for array patterns (and `|` of array patterns).
     At an optional position (`[T]?` or `FixedArray<T, N>?`), an array pattern
     peels `Some` and matches the array inside
     ([ADR 0019](0019-enums-are-values-named-through-their-enum.md)).
     Amending [ADR 0044](0044-let-else-and-jumps-are-expressions.md) decision
     1, plain `let` without `else` accepts any irrefutable array pattern.
     That covers `FixedArray<T, N>` (`let [a, b] = fixed`,
     `let [first, ..tail] = fixed`) and `[T]` (`let [..all] = xs` and
     `let [..] = xs` on copyable `[T]`, and `let [..] = xs` on `NoCopy` `[T]`).
     `let [..all] = xs` on `NoCopy` `[T]` stays rejected by the `NoCopy` `[T]`
     non-binding rule.
     Refutable array patterns without `else` remain `E0174`.
     `string` does not accept array patterns
     ([ADR 0014](0014-strings-are-utf-8-values.md)); match `s.bytes()` or
     `s.chars()` instead.
     Against `[?T]` or `FixedArray<?T, N>`, element sub-patterns unify `?T`;
     against a bare open `Any` inference variable, an array pattern does not
     guess between `[T]` and `FixedArray<T, N>`
     ([ADR 0053](0053-a-type-comes-from-the-uses-in-its-body.md)).
   - **Growable `[T]` semantics.**
     On copyable `[T]`, exact `[p0, ..., p_{k-1}]` tests `len == k` and binds
     elements (retaining counted elements).
     Rest `[p0, ..., ..rest, q0, ...]` tests `len >= pre + suf`, tests prefix
     `0..pre` and suffix `(len - suf)..len`, and binds `rest` as the O(1)
     slice `xs[pre..(len - suf)]`
     ([ADR 0042](0042-a-slice-shares-its-block.md)).
     Binding `..rest` is a local, not a trim point; storing `rest` at a trim
     point trims it per [ADR 0042](0042-a-slice-shares-its-block.md).
     On `NoCopy` `[T]`, only non-binding patterns are allowed (such as `[]`,
     `[_, ..]`, or `[Some(_), ..]`), borrowing a place scrutinee without
     moving it.
     Binding an element or `..rest` out of a `NoCopy` `[T]` is a compile error
     (`E0185`, pointing to `pop()` or `exchange`): an ADR 0042 block header
     drops all `0..block.len` elements and cannot share or leave holes in a
     `NoCopy` buffer.
   - **`FixedArray<T, N>` semantics.**
     Exact `[p0, ..., p_{k-1}]` requires `k == N` at compile time, and rest
     requires `pre + suf <= N` at compile time; violations are compile errors.
     Named `..rest` binds `FixedArray<T, N - pre - suf>` inline with zero heap
     allocation (including `FixedArray<T, 0>` when `pre + suf == N`).
     On copyable `FixedArray<T, N>`, bound elements and the `pre..(N - suf)`
     sub-array copy inline.
     On an owned `NoCopy` `FixedArray<T, N>` (`move arr` or temporary), an arm
     commits after any guard and takes elements apart inline.
     Bound elements and `..rest` move out, and unbound elements drop in
     forward `0..N` order
     ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md),
     [ADR 0066](0066-fixed-arrays-and-portable-simd-are-inline-value-types.md)).
     During an arm guard, `mir::Projection::SubArray { start: pre, len: M }`
     borrows `&arr[pre]` inline as `[M x T]`.
     Guards can therefore read `..rest` on an owned `NoCopy` `FixedArray<T, N>`
     before commit, with `certify.rs` verifying the borrow.
     For `|` arms on an owned `NoCopy` `FixedArray<T, N>` (such as
     `[a, _, _] | [_, a, _]`), `commit_move_or` switches on `or_tried`.
     Each branch moves its bound elements and drops only its unmoved indices
     in forward `0..N` order, without an unconditional `ScopeRelease(temp)`.
     On a `NoCopy` `FixedArray<T, N>` place (without `move`), element bindings
     and `..rest` (via `Projection::SubArray`) are read bindings locking the
     root (`E0188`; moving one is `E0185`).
     Anonymous `..` is allowed on a place, while moving `..rest` out requires
     `move` on the scrutinee.
   - **Evaluation order, guards, and alternatives.**
     Array patterns test length first, then prefix elements left to right,
     then suffix elements left to right.
     Any arm guard runs before taking an owned `NoCopy` `FixedArray` apart
     ([ADR 0030](0030-match-takes-its-scrutinee-apart.md)).
     Alternatives joined by `|` must bind the same names with the same types.
     For example, `[a, ..rest] | [a, b, ..rest]` works on `[T]` and fails on
     `FixedArray<T, 3>` where `rest` lengths differ.
   - **Exhaustiveness and reachability (`crates/sisuc/src/check/exhaust.rs`).**
     `Col::Array(elem_ty)` and `Col::FixedArray(elem_ty, len)` share one
     `Slice::split` expansion using the column's longest rest prefix `max_pre`
     and longest rest suffix `max_suf`.
     `Col::Array(elem_ty)` splits into `FixedLen(0)..FixedLen(max - 1)` plus
     `VarLen(max_pre, max_suf)` of arity `max_pre + max_suf`.
     Here `max = max(max(fixed_len) + 1, max_pre + max_suf)`, with a
     fixed-length floor of `1` so `[]` stays distinct from `VarLen`.
     For example, `match xs: [bool] { [] => 0; [true, ..] => 1; [.., false] => 2 }`
     uses `max = 2` and `VarLen(1, 1)` and reports the missing witness
     `[false, .., true]`.
     A `VarLen` witness prints its prefix, then `_` until prefix and suffix
     hold `max` elements, then `..`, then its suffix.
     `Col::FixedArray(elem_ty, len)` uses `VarLen(max_pre, max_suf)` (leaving
     the middle gap as `..` in witnesses) when `max_pre + max_suf < len` and
     no exact-length pattern appears in the column, collapsing to
     `FixedLen(len)` otherwise.
     `Col::FixedArray` witness width follows the widest written pattern, and
     solver cost is at most rest rows times that width.
     Neither grows with `N` (even on `FixedArray<u8, 65536>`).
     On `[T]`, each rest row also joins matching length buckets up to `max`,
     costing up to the square of the longest pattern per rest row.
     Both superlinear array-matrix shapes are recorded as a `shortcut:` in
     `check/exhaust.rs`.
     Both produce exact exhaustiveness errors, `W0006` reachability warnings,
     and witnesses such as `[]`, `[_]`, and `[_, _, ..]`.

```sisu
fn dispatch(args: [string]) -> i64 {
    match args {
        [] => 0
        ["--help" | "-h", ..] => show_help()
        ["run", target, ..rest] => run_target(target, rest)
        [..prefix, "--"] => run_prefix(prefix)
        _ => 1
    }
}

let octets: FixedArray<u8, 4> = [127, 0, 0, 1]
let [first, ..tail] = octets   // first: u8, tail: FixedArray<u8, 3>
```

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Forbidding bindings in `is` turns misspelled variants into compile errors
  and lets `is` inspect `NoCopy` values without moving them.
  Rejecting unparenthesized `||` in `let`-chains prevents silent binding
  ambiguity.
  Forbidding binding extraction from `NoCopy` `[T]` avoids double-drops on
  ADR 0042 shared block headers without hidden heap allocations.
- **Simplicity and one obvious way ([ADR 0004](0004-python-syntax-rust-semantics-swift-memory-model.md)).**
  `is` handles pure boolean tests anywhere, while `if let` / `while let`
  chains handle all conditional bindings, with zero overlap.
  Prefix `..rest` matches `docs/roadmap.md` and needs no `@` binding operator.
- **Performance.**
  `..rest` on copyable `[T]` reuses ADR 0042 O(1) slices, and `..rest` on
  `FixedArray<T, N>` stays inline with zero heap allocation.
  Lowering `let`-chains into one shared `else` block avoids duplicating the
  `else` body across clauses.
- **Cost to values above performance.**
  Re-reserving `is` as a keyword breaks identifiers named `is` before Horizon
  4's stability freeze.
  Restricting `let` clauses to `if`/`while` `&&` chains rejects `let` inside
  `||` or `!`, trading minor generality for simple scoping and diagnostics.

## Prior art

Checked against primary sources via GitHits on 2026-12-30.

- **Rust `let`-chains (`github:rust-lang/reference@e88e8314`,
  `src/expressions/if-expr.md:145-206`,
  `src/expressions/loop-expr.md:144-154`).**
  Rust chains `let` patterns and boolean expressions with `&&` in `if` and
  `while`, evaluating left to right.
  It forbids unparenthesized `||` when any operand is a `let`.
  Sisu adopts this exact rule and leaves `match` guard chains out.
- **Rust slice pattern exhaustiveness (`github:rust-lang/rust@1ed841bf`,
  `compiler/rustc_pattern_analysis/src/constructor.rs:436-662`).**
  `rustc_pattern_analysis` splits slice columns into `FixedLen` constructors
  up to the column's maximum plus `VarLen(prefix, suffix)`, and treats
  fixed-size arrays with `array_len: Some(n)`.
  Sisu applies the same split inside `crates/sisuc/src/check/exhaust.rs`.
- **Rust `matches!` (`github:rust-lang/rust@1ed841bf`,
  `library/core/src/macros/mod.rs:433`).**
  Sisu has no macros; infix `expr is pattern` fills the role of `matches!`
  with native precedence and no bindings.

## Considered options

- **Flow-scoped bindings in `is` (`if x is Some(v) && v > 0`, as in C#).**
  Rejected.
  Creates two ways to bind alongside `if let` and requires flow-scoping rules
  for `!`, `||`, and standalone boolean expressions.
- **Desugar `let`-chains into nested `if let` expressions.**
  Rejected.
  Duplicating the `else` block causes exponential growth across `else if`
  chains and duplicates diagnostics and coverage counters
  ([ADR 0044](0044-let-else-and-jumps-are-expressions.md),
  [ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md)).
- **General `let` expressions inside `||`, `!`, and parentheses.**
  Rejected.
  Adds flow-scoping complexity for rare cases that `if`/`while` `&&` chains
  and `is` already cover cleanly.
- **Owned move-out and block splitting for `NoCopy` `[T]` in array patterns.**
  Rejected.
  Sharing an ADR 0042 block header would double-drop moved elements, while
  allocating a fresh block for `..rest` adds hidden allocations and runtime
  split helpers.
- **Rust's `rest @ ..` syntax for named rest patterns.**
  Rejected.
  Sisu has no `@` pattern-binding operator, and `@` already starts attributes
  ([ADR 0055](0055-attributes.md)); prefix `..rest` is cleaner and matches
  `docs/roadmap.md`.
- **Include conditional compilation (`@cfg`) in this ADR.**
  Rejected (deferred on 2026-12-30).
  `crates/runtime` already isolates most `std` OS code; `@cfg` stays on hold
  until Horizon 2 C FFI (`sisu-bindgen`) proves where target selection is
  genuinely required, keeping [ADR 0055](0055-attributes.md) unchanged.

## Consequences

- `is` becomes a keyword (`TokenKind::Is`) in `crates/sisuc/src/lexer/mod.rs`
  and `selfhost/lexer.sisu`.
- `crates/sisuc/src/parser/` adds `PatternSite::Is`, `ExprKind::Is`,
  `CondClause` lists on `If` and `While`, `PatternKind::Array`, and
  `LBracket` handling in `parser/stmt.rs` (`let_head`).
- `crates/sisuc/src/check/` updates `pattern.rs` (including the open-`Any`
  scrutinee gate), `branch.rs`, `stmt.rs` (adding `tir::Stmt::LetPattern`),
  `moves.rs`, and `exhaust.rs` (`Col::Array` and `Col::FixedArray`).
  It also updates `generic.rs` (`Ahead`, `rank_walk`, and `if_let_rank`),
  preserving `docs/register.md` debt row 4 without growing it.
- `crates/sisuc/src/mir/` lowers `ExprKind::Is`, unified `CondClause` chains
  with per-clause coverage probes and one shared `else`/exit block, and array
  pattern matches.
  `mir/lower/pattern.rs` widens `borrowed_place` to uncounted `NoCopy` and
  `needs_drop` values (coordinated with ADR 0062).
  It also adds `Projection::SubArray` (verified by `certify.rs`) and updates
  `commit_move_or` for per-alternative `NoCopy` `FixedArray` drops.
- [ADR 0044](0044-let-else-and-jumps-are-expressions.md) decision 1 is
  amended to allow irrefutable array patterns in plain `let` without `else`.
- `docs/reference/values.md` ("Equality") updates its note that Sisu has no
  `is` once Horizon 2 lands.
- [ADR 0033](0033-every-language-feature-has-a-generator-rule.md) requires
  generator rules for `is`, `let`-chains, and array patterns when built.
- [docs/roadmap.md](../roadmap.md) records ADR 0067 for Horizon 2 language
  additions and marks conditional compilation (`@cfg`) as deferred.
- Exact diagnostic codes and fix texts for `is`, `let`-chains, and `NoCopy`
  `[T]` array bindings wait for the Horizon 2 implementation spec.

## Reconsider when

- Real programs show frequent need for `let`-chains inside `match` guards.
- Real `NoCopy` `[T]` workloads justify adding explicit owned destructuring
  or buffer-splitting helpers beyond `pop()` and `exchange`.
- C FFI packages prove that conditional compilation (`@cfg`) or target-file
  selection is required, triggering a dedicated ADR amending
  [ADR 0055](0055-attributes.md).

Note (2026-12-31, [ADR 0068](0068-compile-time-evaluation-uses-const-and-mir.md)):
top-level and body `const if` over `std.target.*` supersedes the deferred
`@cfg` note above, keeping [ADR 0055](0055-attributes.md) unchanged.
