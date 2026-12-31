# Checker probes

For `check/` tasks, probe the applicable shapes below.
Record each probe's today output and wanted output in `Neighbours`.
Use descriptive row names, not row IDs such as `N1` or `U1`.

## Join and `Wrap` changes

- Probe reversed member orders.
- Probe non-default numeric literals (`u8`, `f64`).
- Probe closed-form sibling conversions.

## Join and `unit` changes

- Probe `loop { break if ... }` in direct, `Member`, and bare-break forms.

## `check/generic.rs` and `check/join.rs` changes

- Probe an open owner or `mut` parameter bound during `join_order`.
- Probe a rigid caller `Param` or `T.Item`.
- Probe `one_part` with a split and open local (`a = []`).
- Probe concrete versus open `Assoc` siblings in nested joins.

## Scanned or deferred join members

- Probe side-effecting `if` conditions.
- Probe join members with an unrelated ambiguous interface in scope.

## Join and operator changes

- Probe `i64?`, `string?`, and `i64??` guides on `+`, `-`, unary `-`, `??`, and generic wrappers.

## Waiting or settling join members

- Probe a 3-branch `if ... else if ... else` ending in the concrete branch.
- Probe multi-parameter generics.
- Probe diverging or compound open-neutral siblings (`panic`, `todo`, `loop {}`, `open_none()`, `[None]`).

## Control-row spans

Before Step 4.4, run every control row in `Neighbours` against the base `sisu` binary.
Check the exact `line:col` span, not only the exit status or error code.

## Context-forwarding matrix

When you add or widen a context-forwarding mode (`PickMode`, `pick_guide`, `Expectation`), probe every shape below.
Test both `T?` and `T??` candidates for each shape:

- Direct expressions, `Some(...)`, `[...]`, and `[x; n]`.
- `if` and `match` with closed or open early branches.
- Chained `??` expressions.
- Pass-through, wrapped, and constrained generic calls.

## Settling worklist invariant

For post-call or post-join settling loops (`infer_call` `late_joins`), probe the full matrix below:

- 1 argument versus 2 arguments that share `T`.
- Closed versus open `Any` versus bare-variable optional (`T?`, `T??`).
- Direct calls versus nested `id` or `Boxed` calls.

Confirm that every slot settles, unifies, or closes.

## Differential probe corpus

Before you change `member_walk` or forward a new guide into `infer_call`, run valid generic-call probes against `origin/main`.
Probe `first`, `second`, `Boxed`, `Wrap`, and `Pair` with these inputs:

- `Some([Some(1)])`
- `fi(s.val()) ?? oi`
- `Some(s.val() + 1) ?? None`

Compare the outputs against your branch to catch accept-to-reject regressions.

## Guarded settlement scaling

When a shared settlement walk (`settle_at_span_in`) adds a node-kind guard (such as `is_loop && ...`), add a scaling row.
Use a non-matching nested node kind, such as `if-else` inside a dropped no-`else` `if`.

## Deferred or held `tir` expressions

- Probe `break` inside an open `loop`. Cover valued, bare, and labeled `break`, plus `JoinForm::Loop` and safe `MutCall`.
- Probe `Some(...)` around a deferred `unit` join under expected open `T?`. Include `Some({ ...; e })` and `Some(dbg(e))`.
- Re-join a deferred binding with a second open associated type in both settle orders.
- Probe concrete-twin parity for post-use constraints: `a = Some(4)`, `show(a); a = Lid()`, `if let Some(v) = a`, `[a] -> [i64?]`.
- Probe shared `Pair` type DAG scaling across `m` deferred members (`d = m`).
