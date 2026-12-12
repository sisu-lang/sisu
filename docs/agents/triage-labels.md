# Labels

Each GitHub issue has one kind, one area and one triage label. A `bug`, `diagnostic` or `perf` issue also has one severity label.

## Kind

| Label        | Use for                                                     |
| ------------ | ----------------------------------------------------------- |
| `bug`        | Wrong output, unsound code, a crash or panic, an accepted invalid program, or a rejected valid program |
| `diagnostic` | A misleading or misplaced error on a common single-mistake shape that stalls repair (ADR 0054)         |
| `perf`       | Compile time, run time or memory that is too high           |
| `cleanup`    | Code that works but is harder to read or change than needed |
| `test`       | Tests, fuzzers and other checks                             |

## Area

`lexer`, `parser`, `checker`, `mir`, `codegen`, `runtime`, `cli`, `fuzz`, `nightly-build`.

## Severity

| Label             | Meaning                                                                                        |
| ----------------- | ---------------------------------------------------------------------------------------------- |
| `severity:high`   | Wrong program output, unsound code, a crash or panic, or accepting invalid or rejecting valid code |
| `severity:medium` | A misleading or misplaced diagnostic on a common single-mistake shape, or a large slowdown on realistic code |
| `severity:low`    | A small diagnostic gap that still stalls repair (ADR 0054), or a slowdown on unusual input |

Rare-shape code tie-breaks, multi-error cascades, missing autofixes, and wording polish are below the filing bar (`docs/adr/0054-diagnostics-focus-on-first-error-repair.md`). Do not file them as `severity:low` issues.

## Triage

The skills speak in terms of five canonical triage roles. The GitHub labels use the same strings.

| Label in mattpocock/skills | Label in our tracker | Meaning                                  |
| -------------------------- | -------------------- | ---------------------------------------- |
| `needs-triage`             | `needs-triage`       | Maintainer needs to evaluate this issue  |
| `needs-info`               | `needs-info`         | Waiting on reporter for more information |
| `ready-for-agent`          | `ready-for-agent`    | Fully specified, ready for an AFK agent  |
| `ready-for-human`          | `ready-for-human`    | Requires human implementation            |
| `wontfix`                  | `wontfix`            | Will not be actioned                     |

When a skill mentions a role (e.g. "apply the AFK-ready triage label"), use the corresponding label. A closed issue is resolved; a `wontfix` issue is closed as not planned.

A fallback issue in `.scratch/` records its labels on `Labels:` and `Status:` lines near the top.
