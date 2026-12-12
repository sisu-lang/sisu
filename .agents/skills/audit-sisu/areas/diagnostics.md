# Area: diagnostics

Every program the language forbids gets a diagnostic, and common single-mistake
code gets a truthful first error at the right line (`CODING_STANDARDS.md`,
"Diagnostics"; `docs/adr/0054-diagnostics-focus-on-first-error-repair.md`).
Every message is built in `crates/sisuc/src/diagnostic/registry.rs`, and the
existing cases are the fixtures in `crates/sisuc/tests/diagnostics` and the
unit tests of the lexer, parser and checker.

## Probes

- Unrejected invalid programs: feed programs the language forbids to `sisu check`
  and verify that none exits 0.
- Crashes and span safety: test multibyte characters, empty files, and last lines
  with no trailing newline for panics or invalid spans.
- Recovery: the parser reports one error per broken item and resumes at the next;
  two independent errors in separate functions must both report.
- Truthfulness on common single-mistake code: flag messages that leak compiler
  internals (`tir`, poison, internal type names) or state a false Sisu rule.
  Also flag messages that blame an unrelated item or offer a broken safe fix.

Drop and do not report: rare-shape code or span tie-breaks, multi-error cascades,
missing autofixes, untested registry variants, or wording polish (ADR 0054).

Severity is `gap`, unless a forbidden program gets no diagnostic at all
(then `wrong`) or `sisu` fails (then `crash`).
