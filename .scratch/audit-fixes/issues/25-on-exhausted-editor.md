# 25: An edge's `on_exhausted` can be authored in the workflow editor

**Status:** resolved
**Category:** bug
**Blocked by:** 02, 03

## What to build

- Add the `block` / `continue` choice to an edge row in the workflow editor,
  matching the core `Edge::on_exhausted` field. New edges keep the default
  (`None`, which means `block`); choosing `block` may write `None` or
  `Some(Block)` consistently, choosing `continue` writes `Some(Continue)`.
- Round-trip through save/reload; existing edge editing (`to`, `when`, `max`)
  stays unchanged. The generated default graph's review edge keeps its
  default block behaviour.
- Add a probe that sets `continue` on an edge, saves, reloads the template and
  asserts the field is preserved and the graph validates.

## Where it lives

- `src/ui/screens/workflow/fields.rs` — `one_edge_row` / `add_edge`
- `tests/workflow_probe.rs` — edge editing probe

## Done when

- [x] The edge form shows a block/continue control and writes
      `on_exhausted = "continue"` when selected.
- [x] Saving and reloading preserves it; the default (block) does not add
      noise to edges that never set it.
- [x] Verification: `cargo test --locked -p warp-flow --test workflow_probe`
      passes.

## Dependencies

- Tasks 02, 03 — share the workflow editor probe and the edge semantics the
  control exposes.

## Estimated scope

Small — 2 files.

## Comments

- 2026-12-19: each edge row now has block/continue chips for `on_exhausted`;
  block writes None, continue writes Some(Continue), new edges keep None;
  save/reload round-trips via workflow_probe (27 tests).
