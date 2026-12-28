# Spec: Flow views — read-only preview and flow-scoped editor — V1

Status: implemented  
Depends on: `flow-store`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Give the example preview and the flow-scoped editor a shared read-only **flow
body** (formerly the routed Flow detail page, removed in the simplification
pass) with the existing flow diagram, a loops legend and a complete step inspector, and make the existing
flow editor open, reload and save a selected flow rather than only the
single legacy template. The read-only presentation is shared with the example
preview and draft surfaces so facts and wording cannot drift.

Success: a flow card opens the flow-scoped editor; the shared read-only body
(example preview) lets a diagram node be selected and shows its complete facts
without any editing control; declared loops in the legend match the painted
diagram; broken/missing flows are honest; and the editor edits the right
`.flow` file with existing revision rules.

## Current behavior

- `Section::Repos` opens `WorkflowScreen` directly on the repository's single
  `.flow/workflow.toml`; there is no flow list or read-only detail.
- `ui::graph` (`layout`, `route`, `Diagram`) is pure/read-only and reusable for
  any `Workflow`, including drafts and invalid mid-edit graphs. The Run rail is
  its only live read-only consumer.
- The editor's `render_read_only` branch is effectively unwired and tied to a
  run; its read-only step card omits edges/triggers, merge fields and per-field
  selectors. The editor's inspector edits state and shows only a subset.
- `WorkflowScreen::path()` resolves the legacy repo template (or a run pin);
  there is no flow id/path identity in its same-file/reload logic. The Run rail
  **Open flow** action opens the repository editor.
- No flow facts strip or loops legend exists for a repository flow.

## New behavior

### Shared read-only flow body (preview) — revised

- In the simplification pass the separate routed Flow detail page was removed:
  repository flow cards open the flow-scoped editor directly. The read-only
  body described below remains as the shared example-preview component in
  `flow-compose`; it is not a routed screen and has no page header/actions.
- The shared body identifies its flow via the `flow-store` flow reference/id
  and repository supplied by its caller; it does not build paths or choose
  defaults itself.
- It reads loaded flow data from the store snapshot (flow summaries include the
  parsed graph when valid) or an explicit background load; no filesystem/git
  reads in render. Preserve the selected step and scroll position across scan
  refreshes when the step still exists; select a deterministic readable step
  when the flow changes or the previous selection disappears.
- The read-only body carries no page header, Back link or editor hand-off of
  its own: the caller (`flow-compose` example preview) supplies the header and
  its Close / Use actions. The transient `from <based_on>` suffix is shown only
  when a caller supplies it; `based_on` is not a persisted flow-file fact in
  V1. The old subtitle/path row and the separate flow-facts strip are removed.
- Body (wide layout): a quiet **Flow diagram** heading with the hint
  "Arrows read downwards; accent arrows loop back", then the workflow diagram
  using the existing `ui::graph` layout/route/diagram, with the same
  translatable/accessible node treatment and scrolling/clamping policy as the
  editor; clicking a node selects that step. Next to it the read-only inspector
  for the selected step; at the bottom of the diagram column a **Loops** legend
  derived from `Workflow::edges()` — sender, target, trigger (`when`),
  max/budget and exhaustion policy — matching every declared edge painted as a
  loop. Do not use a dependency-only/ancestor-filtered legend that disagrees
  with the graph.
- Inspector header: kind glyph, step name and `kind · step N of M` (the visible
  "Read-only" badge is removed; the surface still has no editing controls).
  Below the step sections and a divider, the flow facts are shown: Flow,
  Repository, File (relative `.flow/...toml`), Revision and Size
  (`N steps · M gates`). The inspector uses the design's quiet single-column
  rows and separators rather than boxed cards.
- Read-only inspector shows every declared step fact, grouped clearly: id, kind,
  enabled/disabled, per-task; for harness — skill, harness, model, effort; for
  gate — command, folder/cwd, timeout, produces; for merge — on-conflict and
  on-gate-failure (and mode/push if modeled); produces for all kinds; declared
  dependencies (`depends_on` omitted = all above, `[]` = nothing, list) and the
  resolved `Workflow::dependencies` separately; and every edge the step sends
  (target, trigger, max, exhaustion). Use one shared wording source for labels
  and values; every value has a stable debug selector/accessible name.
- There are no edit, add, remove, move, enable/disable, save, delete or
  run-state controls in the read-only body. It shows no run state or fabricated step
  states.
- Missing/broken/unreadable flows show an honest error/problem panel with the
  path and message; no graph or fake facts are drawn. A valid but empty graph
  shows an empty state. Back still works.
- The read-only graph+inspector+facts presentation is extracted into reusable
  components (or shared helpers) used by the example preview in `flow-compose`,
  with a caller-supplied selector prefix and header/actions; the preview does
  not duplicate the inspector or loops logic.

### Flow-scoped editor

- The editor is now the direct destination of a repository flow card. Its
  page head draws **Back to <repo>**, the flow name and the
  repository/steps/gates meta, and the graph column gets a **Flow diagram**
  heading with the hint "Arrows read downwards; accent arrows loop
  back". Flow facts stay in the existing editor head/path line; the editor's
  own Save/Add/Remove/Revisions controls stay unchanged.
- `WorkflowScreen` gains a flow-scoped entry point (for example
  `show_flow(repo, flow)`) that loads and saves the exact flow path from
  `flow-store`. Its same-open/reload identity includes the flow id and path so
  polling cannot mistake one flow for another. The existing dirty, save-in-
  flight, validation, revision-append, external-change and broken-file guards
  stay intact.
- `show_repository`/legacy behavior still opens the repository's default flow
  (resolving through `flow-store`); opening a repo with no legacy slot and a
  sole named flow opens that flow; multiple named flows without a legacy flow
  are chosen only through a flow card's editor hand-off, not an arbitrary
  default.
- The editor's header/facts identifies the flow and file (e.g. its path/
  revision) so a person can tell which flow is being edited. Existing selectors
  (`flow-workflow-*`) and run read-only mode behavior remain stable; the shared
  read-only body uses distinct selectors.
- A flow card opens the editor for that flow and **Back to <repo>** returns to
  the flow view/list as history dictates. Saving a named flow writes only that
  file through the engine's revision rules; run pins are never touched.
- The existing Run rail **Open flow** hand-off keeps opening the repository's
  editor for a run; when the run's flow name identifies a repository flow,
  the editor opens that flow, otherwise the repository default (legacy
  behavior). It must not break existing run-rail Back restoration.

## Tech Stack

Rust GPUI; existing `ui::graph` components (no new graph algorithm), kit
controls/theme tokens, `flow-store` graph/flow model, existing `WorkflowScreen`
editor. No new dependency.

## Commands

- `cargo test --locked -p warp-flow`
- `cargo test --locked -p warp-flow-core`
- Focused: a new `flow_detail_probe` (or additions to workflow/screens probes),
  `cargo test --locked -p warp-flow --test workflow_probe`,
  `--test run_workspace_probe`
- Both clippy and fmt passes.

## Project Structure

```
src/ui/flow_detail.rs (or screens/flow.rs)  new read-only screen + state
src/ui/flow_facts.rs / flow_view.rs         shared read-only facts/inspector/
                                            loops legend presentation
src/ui/graph/*                              existing pure layout/route/diagram
src/ui/screens/workflow.rs (+render/fields) flow-scoped show/load/save; share
                                            read-only wording where useful
src/ui/window.rs, screens/mod.rs, detail.rs flow detail/editor routing and
                                            history (integration owner)
tests/flow_detail_probe.rs                  detail + editor hand-off probes
```

`flow-views` owns the read-only screen and the editor's flow identity. It does
not own the repository flow cards, compose/preview chrome, Add page, or
run/flow store semantics. Shared shell routing files have one integration owner
(`repos-flows`).

## Code Style

- Read-only rendering derives every value from `Workflow`/`Step`/`Edge` via
  shared helpers; no editor state or input fields are reused for detail.
- One shared label/value formatter for detail and example preview; selectors are
  supplied by the caller (`flow-detail-*`, preview prefix).
- No filesystem I/O or default-flow decisions in render/entities; the store
  provides graphs and the engine provides paths.
- Use existing graph node labels/icons/accessibility; respect text scaling and
  horizontal/vertical scroll behavior of the current graph column.

## Testing Strategy

- Pure/unit tests for loops-legend derivation (all declared edges, triggers,
  budgets, exhaustion; not ancestor-filtered) and read-only fact formatting
  (dependencies declared vs resolved, each step kind, merge repairs). Reuse the
  graph unit tests for 12- and 15-step flows; cycles in an invalid draft still
  render safely.
- Flow views probe: seeded legacy and named flows; read-only preview body; card/editor navigation;
  12/15-node diagrams; node click changes the inspector; every inspector field
  and flow fact; loops legend matches declared edges; no `flow-workflow-add*`/
  save/edit controls; broken/missing flow error; narrow width scroll; preserved
  selection across refresh; distinct preview selector prefix.
- Editor probe: `show_flow` opens the right named file, saves only that file
  with revision append, preserves dirty/external-edit/broken-file guards, opens
  from the flow card's editor hand-off and returns; existing workflow screen tests remain
  meaningful. `run_workspace_probe` Open flow still reaches the editor and Back
  restores the run.
- Update `screens_probe` routing expectations intentionally (Repos no longer
  opens the editor directly). Both suites, clippy and fmt pass.

## Boundaries

- **Always:** use `flow-store` flow identity/paths; render from loaded graphs;
  derive the loops legend from `Workflow::edges()`; share read-only wording with
  preview; preserve the editor's revision/dirty/broken-file invariants; keep run
  pins untouched; keep accessibility and debug selectors distinct.
- **Ask first:** adding graph interactions (zoom/pan/edge selection), changing
  the graph layout/rendering contract, showing or persisting `based_on`, or
  editing flow files from the read-only preview body. Changing `WorkflowScreen` read-only run
  behavior requires care and is outside this module.
- **Never:** put edit/save/kind/dependency controls in the read-only preview body; invent step
  states or run states; silently default an ambiguous flow; edit a pinned run
  copy from the repository editor; read `.flow`/git in a render function; break
  the existing editor's save guards or run Open flow hand-off.

## Success Criteria

1. A flow card opens the flow-scoped editor directly; the shared read-only body
   (example preview) shows the diagram, selectable nodes, full read-only
   step facts, flow facts and a loops legend that exactly reflects declared
   edges; no editing controls; broken/missing flows show an honest error.
2. The read-only diagram/inspector/legend is reused by the example preview via a
   selector prefix, with no duplicated formatting.
3. A flow card and the Run rail's **Open flow** open the selected named/legacy
   flow; edits save it
   at the correct path with existing revision/dirty/validation rules and never
   touch a run pin; Back behavior remains correct.
4. Both test suites, clippy and fmt pass; unrelated Repos/Run behavior remains.

## Out of Scope (Deferred)

- Editing in the read-only preview body, graph zoom/pan/edge labels, persisted
  `based_on`, and run-state visualization on the repository graph. Flow
  deletion/rename/duplicate/export/import were added later in the flow
  lifecycle.
- Repository flow cards, inline composer, example picker chrome and Add page.
