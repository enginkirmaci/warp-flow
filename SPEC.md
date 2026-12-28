# Spec: Runs section redesign — V1

Status: implemented (2026-12-28; umbrella amended for the delivered modules)  
Date: 2026-12-19  
Design source: OpenDesign project `warp-flow` (formerly `workflow`; the project
id is still `workflow`) — Kapsam (P2), `prototype-p2-kapsam.html` and its
project README. The current prototype code and README define three Run
tabs (Run, Changes, Documents). Several older screenshots still show the retired
five-tab UI and are not authoritative.

## Objective

Bring the Workflow design's Runs section into the warp-flow desktop app without
copying prototype fixtures: a repository-row swimlane board with seven engine
lanes, a New run page with real source previews, and a Run page whose Run,
Changes and Documents tabs use real run records, artifacts, diffs and graph.
The title-bar shell gains the global lane-status group/detail, Ctrl-K search and
Alt← history.

Target user: the developer operating agent runs from warp-flow — triaging,
answering, inspecting, reviewing and landing runs.

Success is behaviour a person can use: every visible value comes from the
scanned run or the repository; the design's missing capabilities are backed by
real store/engine/host work; and the redesign preserves the engine's durable
markdown protocol, merge barrier, approval rules and cleanup ordering.

The work is split into seven independently testable modules. The approved
module map and build order are in [`spec/capability-map.md`](spec/capability-map.md).
Each module has its own spec under `spec/`.

## Scope decisions

- **In scope:** Runs board, repository scope list, title-bar shell (status
  group/detail, Ctrl-K search, back/history, list width/auto-fold), New run,
  Run page head/tabs, Run workspace plus Steps/Flow rail, Changes and
  Documents tabs.
- **Out of scope:** Repos, Settings and About redesign; Jira; merge-queue/PR
  decisions; external “Open commit” links; the retired History and top-level
  Workflow tabs.
- **Added after V1:** structured question kinds `select`, `multi` and `text`
  (ADR-0034), and typed questions are produced by the engine; the flow store
  and lifecycle, agent isolation, doctor and gc modules also grew in
  `warp-flow-core` after the redesign.
- **Real capabilities added:** separate Paused lane; real repository-document
  sources and source-only New run; real Request changes, Restart from code,
  Restore last good and later approval of a held result.
- **Kept:** Documents remains a reader with guarded editing of owner files when
  the engine is idle.
- **Search scope:** Ctrl-K search filters Runs and Repos lists, and the
  Settings/About sections have their own single filter (“Search settings…”);
  the earlier deferral of Settings/About search was lifted.
- **Persistent vs session state:** history, selections, rail ratio/collapse,
  scope/filter/query and scroll restoration are in-memory view state. Only
  settings that already persist (for example list width and favorites) keep
  persisting.

## Tech Stack

- Rust, edition 2024; GPUI `0.3.0` and `gpui-kit` `1.0` for the desktop app.
- `warpui-kit-core`, `warpui-kit-markdown`, `warpui-kit-diff` and
  `warpui-kit-picker` for shared controls, markdown, diffs and pickers,
  pinned by the `kits-v…` tag in `Cargo.toml`.
- `warp-flow-core` path dependency for the engine. It stays UI-free, model-free
  and network-free; the app talks to harnesses through the door.
- Durable state is markdown under `.scratch/<feature-slug>/` only. No database
  and no memory-only durable state. View/history state is not durable.
- The only new dependency planned is `warpui-kit-picker`, already in the
  `warp-suite` kits line. Do not add an HTTP/Jira client in this version.

## Commands

Run from the repository root.

- Build: `cargo build --locked`
- Dev: `cargo run --locked -- --repo <path>`
- Test app probes: `cargo test --locked -p warp-flow`
- Test engine: `cargo test --locked -p warp-flow-core`
- One UI probe: `cargo test --locked -p warp-flow --test <probe_name>`
- One core probe: `cargo test --locked -p warp-flow-core --test <probe_name>`
- Lint app: `cargo clippy --locked --all-targets -- -D warnings`
- Lint engine: `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
- Format check app: `cargo fmt --all --check`
- Format check engine: `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`

Always run both test packages: a green app suite says nothing about the engine.

## Project Structure

```
SPEC.md                     this umbrella spec and index
spec/
  capability-map.md         approved module map, dependencies and build order
  SPEC-runs-foundation.md   shared lane/store/view-state/history/reader contracts
  SPEC-review-actions.md    durable engine/host review actions
  SPEC-runs-shell.md        title-bar shell, Runs repository list and board
  SPEC-new-run.md           page-style New run with real sources
  SPEC-run-workspace.md     Run head/tabs, Run workspace, step record, rails
  SPEC-changes.md           Changes tab: task rail, review bar, diff, modals
  SPEC-documents.md         Documents tab: issue-folder reader and guarded edit
src/ui/                     app views; existing modules are evolved, new
                            composites live beside them
src/store/                  scanned run model and pure selectors
crates/warp-flow-core/      engine: the run engine plus the flow store,
                            isolation, doctor, gc and review-action modules;
                            no UI
tests/                      headless GPUI probes (existing pattern)
docs/adr/                   accepted decisions; review actions add ADR(s)
```

Module specs list the files each module owns. New modules should live in files
named for their responsibility, not in `window.rs`; shared integration files
(`src/ui/window.rs`, `src/ui/detail.rs`, `src/ui/screens/mod.rs`, `src/ui/mod.rs`,
`src/theme.rs`) have one integration owner at a time.

## Code Style

Use the kits; add a new control only when no kit primitive or existing app
piece expresses it, and then compose it from kit primitives and theme tokens.

```rust
// Prefer existing kit controls and theme tokens over new primitives.
controls::button(
    "flow-new-run-create-btn",
    "Create run",
    controls::BtnKind::Primary(theme::on_accent()),
    theme::accent(),
    theme::font_control(),
    can_create,
    cx.listener(|this, _, window, cx| this.create_new_run(window, cx)),
)
```

Conventions that follow the codebase:

- `pub(crate)` for app internals; small pure helpers; explicit error strings
  that say what failed and what to do next.
- UI composition uses `warpui-kit-core` controls/fields/shell/settings,
  `warpui-kit-markdown` for documents, `warpui-kit-diff` for diffs and
  `warpui-kit-picker` for filtered pickers. Icons come from `assets/icons/`.
- Use `theme::*` and `warpui_kit_core::palette` tokens; no hard-coded colours.
  Respect text scaling (`theme::scaled`) and reduced motion.
- Every interactive element is keyboard reachable and has a debug selector
  (`flow-…`) plus an `A11y` role/name. Controls must not be simulated in memory
  when the engine owns the transition.
- Store/view logic stays pure and unit-tested; GPUI views only render loaded
  state and call host/window methods.
- New source files carry the `//!` module comment explaining the contract.
  Comments state invariants and reasons, not a paraphrase of the code.
- Tests follow the existing `tests/*_probe.rs` pattern: scratch `HOME` with a
  static lock, seeded git repository/issue folder, real clicks/keys and debug
  selectors.

## Testing Strategy

- **Engine (`warp-flow-core`):** unit tests and core probes for review actions,
  held-result approval, budgets, refusals and durable records. No UI in core.
- **App model:** pure unit tests for seven-lane mapping, lane counts, task
  progress, view state, history stack, source-only spec creation and shared
  readers.
- **UI probes:** headless GPUI probes for board, title-bar status/search/back,
  New run, Run workspace, Changes and Documents. Rewrite the probes whose
  assumptions change (`board_probe`, `board_reveal_probe`, `run_probe`,
  `actions_probe`, `new_run_probe`, `screens_probe`, `changes_probe`,
  `documents_probe`, `workflow_probe`, `shortcuts_probe`, `repo_refresh_probe`)
  and add focused probes for new modules.
- **Manual check:** run the app at 1500×960 and below 1180 px; check the board
  scroll, 60/40 rail split, waiting question, Changes modals, Documents reader
  and title-bar status popover against the design screenshots.
- **Verification gate:** both test suites, both clippy commands and both fmt
  checks pass before a module is marked done. A probe must assert real engine
  files/results, not only painted labels.

## Boundaries

- **Always:** preserve the engine's durable markdown state; route state-changing
  actions through `Host`/engine; use existing kits and controls; keep debug
  selectors and accessibility names; update probe expectations when behaviour
  changes; document engine decisions in ADRs.
- **Ask first:** adding dependencies beyond `warpui-kit-picker`; changing the
  door protocol or wire schema beyond the additive `"paused"` column value;
  changing the default workflow template or engine approval vocabulary;
  introducing a new persisted setting; touching Repos/Settings/About UI.
- **Never:** write issue-folder state from a UI view while the engine owns it;
  simulate a review/merge/approval transition in the UI; run git reset/branch
  commands from the UI; relax the merge barrier, dirty-tree refusal, cleanup
  ordering or yes/no approval rules; fabricate fixture runs, PRs, Jira tickets,
  durations or commit SHAs; commit secrets; add a database; remove a failing
  test without replacing the invariant it protected.

## Success Criteria

1. The Runs board shows every repository with work as a row and the seven
   lanes in order Triage → Landed, with Paused as its own lane; counts and
   summaries use one model and match the real scan.
2. The Runs repository list keeps every configured repository (including one
   with no runs), stars persist, and scope/filter/search produce the designed
   empty states and board behaviour.
3. The title bar shows the global lane-status group and its detail panel on all
   sections; Ctrl-K filters the Runs/Repos lists; Back/Alt← restores the prior
   view, selection and scroll position; the list auto-folds below 1180 px.
4. New run is a page, attaches local files and repository Markdown documents
   with real previews, supports source-only creation, copies sources into the
   issue folder durably, and opens the created run in Triage after a scan.
5. The Run page has exactly Run, Changes and Documents tabs; the Run tab is a
   resizable 60/40 workspace with a Steps/Flow rail, a persistent waiting
   question, real selected-step/task records, inline documents and diffs, and
   no fixture-only description of a step.
6. Changes provides the real task rail, review bar, file list and diff, and
   confirmation modals; Approve result writes the same question the Run card
   writes; Request changes, Restart from code, Restore last good and held-result
   approval are engine actions with tested refusals and durable results.
7. Documents lists the real issue-folder documents and renders them; owner
   files remain editable when the engine is idle and engine files are read-only.
8. The app and engine suites, clippy and fmt checks pass; no prototype fixture
   data, Jira client or unsupported question shape ships as if it were real.

## Capability Map

See [`spec/capability-map.md`](spec/capability-map.md). Module specs, in
dependency order:

1. [`spec/SPEC-runs-foundation.md`](spec/SPEC-runs-foundation.md)
2. [`spec/SPEC-review-actions.md`](spec/SPEC-review-actions.md)
3. [`spec/SPEC-runs-shell.md`](spec/SPEC-runs-shell.md)
4. [`spec/SPEC-new-run.md`](spec/SPEC-new-run.md)
5. [`spec/SPEC-run-workspace.md`](spec/SPEC-run-workspace.md)
6. [`spec/SPEC-changes.md`](spec/SPEC-changes.md)
7. [`spec/SPEC-documents.md`](spec/SPEC-documents.md)

## Out of Scope (Deferred)

- Jira integration (read/write) and the prototype's Jira fixture tickets.
- Pull-request/merge-queue decisions (`Wait / Skip / Stop`) and external forge
  integrations; warp-flow's merge mode stays local.
- Per-option intent metadata on question steps; structured question kinds
  (`select`, `multi`, `text`) were added after V1 (ADR-0034) and the engine
  generates them, while approval questions remain `yes`/`no`.
- One-click “Open commit” or “Open in Jira” external links without a real handle.
- Full-width Repos flow editor, Repos Overview/Gates pages,
  Settings/About redesign. Flow rename/duplicate/export/import/delete were
  added later (flow lifecycle in Repos and `warp-flow-cli flow`).
- Settings/About search was added later as the section's own single filter
  (“Search settings…”); it is no longer deferred.
- Persisting history, per-run selections, rail ratio or collapsed state across
  restarts.
- A separate `?` shortcut binding (Ctrl+/ remains the shortcut sheet).
- History and the old top-level Workflow tab from older screenshots.
- Fixture content: sample runs, fake PRs, hard-coded 14-step narratives,
  fabricated durations/commit SHAs and generated documents.

## Open Questions

None. Scope, module boundaries, controls and the four capability decisions were
confirmed by the user on 2026-12-19; the remaining product decisions are
recorded in the module specs and their resolved-decisions sections.
