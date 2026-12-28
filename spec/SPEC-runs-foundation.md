# Spec: Runs foundation — V1

Status: implemented  
Depends on: none  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Provide the shared, testable contracts the Runs pages consume: the seven-lane
run model, lane counts and summaries, per-run view state, the Back history
model, shared task/document readers, and the RunTab/width/door contracts. This
module renders no page of its own; it removes the need for five feature modules
to reimplement the same rules.

Success: all consumers read one lane vocabulary, one selection model and one
reader; existing store tests are updated deliberately; new pure tests prove the
ordering, precedence, reset and history rules without GPUI.

## Current behavior

`src/store/model.rs` has six `Column`s and maps `Paused` into `Waiting`;
`Snapshot` and `RepoView` expose limited count helpers. `src/ui/window.rs` holds
scalar navigation state with no history. Diff loading is private to
`src/ui/screens/diff.rs`; folder loading is private to
`src/ui/screens/artifacts.rs`. Run tabs are Run / Task & diff / Artifacts /
Workflow. `src/door.rs` serialises the six-column value.

## New behavior

### Seven lanes and one vocabulary

- `Column` has seven values. **Board/flow order** is Triage, Ready, Running,
  Waiting on you, Blocked, Paused, Landed. **Summary order** is Waiting on you,
  Blocked, Running, Paused, Ready, Triage, Landed. Keep `Column::ALL` in board
  order and `Column::BOARD` as the attention-first summary order (or rename the
  latter clearly); every surface consumes these helpers, never a local array.
- `RunState::column(question_open)` keeps an open question first: any run with
  an open question is Waiting on you, including a paused record. Otherwise:
  Triage/Needs info/Unknown → Triage; Ready for agent/human → Ready; Running →
  Running; Waiting → Waiting; **Paused → Paused**; Blocked/Abandoned/Wontfix →
  Blocked; Done/Merged → Landed.
- `RunFilter::Need` stays Waiting or Blocked; Running/Landed unchanged. Paused is
  not "Needs you".
- `RepoView::state_counts` and a new `Snapshot::lane_counts` return counts in
  summary/board order as appropriate; summaries omit zero lanes. Title-bar and
  board helpers expose global counts independent of scope/filter/query.
- `Run::current_step_and_task()` derives the card line from the record: parse
  the first `step@NN` in `run.md`'s `running:` list; else the newest log row's
  step and task; else the raw step with no task. Do not parse `run.md` in a
  view.
- Add pure task helpers: `TaskRow.intent` from the task's `**What to build:**`
  paragraph (fallback: no intent); task progress from per-task lanes and run
  status — `planned` while a plan gate is open with no per-task work, `done`
  only when every applicable per-task step is done/skipped and at least one is
  done, otherwise running/waiting/failed/paused/not-started. No preview-only
  task states.
- The door's serialised run column gains the additive value `"paused"`.
  Existing values and schema version stay; document and probe the wire value.
- The scanned `Run` exposes the durable result-held marker as an additive
  field when the record carries one. The engine protocol for that marker is
  owned by `review-actions`; the store only reads it and never infers held
  state from prose or a repair sentence.

### View state

- A pure `ViewState` owned by the app holds per-run selections: selected step,
  selected task per step/run, selected file, selected document, Steps/Flow
  rail view, expanded step groups, expanded files/artifacts. Missing or removed
  selections fall back deterministically (current step, first task, first file
  or document); an invalid selection never panics.
- Session-global UI state: rail ratio (default 0.40 rail fraction, clamp
  0.25–0.60), rail collapsed (default false), and the selected Run tab. These
  persist across step/tab switches within a session and reset on app restart.
- A run switch resets that run's fresh selection only when no history snapshot
  restores it; opening a run starts at its Run tab and current step unless the
  history entry says otherwise. Nothing is written to disk.

### History model

- A pure in-memory history stack stores `ViewSnapshot` values: section, open
  screen/run, RunTab, scope, filter, query, list visibility, overlay identity
  (Open brief, review confirmation, picker, New run page), per-run view
  selections, rail view/ratio/collapse, and scroll offsets keyed by view.
- Consecutive identical snapshots (ignoring scroll) are deduplicated; the stack
  caps at 40 entries; `back()` pops the newest and returns it. History is never
  persisted or written into `.scratch/`.
- Navigation entry points push the view being left: opening/closing a run or
  screen, switching Run tab, selecting a step/task/file/document, opening a
  brief/review modal or New run page, and a scope change that leaves an open
  run. Filter changes and typing in search do not push; opening an overlay
  pushes once and closing it via X/Esc/scrim/Back consumes that entry. The title
  bar Back is disabled exactly when the stack is empty.
- Feature modules expose capture/restore hooks for their own view state and
  scroll handles; foundation owns the stack, snapshot fields and the Back
  action wiring contract.

### Shared readers

- `task_read` extracts the background loader from `diff.rs`: task file/body,
  `TaskDiff` against the recorded branch, per-file patch data, gates/last
  outcomes and conflicts, plus task intent. Read-only; no git writes. It is the
  one loader used by the Run step record and Changes.
- `document` extracts the issue-folder reader from `artifacts.rs`: list real
  markdown documents by kind, read their text, expose editable/lock state and
  preserve the engine-ownership permission guard. Documents and the Run brief
  read through it. Keep attachments and `workflow.toml` out of the document
  payload (the pinned flow is shown in the Flow rail; attachments are inputs).
- Both loaders run off the UI thread with stale-result protection, like the
  existing screens.

### Shared contracts

- `RunTab` is exactly Run, Changes, Documents. No History or top-level Workflow
  tab remains. Internal screen names may be cleaned up during the Plan phase;
  the user-visible labels and routing are fixed here.
- Add the Runs list default width (360 px; 432 elsewhere), keeping the existing
  drag-resizable width as an override when the person has set one and the
  1180 px auto-fold threshold as a shared constant.
- Add `warpui-kit-picker` at the pinned kits tag to the app dependencies for
  pickers. No other dependency is added by this module.

## Tech Stack

Pure Rust modules over `warp-flow-core` and the existing store; the shared
readers may use `warpui-kit-markdown`/`warpui-kit-diff` data types. No GPUI in
the pure model/history/view-state modules.

## Commands

- Build: `cargo build --locked`
- Model tests: `cargo test --locked -p warp-flow store::` and the unit tests in
  `src/ui/view_state.rs`, `src/ui/history.rs`, `src/ui/task_read.rs`,
  `src/ui/document.rs`
- Both suites: `cargo test --locked -p warp-flow` and
  `cargo test --locked -p warp-flow-core`
- Door probe: `cargo test --locked -p warp-flow --test door_probe`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Format: `cargo fmt --all --check`

## Project Structure

```
src/store/model.rs        seven columns, lane orders, counts, current step/task,
                          task intent/progress
src/store/scan.rs         wire the derived fields into the scanned Run
src/store/views.rs        pure per-task/step selectors used by readers and views
src/store.rs              updated store unit tests
src/ui/view_state.rs      new: per-run selection + global rail/tab state
src/ui/history.rs         new: snapshot stack, dedupe/cap/back
src/ui/task_read.rs       new: shared task/diff/gate/conflict loader
src/ui/document.rs        new: shared issue-folder document reader
src/ui/window.rs          contract types/fields and integration hooks only
src/door.rs               additive "paused" column serialisation
Cargo.toml / Cargo.lock   warpui-kit-picker dependency
```

Feature modules own their views; this module owns the contracts above and their
tests.

## Code Style

```rust
/// The seven lanes in board order. One order, one array.
pub const LANES: [Column; 7] = [
    Column::Triage, Column::Ready, Column::Running, Column::Waiting,
    Column::Blocked, Column::Paused, Column::Merged,
];

// A pure selector, not a view concern:
pub fn lane_counts(snapshot: &Snapshot) -> [usize; 7] {
    let mut counts = [0; 7];
    for run in snapshot.runs() {
        counts[run.column.index()] += 1;
    }
    counts
}
```

- Pure module docs (`//!`) state the contract and fallback rules.
- Use slices/iterators and small named helpers; no `unwrap` in view paths; user
  errors are sentences naming the fact and repair.
- Tests sit with the module and use realistic scanned `Run`/`Snapshot` fixtures,
  not UI fixtures. Store tests distinguish open-question precedence and Paused.

## Testing Strategy

- Store unit tests: seven-lane mapping for every `RunState`, open-question
  precedence, abandoned/wontfix → Blocked, three orderings, count queries,
  current step/task parsing, task intent/progress, door wire value.
- View-state tests: default/clamp/fallback, reset on run switch, persistence
  across step/tab switch, no disk writes.
- History tests: push/dedupe/cap/back order, empty back disabled, snapshot
  equality ignoring scroll, overlay close consumes one entry, scroll offsets.
- Reader tests: real scratch git repo + issue folder — diff against recorded
  branch, gates/conflicts, task intent, document ordering/editability, stale
  read guard. Existing private-screen tests move or are replaced with proof the
  new reader returns the same data.
- Update `tests/door_probe.rs` and existing store tests; no UI redesign is
  tested here. Both packages must pass.

## Boundaries

- Always: one lane vocabulary for board, list, counts and door; engine-owned
  files stay read-only through the readers; view/history state is memory-only;
  handle missing folders/selections without panicking.
- Ask first: any wire-protocol change beyond additive `"paused"`; any persisted
  setting; any dependency other than `warpui-kit-picker`.
- Never: read `run.md` or task files directly from a view; infer a task branch;
  mutate a run from a pure helper; write history/selection to `.scratch` or a
  database; treat an open question as non-Waiting.

## Success Criteria

1. Every `RunState` maps to the approved column and the open-question rule holds
   for paused, blocked and running records.
2. Board, summary and title-bar orderings come from one set of helpers; unit
   tests pin all three orders and zero-lane omission in summaries.
3. A `Run` exposes current step/task and task intent/progress without any view
   reading the record or task file.
4. `ViewState` and `History` are pure, unit-tested and never write to disk.
5. `task_read` and `document` return the same real data the existing screens
   read, through one shared API with stale-read protection.
6. Door serialisation emits `"paused"` for a paused, question-free run; other
   wire values are unchanged.

## Out of Scope (Deferred)

- Rendering the board, title bar, Run pages or Documents (owned by feature
  modules).
- Persisting selections/history across restart.
- New question kinds or engine state semantics (review actions are a separate
  module).
- A generic plugin/protocol framework for readers or history.

## Open Questions

None. The Paused precedence and abandoned/wontfix placement follow the approved
capability map.
