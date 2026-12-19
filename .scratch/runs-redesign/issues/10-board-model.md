# 10: Board model

**Status:** resolved
**Category:** enhancement
**Blocked by:** 01
**Source:** [`SPEC-runs-shell.md`](../../../spec/SPEC-runs-shell.md)

## What to build

Create the pure board model that the Runs list/board renders from:

- In `src/ui/board_model.rs`, compute board rows from a `Snapshot`, selected
  scope, `RunFilter` and query. Rows exist only for repositories with at least
  one visible card; cells are the seven columns in workflow order; cards are
  stably ordered within a cell; repo labels carry matching count, total when
  filtered and latest age.
- Compute the board/header summary and visible count (summary order, non-zero
  lanes), contextual empty reason (search, filter, no runs), card meta from
  `Run::current_step_and_task` and honest state text; use real run/repo data
  only.
- Match query against title, id, repository name, lane/state word, current
  step and task (the Repository filter is exact path selection).
- Add pure unit tests for seven columns, row filtering, scope/filter/query
  combinations, counts/summary order, empty reasons and card meta.
- Declare the module in `src/ui/mod.rs`. No GPUI code in the model.

## Acceptance criteria

- [x] Rows exist only for repositories with matching cards; every card appears
      exactly once in its lane; cells follow workflow order.
- [x] Scope, filter and query narrow cards/rows/header summary as specified;
      list summaries remain unfiltered and computed elsewhere from the same
      helper if needed.
- [x] Empty reasons distinguish search, filter and no-runs cases; card meta
      uses the store current-step/task helper with no fixture text.
- [x] Unit tests cover orders, counts, row omission, stable ordering and all
      visible-state combinations.

## Verification

- [x] `cargo test --locked -p warp-flow --lib ui::board_model`
- [x] `cargo test --locked -p warp-flow --lib store::`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/board_model.rs` (new)
- `src/ui/mod.rs` — module declaration

## Dependencies

- 01 — seven-lane `Run`/`Column` helpers and task progress.

## Estimated scope

Small — 2 files, pure model and unit tests.

## Comments

- 2026-12-19: added the pure `src/ui/board_model.rs` model and declared it in
  `src/ui/mod.rs`. `board`/`board_rows` compute rows only for repositories with
  visible cards, seven workflow-ordered cells with snapshot-ordered cards,
  `matching` counts, `total` when a filter or query narrows the row, and the
  repository's latest age; the header summary and visible count use the visible
  cards in summary order with zero lanes omitted. Empty reasons are exact and
  ordered scope-empty, then filter, then search. `card_meta` uses
  `Run::current_step_and_task` with the run's state-word fallback; query
  matching covers title, id, repository name, lane/state words and the current
  step/task; scope is exact path equality. 11 pure unit tests cover orders,
  counts, row omission, ordering, scope/filter/query combinations, summary,
  empty reasons and card meta. Verified:
  `cargo test --locked -p warp-flow --lib ui::board_model` (11 passed),
  `cargo test --locked -p warp-flow --lib store::` (41 passed),
  `cargo build --locked`, `cargo fmt --all --check`, and
  `cargo clippy --locked -p warp-flow --all-targets -- -D warnings`. Only the
  model, its module declaration and this ticket changed.
