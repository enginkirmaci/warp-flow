# 21: Workflow graph rail and Template link

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 18, 20
**Source:** [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md)

## What to build

Add the run's read-only workflow graph to the Steps rail:

- In `src/ui/run_rail.rs`/`src/ui/run.rs`, add the chart/list toggle in the rail
  header. In Workflow mode render the run's pinned graph with the existing
  `ui::graph` layout/routing and real node states; highlight the selected step.
  Selecting a node selects that step in the main panel; switching back to
  Steps preserves selection. Reuse the read-only graph rendering code rather
  than creating a second layout or mutating the workflow.
- Show the Template action in the Workflow rail header; it opens the
  repository's existing Workflow editor in Repos (navigation pushes history).
  The mini rail keeps showing Steps.
- Keep the top-level Workflow tab for now (Task 25 removes it). Add probes for
  the mode toggle, graph node selection, selection persistence, Template
  navigation and the node states using a real pinned graph; update the run
  workspace probe.

## Acceptance criteria

- [ ] The rail toggles between Steps and a real read-only graph of the run's
      pinned workflow; node states and the highlighted selection match the run.
- [ ] Selecting a node selects the same step as the Steps row; switching modes
      keeps the selection; no graph mutation is possible from the rail.
- [ ] Template opens the repository's Workflow editor (existing Repos screen)
      and pushes history; the current top-level Workflow tab still exists.
- [ ] Reuse `ui::graph`; no second layout/routing implementation or fixture
      step set is introduced.
- [ ] Graph-rail/workspace probes pass.

## Verification

- [ ] `cargo test --locked -p warp-flow --test run_workspace_probe`
- [ ] `cargo test --locked -p warp-flow --test workflow_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/run_rail.rs`
- `src/ui/run.rs`
- `src/ui/screens/workflow/render.rs` or `src/ui/graph.rs` — only if a read-only graph component is extracted
- `tests/run_workspace_probe.rs` (new, shared with Task 18)
- `tests/workflow_probe.rs` (only if a helper extraction affects it)

## Dependencies

- 18 — workspace frame and rail.
- 20 — selected-step record shares `run.rs`; serialize after it.

## Estimated scope

Medium — 3–5 files, reusable graph rail + probes.
