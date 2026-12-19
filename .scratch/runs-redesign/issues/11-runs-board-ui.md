# 11: Runs board UI

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 09, 10
**Source:** [`SPEC-runs-shell.md`](../../../spec/SPEC-runs-shell.md)

## What to build

Replace the flat Runs list and scope dropdown with the design's repository
scope list and swimlane board:

- `src/ui/board.rs`: the seven-column, repository-row board rendered from
  `board_model`; sticky repository column; horizontal scrolling with the header
  row; rows hugging content; 226 px minimum lanes and 210 px cards (160 px
  repository column); no vertical cell rules, no header band, no card outline;
  attention edges for Waiting/Blocked, running line and reduced-motion behavior.
  Cards open their run; repository name opens Repos; star toggles favorites.
- `src/ui/runs.rs`: the Runs list pane — header with Runs, Refresh, New run and
  the real "N runs across M repositories" line; All Repos plus Favorites and
  Repositories bands with stars, ages and icon+word state counts; clicking a
  repository narrows the board and names it; no work is still listed with an
  empty state. The board header shows scope title, visible summary/count and
  filter menu; contextual empty messages; query comes from the window's query
  field (empty until Task 14).
- Preserve keyboard cursor navigation over cards, focus activation, scroll
  reveal and accessible names/roles. Push history for opening a run, changing
  scope while a run is open, and repository navigation as Task 09 defines.
- `src/ui/window.rs`: adapt list/cursor/reveal helpers and probe accessors to
  the board model; remove the obsolete scope menu wiring from this path.
- Rewrite `tests/board_probe.rs` and `tests/board_reveal_probe.rs` for the
  repository-row board and new selectors; keep real-run/filter/scope proofs.

## Acceptance criteria

- [ ] The Runs pane shows the real repository scope list (including a
      no-runs repo) and the board shows only repositories with matching cards
      as rows over the seven ordered lanes.
- [ ] Scope, filter and empty states behave as the board model specifies;
      card/repo/star/Refresh/New run actions work; no fixture data appears.
- [ ] Board layout, sticky repository headers, horizontal scroll, card widths
      and attention/running cues match the design; reduced motion is honored.
- [ ] Cards and repository rows are keyboard reachable; opening a run keeps
      the list and pushes history; a repo name opens Repos.
- [ ] Board/reveal probes pass; existing `repo_refresh_probe` and `actions_probe`
      are updated where selectors changed; no unrelated regressions.

## Verification

- [ ] `cargo test --locked -p warp-flow --test board_probe --test board_reveal_probe`
- [ ] `cargo test --locked -p warp-flow --test repo_refresh_probe --test actions_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/board.rs` (new)
- `src/ui/runs.rs`
- `src/ui/window.rs`
- `tests/board_probe.rs`
- `tests/board_reveal_probe.rs`

## Dependencies

- 09 — history/back wiring and query field.
- 10 — pure board model.

## Estimated scope

Medium-large — 5 files, board/list rewrite and probes.
