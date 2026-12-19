# 16: A repository added by a subfolder runs and edits at its git root

**Status:** resolved
**Category:** bug
**Blocked by:** 01, 02

## What to build

- Resolve the repository root once (`Repo::open(configured)?.root`) for the
  filesystem-facing paths:
  - New run writes `.scratch/<slug>` under the **git root**, so the scanner
    (which already reads the root) sees the new issue; the board's configured
    spelling / `RunKey.repo` stays the configured folder so the pending-run
    lookup still matches.
  - The Workflow screen loads and saves `<git-root>/.flow/workflow.toml`, not
    `<subfolder>/.flow/workflow.toml`.
- Keep the configured folder for display and identity; do not silently rewrite
  the user's saved repository path.
- Cover a configured subfolder in the New run probe and the workflow-editor
  probe: the run appears on the board and the edited template is the one a run
  reads.

## Where it lives

- `src/ui/new_run.rs` — `create_issue`, folder/slug target
- `src/ui/screens/workflow.rs` — `show_repository` / `path`
- `tests/new_run_probe.rs`
- `tests/workflow_probe.rs`

## Done when

- [x] With a configured repository that is a subfolder of a git checkout,
      New run writes `<root>/.scratch/<slug>/spec.md`, the board shows the run
      and the window opens it (pending-run flow unchanged).
- [x] Repos › Workflow edits `<root>/.flow/workflow.toml` for that configured
      subfolder and its save is what a run prepared from the repository reads.
- [x] Two configured spellings (root and subfolder) keep their existing
      board/identity behaviour.
- [x] Verification: `cargo test --locked -p warp-flow --test new_run_probe`
      and `cargo test --locked -p warp-flow --test workflow_probe` pass.

## Dependencies

- Tasks 01, 02 — share `workflow.rs` and its probe.

## Estimated scope

Small/Medium — 4 files.

## Comments

- 2026-12-19: New run resolves the git root for `.scratch` (preview and write)
  while RunKey keeps the configured spelling; the Workflow screen resolves the
  root once for `.flow/workflow.toml` and keeps configured identity. Subfolder
  probes in new_run_probe and workflow_probe pass.
