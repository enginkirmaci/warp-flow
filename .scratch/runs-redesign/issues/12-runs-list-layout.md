# 12: Runs list layout and auto-fold

**Status:** needs-triage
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

- [ ] Default list width is 360 px on Runs and 432 px elsewhere unless a saved
      manual width exists; dragging persists as before.
- [ ] At window width < 1180 px the list is hidden effectively, the setting is
      preserved, and widening restores it; the board keeps ≥226 px lanes and
      horizontal scroll.
- [ ] At 1500 px the list is 360 px and four lanes are visible; wider windows
      grow lanes and remove horizontal overflow.
- [ ] Probe tests cover the threshold, restored preference and no unintended
      section changes.

## Verification

- [ ] `cargo test --locked -p warp-flow --test list_layout_probe`
- [ ] `cargo test --locked -p warp-flow --test board_probe --test board_reveal_probe`
- [ ] `cargo build --locked`
- [ ] Visual check at 1500×960 and below 1180 px

## Where it lives

- `src/ui/window.rs` — effective width/visibility and preference handling
- `src/theme.rs` — width/threshold constants
- `tests/list_layout_probe.rs` (new)

## Dependencies

- 11 — new Runs list and board selectors.

## Estimated scope

Small — 3 files, layout constants + window logic + probe.
