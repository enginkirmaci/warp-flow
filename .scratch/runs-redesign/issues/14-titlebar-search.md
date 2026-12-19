# 14: Title-bar search (Ctrl K)

**Status:** resolved
**Category:** enhancement
**Blocked by:** 09, 11, 13
**Source:** [`SPEC-runs-shell.md`](../../../spec/SPEC-runs-shell.md)

## What to build

Add the global, section-aware title-bar search:

- Put the search field in the title bar with the kit field/input, using
  "Search runs, repos, gates…" on Runs and "Search repositories…" on Repos.
  Bind Ctrl/Cmd-K to focus/select it; add the shortcut sheet row. On
  Settings/About the field is not active (deferred) and no Settings search is
  added.
- On Runs, typing updates the `query` field already consumed by the board
  model; cards/header summary/counts filter, the repository list stays complete
  and empty messages follow Task 10. On Repos, filter the existing repository
  list by name/path using the shared matcher (`src/ui/search.rs`); keep its
  existing empty message. Clearing restores all matches.
- Typing, clearing and focusing never push history; Back restores the query and
  filtered view via Task 09's snapshot. Expose the field's accessible name and
  debug selector.
- Add `tests/search_probe.rs` for Ctrl-K focus, Runs filtering (card + header +
  list unchanged), Repos filtering, empty messages, clear, history
  non-push/restore, and Settings/About inactivity.

## Acceptance criteria

- [x] Ctrl+K focuses the field; typing filters Runs cards/header while the
      repository list keeps all repos, and filters the Repos list on Repos.
- [x] Clearing restores matches; the exact empty messages are shown; no
      Settings/About search behavior is added.
- [x] Search doesn't create history entries; Back restores query/results; the
      shortcut sheet lists Ctrl K.
- [x] Accessible name, placeholder and keyboard focus work; no network or
      fixture data is involved.

## Verification

- [x] `cargo test --locked -p warp-flow --test search_probe --test history_probe`
- [x] `cargo test --locked -p warp-flow --test shortcuts_probe --test board_probe`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/chrome.rs` — search field/composition
- `src/ui/search.rs` (new) — matching helpers
- `src/ui/window.rs` — query/focus state, history snapshot
- `src/ui/repos.rs` — Repos list filtering
- `src/app.rs` — Ctrl-K binding
- `src/ui/shortcuts.rs` — shortcut row
- `tests/search_probe.rs` (new)

## Dependencies

- 09 — query field and Back/history wiring.
- 11 — board consumes the query.
- 13 — title-bar composition.

## Estimated scope

Medium-large — 7 files, title-bar control + two list integrations + probe.

## Comments

### 2026-12-19 — resolved

Added the section-aware title-bar search:

- `src/ui/chrome.rs`: the kit field (`field::boxed` at `field::title_height`,
  `field::input`, search glyph and `Ctrl K` chip) sits between the title bar's
  two flexible columns. Placeholder and accessible name are
  "Search runs, repos, gates…" on Runs and "Search repositories…" on Repos;
  the box id is the `flow-search` debug selector. Settings/About render no
  field and expose no search.
- `src/ui/search.rs` (new): the pure, case-insensitive all-terms matcher and
  the repository name/path matcher, with unit tests for empty, multi-term and
  path matching. `src/ui/repos.rs` filters Favorites/Repositories rows through
  it; the existing unconfigured empty state is unchanged and clearing restores
  every row.
- `src/ui/window.rs`: one `InputState` (`search_field`, `search_focus`) whose
  `Change` events write the existing `query` through `set_query` as view state
  only; `FocusSearch` action focuses and selects it; Back's `apply_view` syncs
  the field text and placeholder from the restored snapshot. `open_screen` /
  `open_run` keep the placeholder on the active section. The Repos detail
  wrapper now tracks `board_focus` so the window's key actions still dispatch
  while Repos is shown. Probe accessor: `search_field_for_probe`.
- `src/app.rs`: `Ctrl+K` and `Cmd+K` bind `FocusSearch`. `src/ui/shortcuts.rs`:
  the Window group lists `Ctrl+K` / "Focus the title-bar search".
- `tests/search_probe.rs` (new): 7 tests cover Ctrl+K focus/select/replace,
  click focus, Runs card/header/count/row filtering with the complete Runs
  repository list, Task 10's three exact empty messages, Repos name/path
  filtering, clear-and-restore, the existing unconfigured Repos empty message,
  history non-push and Back field/query/filtered-view restore, Settings/About
  inactivity and the shortcut row. No fixture run data is rendered.

Verification: `cargo test --locked -p warp-flow --test search_probe --test
history_probe` (7 + 7 passed), `cargo test --locked -p warp-flow --test
shortcuts_probe --test board_probe` (1 + 15 passed), `cargo test --locked -p
warp-flow` (all green, 204 unit tests plus every probe), `cargo test --locked
-p warp-flow-core` (all green), `cargo build --locked`, `cargo fmt --all
--check`, `cargo clippy --locked --all-targets -- -D warnings` (clean; only
the pre-existing unused `warpui-kit-picker` manifest warning). A task-local
`CARGO_TARGET_DIR` was used because concurrent worktrees share the suite
target and produced a stale `warp-flow-core` artifact (a missing
`restore_last_good` field) unrelated to this change.
