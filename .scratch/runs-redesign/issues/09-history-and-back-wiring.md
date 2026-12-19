# 09: History, Back and title-bar shell wiring

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 02
**Source:** [`SPEC-runs-shell.md`](../../../spec/SPEC-runs-shell.md), [`SPEC-runs-foundation.md`](../../../spec/SPEC-runs-foundation.md)

## What to build

Wire the pure history/view models into the window and give the title bar its
Back affordance:

- Add memory-only `history` and `view_state` fields to `FlowApp`, plus a
  `query` string (empty until the search UI, Task 14, writes it). Define the
  concrete `ViewSnapshot` at the window integration seam with section, open
  run/screen, RunTab, selected repository, filter, query, list visibility,
  per-run selections, rail state, overlay identity (extensible for later
  tasks) and scroll offsets. Snapshot equality ignores scroll for dedupe.
- Add `push_history()`/`go_back()` entry points. Opening/closing a run,
  switching sections/tabs, and a scope change while a run is open push the
  view being left. Back pops exactly one entry and restores all captured view
  state and the board/run scroll offsets. Filter/search typing and scrolling do
  not push. Back is disabled exactly when the stack is empty.
- Add the title-bar Back button (after the app links, before search) and bind
  `Alt+←` in `src/app.rs`; add the key to the shortcut sheet. Closing an overlay
  later calls the same pop/consume seam.
- Add `tests/history_probe.rs` for the existing navigation (open run, tab,
  section, scope, scroll restore, disabled fresh Back, Alt←) and keep
  `shortcuts_probe`/`list_toggle` behavior working.

## Acceptance criteria

- [ ] The title bar has a Back button; it is disabled on a fresh board and
      enabled after a navigable change; Alt+← performs the same pop.
- [ ] Opening a run, switching Run tabs, changing sections and a scope change
      that leaves an open run each push one view; Back restores the exact
      prior section/run/tab/scope/filter/query/list visibility/selection.
- [ ] Board and run scroll restore with the snapshot; scrolling itself creates
      no history entry; consecutive duplicates collapse and the stack caps at
      40.
- [ ] The shortcut sheet lists Alt+←; existing Ctrl+\\, Ctrl+/ and close-run
      behavior remain available.
- [ ] No history or selection is written to disk; the pure `History` and
      `ViewState` models are used rather than second implementations.

## Verification

- [ ] `cargo test --locked -p warp-flow --test history_probe --test shortcuts_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/window.rs` — state fields, snapshot capture/apply, navigation hooks
- `src/ui/chrome.rs` — Back button placement
- `src/app.rs` — Alt+← binding
- `src/ui/shortcuts.rs` — shortcut row
- `tests/history_probe.rs` (new)

## Dependencies

- 02 — pure `ViewState` and `History` models.

## Estimated scope

Medium-large — 5 files, shared window integration plus probe.
