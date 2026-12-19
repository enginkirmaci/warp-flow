# 18: Run workspace frame, state focus and Steps rail

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 09
**Source:** [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md)

## What to build

Replace the Run tab's stacked matrix with the design's two-column workspace
frame, keeping the run answerable throughout:

- `src/ui/run.rs`: a main column plus sticky Steps rail with the 60/40 default
  split. The rail fraction clamps to 25–60%, can be dragged and resized with
  Left/Right/Home/End on the focused separator, exposes ARIA separator values,
  collapses to a 56 px mini rail, and keeps its ratio/collapse state from the
  session `ViewState`. The rail fills the detail height and never overlaps.
- State focus uses the real record: Triage/Ready/Start, Running step/task and
  graph-derived next, Blocked failure/repair and Retry, Paused where/Resume,
  Landed with only real landing facts. Use the existing action plan/Host
  actions; no fixture narratives/attempt numbers/commit SHAs. For now keep the
  existing question card and the existing Tasks/Attempts/Log/Sessions cards
  reachable inside the left column so waiting/answer flows remain functional
  until Tasks 19/20 replace them.
- `src/ui/run_rail.rs` (new): Steps rail for the run's pinned workflow. Derive
  Plan/Build/Verify/Merge/Close groups from graph kinds/dependencies/merge
  references (one fallback group for custom graphs); every step appears once.
  Show real progress `N/M done` with per-step segments, step id, real outcome,
  attention state, duration only from real timestamps, and skipped/not-run-yet
  status. Selecting a step selects it in the main panel and pushes history;
  collapse groups is view state.
- `src/ui/window.rs`: hold selected step/task and rail view/ratio in the
  foundation state; add history push for step selection; snapshot the new
  fields. No tab-count change here.
- Rewrite the affected `tests/run_probe.rs` expectations and add focused
  workspace probes for split/clamp/collapse, pinned-workflow groups, selection
  and state-focus actions. Existing question/tasks/attempts/log/session
  behavior stays covered until their replacements.

## Acceptance criteria

- [ ] The Run tab is a working 60/40 main/rail split: drag, keyboard resize
      with clamped values, home/end and mini-rail collapse; state persists
      across step/tab switches in the session and not across restart.
- [ ] The Steps rail lists exactly the pinned workflow's steps in derived
      groups/progress with real outcomes, durations and skipped/not-run states;
      selecting one updates the selection and pushes history.
- [ ] State focus cards use real run fields and existing host actions; no
      fixture narrative, fabricated next step, fixed budget or commit appears.
- [ ] Waiting answers, Tasks/Attempts/Log/Sessions remain functional while
      later tasks replace them; old matrix rendering is gone from the Run tab.
- [ ] Existing run probe cases affected by the layout are rewritten and pass;
      no unrelated flow regresses.

## Verification

- [ ] `cargo test --locked -p warp-flow --test run_probe`
- [ ] `cargo test --locked -p warp-flow --test run_workspace_probe` (new)
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/run.rs`
- `src/ui/run_rail.rs` (new)
- `src/ui/window.rs`
- `tests/run_probe.rs`
- `tests/run_workspace_probe.rs` (new)

## Dependencies

- 09 — history/view-state wiring.

## Estimated scope

Medium-large — 5 files, Run tab layout/rail and probes.
