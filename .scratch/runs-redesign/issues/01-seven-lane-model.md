# 01: Seven-lane run model and store contracts

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** None
**Source:** [`SPEC.md`](../../../SPEC.md), [`SPEC-runs-foundation.md`](../../../spec/SPEC-runs-foundation.md)

## What to build

Implement the shared seven-lane vocabulary and the small pure contracts every
Runs page consumes:

- Add `Column::Paused` and the approved orders: board/workflow order (Triage,
  Ready, Running, Waiting, Blocked, Paused, Landed) and attention-first summary
  order (Waiting, Blocked, Running, Paused, Ready, Triage, Landed). Keep open
  questions winning: any run with an open question is Waiting on you; otherwise
  `Paused` maps to Paused, `Abandoned`/`Wontfix` stay Blocked and Done/Merged
  are Landed.
- Add/replace pure count helpers (`Snapshot::lane_counts`, `RepoView::state_counts`)
  so title bar, board header and repository summaries share one vocabulary.
- Add `Run::current_step_and_task()` reading `run.md`'s `running:` names (first
  `step@NN`), else the newest log row, else the step with no task.
- Add `TaskRow.intent` from the task's `**What to build:**` paragraph and a
  pure task-progress selector (planned at a plan gate, done only when every
  applicable per-task step is done/skipped, otherwise running/waiting/failed/
  paused/not-started).
- Read the engine's durable held-result marker from `run.md` front matter
  (`held_result: true` — the Plan's D1 contract; Task 08 writes it). The store
  only parses it; it never infers held from prose.
- Serialise the additive door column value `"paused"` for a paused,
  question-free run and probe it.
- Update the existing exhaustive `Column` arms in the current UI (Paused hue/
  icon and repository state rank) so the tree compiles; do not redesign the
  board here.
- Update store tests for seven lanes, precedence, counts, current step/task,
  intent/progress, held marker and the door wire value.

## Acceptance criteria

- [ ] `Column` has seven values in the approved board and summary orders; all
      UI matches are exhaustive with the Paused arms added.
- [ ] `RunState::column(question_open)` treats an open question as Waiting for
      every status; otherwise Paused is its own column; abandoned/wontfix stay
      Blocked and landed statuses are Landed.
- [ ] `Run::current_step_and_task()` yields the current step and task from the
      first `running:` pair or the newest log row; raw step text stays usable.
- [ ] Task intent comes from `**What to build:**` and task progress never
      shows done before the applicable per-task lanes are done/skipped.
- [ ] `Run` exposes a durable `held_result` flag parsed from `run.md`; no
      prose inference exists.
- [ ] A paused, question-free run serialises `"paused"` on the door; existing
      values and schema version are unchanged.
- [ ] The app compiles and the updated store + door tests pass.

## Verification

- [ ] `cargo test --locked -p warp-flow --lib store::`
- [ ] `cargo test --locked -p warp-flow --test door_probe`
- [ ] `cargo test --locked -p warp-flow` and `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

## Where it lives

- `src/store/model.rs` — `Column`, orders, counts, `Run` helpers, held flag
- `src/store/scan.rs` — task intent and held marker wiring
- `src/store.rs` — store unit tests
- `src/ui/runs.rs` — Paused hue/icon arms for the current list
- `src/ui/repos.rs` — repository state rank arm
- `tests/door_probe.rs` — additive wire value proof

## Dependencies

None.

## Estimated scope

Medium-large — 6 files, mostly mechanical exhaustive arms plus pure logic/tests.
