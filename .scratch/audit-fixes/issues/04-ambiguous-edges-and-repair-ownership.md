# 04: Ambiguous edges and shared repair steps are refused before a run

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- Refuse a step that declares two edges with the same trigger (`when`) even
  when their targets differ. Today validation only rejects the same
  `to:when` pair, while the scheduler's `find(|edge| edge.when == trigger)`
  silently makes the second edge dead configuration.
- Make a named merge repair step (`on_conflict` / `on_gate_failed`) owned by
  at most one merge across **both roles**, not one map per role. A step that
  is the conflict step of one merge and the gate-failure step of another is
  refused.
- Add validation tests for both refusals and keep the existing duplicate-edge
  and merge-ownership tests passing.

## Where it lives

- `crates/warp-flow-core/src/graph.rs` — edge validation, named repair-step
  validation and the inline tests

## Done when

- [x] `edges = [{ to = "code", when = "verdict_changes" }, { to = "docs", when = "verdict_changes" }]`
      is refused with a sentence naming the step and trigger.
- [x] A target named as `on_conflict` by merge A and `on_gate_failed` by merge B
      is refused.
- [x] Existing valid graphs (including `.flow/workflow.toml`) still validate.
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

None.

## Estimated scope

Small — 1 file.

## Comments

- 2026-12-19: validation now refuses a duplicate trigger even for different
  targets and uses one map for `on_conflict`/`on_gate_failed` ownership across
  merges/roles. New validation tests pass; `.flow/workflow.toml` still
  validates.
