# 13: Title-bar lane-status group and detail

**Status:** needs-triage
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

- [ ] The group shows only non-empty lanes in workflow order with real global
      counts on every section and updates after scans; zero runs hides it.
- [ ] The popover shows real lane sections and run rows (title, repo·step·task,
      age) and opens the chosen run while retaining the list.
- [ ] ×, Esc, second click, outside click and navigation close the popover;
      no state is written to disk and no second overlay component is created.
- [ ] `tests/status_probe.rs` passes and the title bar still fits Back/search/
      list toggle/window controls with no overlap.

## Verification

- [ ] `cargo test --locked -p warp-flow --test status_probe`
- [ ] `cargo test --locked -p warp-flow --test shortcuts_probe`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/chrome.rs` — title-bar composition
- `src/ui/status_group.rs` (new)
- `tests/status_probe.rs` (new)

## Dependencies

- 01 — global seven-lane counts.
- 09 — Back/title-bar shell and history push for opening a run.

## Estimated scope

Small — 3 files, composite + popover probe.
