# 14: Title-bar search (Ctrl K)

**Status:** needs-triage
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

- [ ] Ctrl+K focuses the field; typing filters Runs cards/header while the
      repository list keeps all repos, and filters the Repos list on Repos.
- [ ] Clearing restores matches; the exact empty messages are shown; no
      Settings/About search behavior is added.
- [ ] Search doesn't create history entries; Back restores query/results; the
      shortcut sheet lists Ctrl K.
- [ ] Accessible name, placeholder and keyboard focus work; no network or
      fixture data is involved.

## Verification

- [ ] `cargo test --locked -p warp-flow --test search_probe --test history_probe`
- [ ] `cargo test --locked -p warp-flow --test shortcuts_probe --test board_probe`
- [ ] `cargo build --locked`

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
