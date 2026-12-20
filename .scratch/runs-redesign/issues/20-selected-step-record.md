# 20: Selected-step record

**Status:** resolved
**Category:** enhancement
**Blocked by:** 03, 18, 19
**Source:** [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md)

## What to build

Give the selected step/task its complete real record and retire the temporary
global record cards:

- `src/ui/run_record.rs` (new) + `src/ui/run.rs`: header with step id, real kind,
  per-task flag, pinned revision, duration when real; task selector for
  per-task steps with >1 task, showing the selected task's title and intent.
  Selecting a task scopes every section and pushes history.
- Sections, only when real data exists and in the design's order:
  **What happened** (real state/outcome/repair summary), **Primary document**
  (real declared/existing artifact, review verdict only from front matter,
  unframed), **Gate** (pinned command, real per-task results/lanes and failures),
  **Changed files** (shared `task_read`; selected task only; expandable inline
  unified diff with old/new lines and hunks), **Artifacts** (other real docs/
  sessions expandable inline with an Open in Documents action), **Attempts**
  (scoped attempts/repairs, real budget), **Log** (scoped durable/live lines
  where the record gives scope). Empty sections are omitted; missing files get
  a one-line explanation; expansions grow by content.
- Task/file/artifact expansion state lives in `ViewState`; history push for
  task/file selection. Use `warpui-kit-markdown`/`warpui-kit-diff` and the
  shared readers; no old step drawer/preview modal and no direct file/git read.
- Remove the temporary global Tasks/Attempts/Log/Sessions cards from the Run
  tab; keep the existing question card from Task 19. Test with real scratch
  issue folders, a multi-task run and a custom workflow step id; add a
  record-focused probe and update `run_probe`.

## Acceptance criteria

- [x] The selected step record shows its real header/task selector and all
      applicable sections scoped to the selected task; another task's files or
      logs never appear.
- [x] Inline file diffs and artifact/session readers expand by content and use
      the shared readers and family renderers; missing data is omitted or
      explained.
- [x] Outcomes, verdicts, gate results, attempts, durations and logs come from
      real records/front matter only; no fixture narrative or fixed 14-step copy.
- [x] Task/file selection pushes history and survives restoration; old global
      cards are removed; custom step ids render generically.
- [x] Record/workspace probes and updated `run_probe` pass; no old drawer/modal
      path remains for Run records.

## Verification

- [x] `cargo test --locked -p warp-flow --test run_probe`
- [x] `cargo test --locked -p warp-flow --test run_record_probe` (new)
- [x] `cargo test --locked -p warp-flow --test run_workspace_probe`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/run_record.rs` (new)
- `src/ui/run.rs`
- `src/ui/window.rs` — view-state/history additions if needed
- `tests/run_probe.rs`
- `tests/run_record_probe.rs` (new)

## Dependencies

- 03 — shared task/document readers.
- 18 — workspace frame and selection state.
- 19 — persistent waiting card shares `run.rs`; serialize before this record.

## Estimated scope

Large-ish — 5 files, record rendering/data scoping + probes.

## Comments

- 2026-12-20: replaced the temporary selected-step band and the global Tasks,
  Attempts, Log and Sessions cards on the Run tab with the complete selected
  step/task record in `src/ui/run_record.rs` (wired from `src/ui/run.rs`). The
  header carries the real step id, kind, per-task flag, pinned revision and a
  duration only from real timestamps; a per-task step with more than one task
  renders a real task selector showing the selected task's title and intent.
  Selecting a task scopes every section and pushes history through
  `select_run_record_task`; file expansion toggles through
  `toggle_run_record_file` and pushes history too, with both selections
  surviving Back through `ViewState`. Sections render only for real data, in
  the design's order: What happened (scoped state/outcome, latest attempt and
  scoped repair/session/failed-row line, current task), Primary document
  (declared `produces` with the engine's per-task `-NN` variant, real
  `plan.md`/upstream/question artifacts for question steps, front-matter-only
  verdict, unframed markdown via `warpui-kit-markdown`, one-line fallback for
  a missing declared artifact), Gate (pinned command from the graph/shared
  gate read, scoped per-task result, attempt fact and real failure), Changed
  files (selected task only via `task_read`; inline unified diff parsed by
  `warpui-kit-diff` with hunk headers and old/new numbers, no height cap),
  Artifacts (other scoped documents/sessions/repairs/task file expanding inline
  through the shared markdown renderer, with Open in Documents), Attempts
  (scoped real attempts/repairs, budget only when recorded, duration only when
  a session backs it) and Log (scoped durable `run.md` rows plus live host
  lines only when their `step`/`step/NN` prefix matches the selected step/task;
  run-global lines are not attributed to a step). All reads use
  `document::read_folder`/`task_read::read_task` off the UI thread with a
  stale-read token; no view reads files or git directly.
  `window.rs` adds only the record state slot on `RunScreenState`, the two
  selection/history methods, `DocSlot::shows`, and removes the now-unused
  engine-log scroll field and `attempt_word`; `task_read.rs` removes the
  dead-code expectations on `body`/`file`/`intent`/`gates` now consumed by the
  record. Updated `run_probe` (session/task-selector cases), the waiting-card
  and workspace probe expectations, the brief probes' artifact/session
  selector, actions_probe's scoped live-log lines, documents_probe's session
  hand-off, and history_probe's tall-run fixture (the selected-step record
  replaced the global 40-attempt card as the tall content). Added
  `tests/run_record_probe.rs` (7 scenarios over real scratch git repositories:
  header/task selector/history and section order, primary documents/verdicts/
  missing fallback, inline unified diff with task scoping and file-selection
  history, artifact/session expansion and Open in Documents, gate/attempts/log
  with real budget and task scoping, custom step ids with empty sections
  omitted and old cards gone, and scoped live-log lines). Verification
  (run with a task-local `CARGO_TARGET_DIR` reflinked from the shared cache
  because the shared target concurrently held another worktree's test
  binaries): `cargo test --locked -p warp-flow --test run_record_probe` (7),
  `--test run_probe` (14), `--test run_workspace_probe` (14),
  `cargo test --locked -p warp-flow` (all probes green),
  `cargo test --locked -p warp-flow-core` (323 + probes green),
  `cargo build --locked`, `cargo fmt --all --check` and
  `cargo clippy --locked --all-targets -- -D warnings` pass (only the
  pre-existing path-override manifest warnings from the local kits override).
