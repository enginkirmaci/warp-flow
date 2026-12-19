# 21: Task & diff and Artifacts show the workflow the run actually uses

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- `read_gate_views` (Task & diff) must build the gate list from the run's
  pinned graph (`run.graph` / `run.workflow_path`), falling back to the
  repository template only when the run has no pinned copy. Editing the
  template after a run starts must not change that run's gate rows.
- The Artifacts "Workflow file" tab must point at the file the run reads
  (`run.workflow_path`, which is the pinned copy when present and the
  template when a run was started without one), not unconditionally at
  `.scratch/<slug>/workflow.toml`. Keep the tab's read-only/lock wording.
- Add probes for: a run pinned at revision N with a later template edit
  (both Task & diff gate rows and Artifacts content follow the pin); and a
  run with no pinned copy showing the template it reads.

## Where it lives

- `src/ui/screens/diff.rs` — `read_gate_views`
- `src/ui/screens/artifacts.rs` — `tabs_for` / workflow tab
- `tests/diff_probe.rs`
- `tests/artifacts_probe.rs`

## Done when

- [x] After editing `.flow/workflow.toml` while a run exists, Task & diff
      shows the pinned graph's gates and their outcomes, not the template's.
- [x] The Artifacts workflow tab shows the pinned copy's content for a pinned
      run and the template's content for a template-backed run.
- [x] Existing diff/artifacts probes still pass; new probes cover both
      pinned and template-backed cases.
- [x] Verification: `cargo test --locked -p warp-flow --test diff_probe` and
      `cargo test --locked -p warp-flow --test artifacts_probe` pass.

## Dependencies

None.

## Estimated scope

Small/Medium — 4 files.

## Comments

- 2026-12-19: `read_gate_views` uses the run's graph/pinned workflow with the
  template only as fallback; the Artifacts workflow tab reads
  `run.workflow_path` (pinned or template). diff_probe/artifacts_probe cover
  pinned vs later-edited template and template-backed runs.
