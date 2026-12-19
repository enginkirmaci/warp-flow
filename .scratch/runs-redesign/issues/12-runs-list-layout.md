# 12: Runs list layout and auto-fold

**Status:** resolved
**Category:** enhancement
**Blocked by:** 11
**Source:** [`SPEC-runs-shell.md`](../../../spec/SPEC-runs-shell.md)

## What to build

Implement the Runs list width and responsive behavior:

- Add shared constants for the Runs list width (360 px) and the 1180 px
  auto-fold threshold (in `src/theme.rs` or the existing layout module).
- Effective list width defaults to 360 px in Runs and 432 px elsewhere; an
  existing manual drag width still persists and overrides the default, and the
  existing resizer remains available.
- Below 1180 px the Runs list is effectively hidden regardless of the toggle
  preference, without destroying the stored width/preference. The board still
  shows all seven lanes and scrolls horizontally; when the window widens past
  the threshold the chosen visibility/width returns.
- Add `tests/list_layout_probe.rs` for default widths, drag override persistence,
  auto-fold at/above the threshold, and board still rendering all seven lanes
  in narrow windows. Include the 1500 px visual check that four lanes are
  visible (Triage through Waiting on you) with the 360 px list.

## Acceptance criteria

- [x] Default list width is 360 px on Runs and 432 px elsewhere unless a saved
      manual width exists; dragging persists as before.
- [x] At window width < 1180 px the list is hidden effectively, the setting is
      preserved, and widening restores it; the board keeps ≥226 px lanes and
      horizontal scroll.
- [x] At 1500 px the list is 360 px and four lanes are visible; wider windows
      grow lanes and remove horizontal overflow.
- [x] Probe tests cover the threshold, restored preference and no unintended
      section changes.

## Verification

- [x] `cargo test --locked -p warp-flow --test list_layout_probe`
- [x] `cargo test --locked -p warp-flow --test board_probe --test board_reveal_probe`
- [x] `cargo build --locked`
- [x] Visual check at 1500×960 and below 1180 px

## Where it lives

- `src/ui/window.rs` — effective width/visibility and preference handling
- `src/theme.rs` — width/threshold constants
- `tests/list_layout_probe.rs` (new)

## Dependencies

- 11 — new Runs list and board selectors.

## Estimated scope

Small — 3 files, layout constants + window logic + probe.

## Comments

### 2026-12-19 — resolved

Added `theme::RUNS_LIST_WIDTH` (360 px) and `theme::AUTO_FOLD_WIDTH` (the
shell's 1180 px compact threshold) beside the existing 432 px `LIST_WIDTH`.

- `src/ui/window.rs`: the live list width now follows the section default (360
  on Runs, 432 elsewhere) unless `Settings::list_width` holds a manual drag
  override; the render pass refreshes `list_width` before the panes read it, so
  the Runs list, the Repos/Settings lists, the About list and the run detail
  all agree and section switches never write a default as a manual width.
- Below 1180 px the Runs scope list is effectively hidden through
  `list_effectively_hidden`: `list_hidden` and `list_width` stay untouched, so
  widening restores the person's visibility preference and saved width. The
  auto-fold belongs to the Runs scope list alone (Repos/Settings keep their
  list and toggle), and the empty-repositories stand-in stays available.
- The resizer still sets the live width while dragging. A transparent drag
  overlay now owns the pointer move/release so releasing over the occluding
  resize bar reaches the window and commits the width to settings instead of
  leaving the drag stuck and unsaved.
- `tests/list_layout_probe.rs` covers the shared constants, 360/432 defaults
  across sections without writing settings, drag persistence and override in
  both directions, the 1179/1180 threshold and restored width/preference, the
  1500×960 four-lane check (Triage through Waiting on you) with 226 px lanes /
  210 px cards / 160 px repository column, wide-window lane growth without
  overflow, and the narrow board keeping all seven lanes and horizontal scroll.
- `tests/board_reveal_probe.rs`: its 900×700 reveal scenario now expects the
  Runs scope list to be effectively hidden below the auto-fold threshold while
  still proving the run opens and Back restores the board and scroll offset.

Verification: `cargo test --locked -p warp-flow --test list_layout_probe` (6
passed), `cargo test --locked -p warp-flow --test board_probe --test
board_reveal_probe` (15 + 1 passed), `cargo test --locked -p warp-flow` (full
app suite passed), `cargo test --locked -p warp-flow-core` (passed), `cargo
build --locked`, `cargo fmt --all --check`, and `cargo clippy --locked
--all-targets -- -D warnings` (only the pre-existing unused-dependency manifest
warning for `warpui-kit-picker`). The 1500×960 and narrow-window checks are the
geometry assertions in `list_layout_probe`; no separate manual screenshot pass
was run in this worktree.
