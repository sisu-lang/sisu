# Ledger

`.scratch/<batch>/progress.md` holds the state of one batch. Reserve it atomically with `python3 .agents/skills/solve-issues/scripts/ledger.py init .scratch issues-<date>`, which picks a unique `<batch>` such as `issues-2026-11-26` or `issues-2026-11-26b` and writes this skeleton. Add a line after each event. A new session goes on from the last line of "Events".

```markdown
# Batch <batch>

Started <date> on origin/main <sha>. Build: <path of the origin/main sisu>.

## Issues

| Issue | State | Group | Note |
| --- | --- | --- | --- |
| #<N> | open / closed: fixed on main / closed: wontfix / held / held: needs spec / in branch <branch> / in group / pulled into <group> | <group> | <one line> |

## Groups

| Group | Issues | Order | Flow | Branch | Worktree | State |
| --- | --- | --- | --- | --- | --- | --- |
| A | #<N>, #<N> | 1 | full / light | fix/<batch>-<group> | .claude/worktrees/<batch>-<group> | waiting / root cause / task <N> / final review / PR #<N> |

## Decisions

- <date> Stop 1: <what the user chose>.
- <date> Stop 2, group <X>: <local or structural fix approved; pulled-in issues, guards, and `docs/register.md` rows>.

## Tasks

| Group | Task | Issues | Base | Head | Mutation (commit, last line, tally) | Review run | Rulings | Verdict |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A | 1 | #<N> | <sha> | <sha> | <sha>: <line>; mutants: <n> gaps, <n> redundant, <n> equiv, <n> bugs / light | <RUN path> | rulings-1.md: <n> accepted | approve / round <n> |

## After the merge

- <user-approved deferred finding>: <runnable repro>.

## Events

- <date time> <one line: dispatched, reported, ruled, merged main, and so on>.
```
