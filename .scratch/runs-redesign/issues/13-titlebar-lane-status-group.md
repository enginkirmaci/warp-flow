# 13: Title-bar lane-status group and detail

**Status:** resolved
**Category:** enhancement
**Blocked by:** 01, 09
**Source:** [`SPEC-runs-shell.md`](../../../spec/SPEC-runs-shell.md)

## What to build

Add the global lane-status summary to the title bar:

- `src/ui/status_group.rs` + `src/ui/chrome.rs`: one compact button after the
  title-bar search area showing an icon and count for every non-empty lane in
  workflow order, no labels or individual backgrounds. Use lane hues, spin
  Running under reduced-motion rules and expose an accessible name with the
  counts. Hidden when no runs exist.
- Clicking opens one anchored popover (`Run statuses`) with total runs and
  repositories, one section per non-empty lane in workflow order, and that
  lane's real runs (title, `repo · step · task` or state fallback, age).
  Selecting a row opens the run with the Runs list retained and pushes history.
- Close on ×, Esc, second activation, click outside or navigation. Counts are
  the global scan counts from Task 01, independent of section/scope/filter/query.
- Add `tests/status_probe.rs` covering ordering, counts across sections,
  detail rows, open/close paths, opening a run, empty state and accessible
  labels.

## Acceptance criteria

- [x] The group shows only non-empty lanes in workflow order with real global
      counts on every section and updates after scans; zero runs hides it.
- [x] The popover shows real lane sections and run rows (title, repo·step·task,
      age) and opens the chosen run while retaining the list.
- [x] ×, Esc, second click, outside click and navigation close the popover;
      no state is written to disk and no second overlay component is created.
- [x] `tests/status_probe.rs` passes and the title bar still fits Back/search/
      list toggle/window controls with no overlap.

## Verification

- [x] `cargo test --locked -p warp-flow --test status_probe`
- [x] `cargo test --locked -p warp-flow --test shortcuts_probe`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/chrome.rs` — title-bar composition
- `src/ui/status_group.rs` (new)
- `tests/status_probe.rs` (new)

## Dependencies

- 01 — global seven-lane counts.
- 09 — Back/title-bar shell and history push for opening a run.

## Estimated scope

Small — 3 files, composite + popover probe.

## Comments

### 2026-12-19 — resolved

Added `src/ui/status_group.rs` and wired the group into the title bar after the
search area in `src/ui/chrome.rs`:

- The group reads `Snapshot::lane_counts()`, omits empty lanes and keeps
  workflow order with lane-hue icons (Running via `motion::spinner`), counts and
  an accessible `Run statuses: … . Open the list.` name; zero runs renders
  nothing.
- The anchored `Run statuses` popover uses the existing `popover_card` +
  deferred/anchored pattern, shows total runs and repositories, one section
  per non-empty lane in workflow order, and each run's title, `repo · step ·
  task` (state fallback) and age. Rows call the existing `open_run` seam, so
  history is pushed and the Runs list stays.
- It closes on ×, Esc (root capture, before a focused pane consumes it), a
  second activation, a press outside, and any navigation; the state is one
  memory-only field on `FlowApp`, outside `ViewSnapshot` and disk.
- `tests/status_probe.rs` covers empty state, ordering, global counts across
  sections/scope/filter/query and after scans, popover rows, every close path,
  opening a run with the list retained, accessible names/roles and the 1180 px
  title-bar fit.

Verification: `cargo test --locked -p warp-flow --test status_probe`,
`cargo test --locked -p warp-flow --test shortcuts_probe`,
`cargo test --locked -p warp-flow` (all green, 199 unit tests plus every probe),
`cargo test --locked -p warp-flow-core`, `cargo build --locked`,
`cargo clippy --locked --all-targets -- -D warnings` (only the pre-existing
`warpui-kit-picker` unused-manifest warning) and `cargo fmt --all --check`.
