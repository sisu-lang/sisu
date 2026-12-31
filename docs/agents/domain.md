# Domain Docs

How engineering skills read Sisu's single-context domain docs before exploring the repository.

## Before exploring, read these

- **`GLOSSARY.md`** at the repository root.
- **`docs/adr/`**: read ADRs that touch the area you plan to change.
- **`docs/register.md`**: check unbuilt rulings and known structural debt.

## File structure

```
/
├── GLOSSARY.md
├── docs/
│   ├── register.md
│   └── adr/
│       ├── 0006-values-correctness-simplicity-readability-performance.md
│       └── 0054-diagnostics-focus-on-first-error-repair.md
└── crates/
```

## Use the glossary's vocabulary

Use terms as `GLOSSARY.md` defines them in issue titles, proposals, hypotheses, and test names. Avoid synonyms that the glossary rejects.

If a concept is missing from `GLOSSARY.md`, check whether you are inventing vocabulary. Otherwise add the term in the pull request that introduces it.

## Flag ADR conflicts

If your output contradicts an existing ADR, state the conflict explicitly:

> _Contradicts ADR 0006, but worth reopening because…_

## Before Round 1 ADR review

1. Read every ADR listed in `Builds on`, including notes and open items.
2. Grep every cited `crates/sisuc` or `crates/runtime` symbol and mutable global.
3. Verify external CLI or tool flags with GitHits.
4. Compile runnable ADR examples. Verify non-runnable examples against `docs/reference/`.

## Cross-cutting ADR boundary matrix

Before drafting a proposed ADR for ownership, ABI, concurrency, or modules, check these boundaries:

- Value kinds and `NoCopy` versus copyable types.
- `any I` tables and C callbacks.
- Multi-entry projects and `sisu verify`.
- Relevant debt rows in `docs/register.md`.

## ADR sections

An ADR has a `## Reconsider when` section. It names the facts that would reopen the decision, such as a measurement, a release of a tool or a new language feature. One line is enough. The `adr_problems` check in `site/build.py` fails for each ADR numbered 0050 or later without it. ADR 0046 has the same idea under `## What would reverse this`; the next pull request that amends it renames that heading.
