# Diagnostics focus on first-error repair

Status: accepted, 2026-12-12. Amends [ADR 0013](0013-diagnostics-have-stable-codes.md) and [ADR 0049](0049-one-name-resolver-and-one-poison-rule.md).

Sisu has no external users yet, and coding agents write almost all Sisu code.
No model was trained on Sisu.
So agents need a clear, truthful first error at the right line on common single-mistake code.
They edit source text directly and run `sisu check` again in milliseconds.
They do not need multi-error perfection, error-code tie-breaks on compound broken expressions, or complex JSON fixes.

Hunting edge-case diagnostics turned every review into new low-value issues and added compiler complexity.
This decision replaces the two-tier diagnostic bar (block or file an issue) with a three-tier bar (block, file with approval, or drop).

## Decision

- **Three-tier diagnostic bar.**
  - **Block** on a crash, hang, panic, or invalid UTF-8 or out-of-bounds span on any input.
    Block on a spec scenario mismatch, leaked compiler internals, or a broken safe fix.
    On common single-mistake code, block on a false Sisu rule or a primary span on an unrelated item.
    Accepting an invalid program or rejecting a valid one is a `bug`, not a diagnostic nit, and always blocks.
  - **File an issue** only when all three hold:
    1. The input is a common single-mistake shape or a common foreign-language habit.
    2. The output points at the wrong line within the relevant item or hides a non-obvious Sisu rule, so repair stalls.
    3. The fix is proportional and adds no speculative pre-pass or extra checker state.
    Filing a `diagnostic` issue requires explicit user approval.
  - **Drop** everything else.
    Do not block, do not log, and do not file an issue.
    Dropped items include: which error code or span wins when two or more constraints fail; cascades and hidden second errors; a safe fix that clears or shifts another error; missing autofixes; wording or secondary-label polish when the primary span already points at the broken code; and any combination of two or more edge features (such as a failed branch, generic inference, a `unit` control expression, or a duplicate declaration).
- **Cascades are structural, not tracked by a baseline.**
  `Poisoned` and `Reported` ([ADR 0049](0049-one-name-resolver-and-one-poison-rule.md)) stop common cascades by design.
  The compiler does not add pre-passes or baseline files to suppress every edge cascade.
  The program fuzzer's single-mistake check ensures each injected mistake reports its expected error, and both mistakes in two separate functions report together.
  It allows extra errors, and `fuzz/known_cascades.txt` is removed.
- **A safe fix keeps its own contract only.**
  Applied alone, a safe fix removes the diagnostics that carry it and adds no lexer or parser error.
  It may remove or shift another diagnostic in a multi-error file.
- **Autofixes stay trivial; prose help may show code.**
  Autofixes cover only trivial mechanical edits, such as a redundant `;` or unused `mut`.
  Plain `help` text may show exact Sisu code without becoming an unsafe fix.

## Considered options

- **Keep the two-tier bar (block or file an issue):** rejected.
  It treats every edge-case combination as backlog work and slows language milestones.
- **Keep `fuzz/known_cascades.txt` and exempt only `E0050`:** rejected.
  Maintaining a cascade baseline still costs fuzzer plumbing, nightly warnings, and issue triage for rare nested generic inputs.
- **Drop all diagnostic checks:** rejected.
  Untrained agents rely on truthful first errors and accurate `--explain` docs for normal single-mistake code.

## Consequences

- `CODING_STANDARDS.md`, `review-sisu`, `solve-issues`, `audit-sisu`, `kaizen`, `docs/agents/triage-labels.md`, `docs/agents/issue-tracker.md`, `GLOSSARY.md` and `docs/development.md` adopt this policy.
- `review-sisu` and `solve-issues` delete the `diagnostic-issues.md` post-merge issue queue.
- `safe_fix_breaches`, `fuzz::assert_safe_fixes`, and `scripts/diag_diff.py` drop the removed-other-diagnostics check.
- `fuzz/known_cascades.txt` and its `SISU_FUZZ_CASCADES` summary plumbing are removed.
- Diagnostic-only compiler heuristics (such as `Rank` in `docs/register.md`) may be removed when convenient, even if a broken compound call emits an extra `E0050`.
- Open `diagnostic` issues that fall in the drop tier close as `wontfix`.
  Open `diagnostic` issues that reject valid programs or accept invalid ones move to the `bug` label.

## Reconsider when

- External human users adopt Sisu at scale and report that multi-error cascades or missing autofixes hurt daily editing.
- Coding agents repeatedly stall on a specific multi-error or rare-shape class that first-error repair cannot clear in one check cycle.
