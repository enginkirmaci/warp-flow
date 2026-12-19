# 11: Runs board UI

**Status:** resolved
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

- [x] The Runs pane shows the real repository scope list (including a
      no-runs repo) and the board shows only repositories with matching cards
      as rows over the seven ordered lanes.
- [x] Scope, filter and empty states behave as the board model specifies;
      card/repo/star/Refresh/New run actions work; no fixture data appears.
- [x] Board layout, sticky repository headers, horizontal scroll, card widths
      and attention/running cues match the design; reduced motion is honored.
- [x] Cards and repository rows are keyboard reachable; opening a run keeps
      the list and pushes history; a repo name opens Repos.
- [x] Board/reveal probes pass; existing `repo_refresh_probe` and `actions_probe`
      are updated where selectors changed; no unrelated regressions.

## Verification

- [x] `cargo test --locked -p warp-flow --test board_probe --test board_reveal_probe`
- [x] `cargo test --locked -p warp-flow --test repo_refresh_probe --test actions_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: replaced the flat Runs list and scope menu with the repository
  scope list and the seven-lane board. New `src/ui/board.rs` renders the board
  from `board_model` (`board`): seven workflow-ordered lanes, one row per
  repository with visible cards, a 160 px sticky repository column that is
  translated against the horizontal offset, 226 px minimum lanes with 210 px
  cards, rows that hug their tallest cell, and a single two-axis scroller that
  scrolls the lane header row with the cells. The board header carries the
  scope title ("All Repos" or the repository name), the visible summary in
  summary order, the visible run count and the filter menu (All runs / Needs
  you / Running / Landed plus Clear filters while a filter is active); the menu
  opens as a deferred popover above the scroller. The contextual empty reasons
  come from `EmptyReason::message()` above seven empty lane headers with no
  fabricated row. Cards open their run, the repository name opens Repos (with a
  history push and a Back that restores the exact prior scope), and the star
  toggles the persisted favorites setting. Waiting on you and Blocked cards
  take the changes/danger inset edge; Running cards carry the kit progress line
  and driven cards keep their named "Running" status span and spinner; the kit
  motion respects reduced motion. The board keeps a row-major keyboard cursor
  that skips empty cells (arrows, Home/End, PageUp/PageDown, Enter to open) and
  reveals the cursor's card on both axes clear of the sticky column; `C` still
  copies the cursor's run id. `src/ui/runs.rs` is now the Runs list pane: the
  header with Runs/Refresh/New run and the real "N runs across M repositories"
  line, the All Repos row with unfiltered totals and attention-first state
  words, and Favorites/Repositories bands with stars, ages, icon+word state
  counts, "No runs yet" for empty repositories and the scan note for a
  repository that does not open. The list owns a keyboard cursor over All
  Repos and the repository rows (Enter selects the scope); summaries stay
  unfiltered under scope/filter/query. `src/ui/window.rs` adapts
  `visible_keys` and reconciliation to the board model, routes the keyboard
  focus through the Run tabs (Run body, detail wrapper for the other tabs, the
  board when no run is open), removes the obsolete scope-menu and run-menu
  state, anchors the filter popover, and keeps Task 09's history semantics
  (open run, tab, section, scope change while a run is open, repository
  navigation). `src/ui/mod.rs` declares the new module. Rewrote
  `tests/board_probe.rs` (15 tests: seven ordered lanes/counts/rows, scope,
  real list with favorites/ages/states/notes, filter/query/contextual empty
  states and Clear filters, card open + list retained + history, 2D cursor
  skipping empty cells, 226/210/160 layout + sticky column + scrolling header,
  wide-window growth, content-hugging rows, attention/running cues and reduced
  motion, repository name opens Repos and Back, Refresh/New run, list keyboard
  selection, unconfigured empty state, remembered list width) and
  `tests/board_reveal_probe.rs` (cursor reveal on both axes, sticky repository
  cell, open run keeps the Runs list, Alt+← restores the scroll offset).
  Existing probes updated for the layout change: `history_probe` uses the new
  scope-row selector and re-issues the same open through the window seam when
  the board is covered by the run; `screens_probe`/`run_probe` assert the Runs
  list is retained beside the open run and that the board is the detail pane;
  `actions_probe` opens wide enough to see the Paused lane (a paused run is now
  its own lane beyond the 1500 px fold); `repo_refresh_probe` closes the run a
  trip through Repos carried over before reading the board. Verification in
  the isolated worktree: `cargo test --locked -p warp-flow --test board_probe
  --test board_reveal_probe` (15 + 1 passed), `cargo test --locked -p warp-flow
  --test repo_refresh_probe --test actions_probe` (3 + 9 passed),
  `cargo test --locked -p warp-flow` (all suites passed, including 200 lib
  tests and the probes), `cargo build --locked`, `cargo test --locked -p
  warp-flow-core` (engine suites passed), `cargo fmt --all --check`, and
  `cargo clippy --locked --all-targets -- -D warnings` (only the pre-existing
  unused `warpui-kit-picker` manifest warning). Note: the build used a
  task-local `CARGO_TARGET_DIR` copied from the shared cache, because the
  shared target directory is written concurrently by other task worktrees and
  another worktree's `warp-flow-core` artifact (with an extra
  `restart_from_code` field) collided with this branch's code.

- 2026-12-19 integration: after merging Tasks 13 and 18, `run_workspace_probe`
  was adapted to walk the board cursor to off-screen right-hand lanes before
  Enter (the board replaces the detail pane when no run is open), and
  `status_probe` now uses the new `flow-runs-repo-*` scope row instead of the
  retired scope menu. `cargo test --locked -p warp-flow` passes on the merged
  tree.
