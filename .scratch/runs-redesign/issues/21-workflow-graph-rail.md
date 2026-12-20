# 21: Workflow graph rail and Template link

**Status:** resolved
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

- [x] The rail toggles between Steps and a real read-only graph of the run's
      pinned workflow; node states and the highlighted selection match the run.
- [x] Selecting a node selects the same step as the Steps row; switching modes
      keeps the selection; no graph mutation is possible from the rail.
- [x] Template opens the repository's Workflow editor (existing Repos screen)
      and pushes history; the current top-level Workflow tab still exists.
- [x] Reuse `ui::graph`; no second layout/routing implementation or fixture
      step set is introduced.
- [x] Graph-rail/workspace probes pass.

## Verification

- [x] `cargo test --locked -p warp-flow --test run_workspace_probe`
- [x] `cargo test --locked -p warp-flow --test workflow_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-20: added the Steps/Workflow mode toggle to the Run rail header
  (`run_rail.rs`), storing the choice in the existing per-run
  `ViewState::rail_view()` without pushing history. Workflow mode draws the
  run's pinned graph through the shared `ui::graph` layout/routing and node
  states, marks the selected step, and selects the same step as a Steps row
  through `window::select_run_step` (so history and main-column selection are
  identical); switching modes, collapsing and restoring the mini rail keep the
  selection, and the mini rail keeps showing Steps. The Workflow header carries
  `Template`, which opens the run repository's existing Workflow editor in
  Repos and pushes one history entry through the new
  `window::open_run_template`, so Back restores the run, Workflow rail view and
  selected node. Extracted the read-only node drawing from
  `screens/workflow/render.rs` into `ui::graph::Diagram`
  (`src/ui/graph/diagram.rs`) and used it from both the editor/read-only
  screens and the rail; the graph layout/routing remains `ui::graph`'s only
  implementation and the rail exposes no editor or mutation controls. The
  selected-step record, waiting card, mini-rail Steps content and top-level
  Workflow tab are unchanged (tab count still four until Task 25). Added
  `run_workspace_probe` cases for the mode toggle, pinned-graph nodes and real
  node states (`done`/`running`/`idle`/`waiting on you`/`skipped`), node
  selection/history, mode-switch selection persistence, mini-rail Steps, node
  layout reuse, Template navigation/Back, read-only rail controls and the
  top-level Workflow tab; the split probe also asserts the header toggle.
  `workflow_probe` needed no changes and stayed green after the helper
  extraction. Verification: `cargo test --locked -p warp-flow --test
  run_workspace_probe` (16 passed), `cargo test --locked -p warp-flow --test
  workflow_probe` (27 passed), `cargo test --locked -p warp-flow` (all probes
  and unit tests green), `cargo build --locked`, `cargo fmt --all --check` and
  `cargo clippy --locked --all-targets -- -D warnings` pass (only the
  pre-existing local-kit path-override manifest warnings).
