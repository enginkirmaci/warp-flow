# 20: Selected-step record

**Status:** needs-triage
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

- [ ] The selected step record shows its real header/task selector and all
      applicable sections scoped to the selected task; another task's files or
      logs never appear.
- [ ] Inline file diffs and artifact/session readers expand by content and use
      the shared readers and family renderers; missing data is omitted or
      explained.
- [ ] Outcomes, verdicts, gate results, attempts, durations and logs come from
      real records/front matter only; no fixture narrative or fixed 14-step copy.
- [ ] Task/file selection pushes history and survives restoration; old global
      cards are removed; custom step ids render generically.
- [ ] Record/workspace probes and updated `run_probe` pass; no old drawer/modal
      path remains for Run records.

## Verification

- [ ] `cargo test --locked -p warp-flow --test run_probe`
- [ ] `cargo test --locked -p warp-flow --test run_record_probe` (new)
- [ ] `cargo test --locked -p warp-flow --test run_workspace_probe`
- [ ] `cargo build --locked`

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
