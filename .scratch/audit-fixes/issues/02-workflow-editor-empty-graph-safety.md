# 02: The workflow editor cannot panic or offer edits on an empty/unparsed graph

**Status:** resolved
**Category:** bug
**Blocked by:** 01

## What to build

- `add_step(Place::After)` must not index past an empty step list. With no
  selected step, "After" is not offered (or inserts safely at the end); once
  at least one step exists it behaves as today.
- The Add links ("At the start", "After", "At the end") must not be drawn for
  a graph that failed to parse (`graph` is `None`); the broken file is still
  left alone until it parses.
- A zero-step but valid workflow file loads without panic; adding at the
  start or end works.

## Where it lives

- `src/ui/screens/workflow.rs` — `add_step`, `load_template`
- `src/ui/screens/workflow/render.rs` — Add link rendering, graph states
- `tests/workflow_probe.rs` — new probes

## Done when

- [x] Opening a zero-step workflow file and adding a step at either end does
      not panic and writes a valid graph.
- [x] With a zero-step graph no "After" action is rendered (or it inserts
      safely); with an unparsed file no Add link is rendered and the file is
      untouched.
- [x] Verification: `cargo test --locked -p warp-flow --test workflow_probe`
      passes, including the new zero-step and unparsed-file probes.

## Dependencies

- Task 01 — shares the default-graph helpers and probe file.

## Estimated scope

Small — 3 files.

## Comments

- 2026-12-19: `add_step` clamps "After" to the list length/falls back to end;
  Add links are hidden for a missing/unparsed graph and "After" only appears
  with a selection. Zero-step start/end/safe-After and broken-file probes
  pass (`workflow_probe` 23 tests).
