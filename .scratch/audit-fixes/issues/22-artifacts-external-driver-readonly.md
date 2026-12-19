# 22: Artifacts refuse edits while another process drives the run

**Status:** resolved
**Category:** bug
**Blocked by:** 18

## What to build

- An issue folder whose `run.md` says `status: running` while this window's
  host is not driving it (a CLI or another process owns the run) must be
  read-only in Artifacts, with the same one-line reason that a
  window-driven run gets. Writing there would race the engine.
- Keep the existing refusals: this window's host driving a run refuses edits;
  a run with a terminal/paused/blocked record remains editable as today.
- Prefer the record-derived run state (`RunState::Running`) rather than only
  `Host::phase`; do not try to write without checking.

## Where it lives

- `src/ui/screens/mod.rs` — `edit_permission`
- `src/ui/screens/artifacts.rs` — only if the banner/note needs the new
  reason wording
- `tests/artifacts_probe.rs` — a running record not driven by the window

## Done when

- [x] A seeded `run.md` with `status: running` and no host worker refuses an
      Artifacts edit with a sentence saying the engine owns the folder.
- [x] A window-driven run still refuses; a paused/blocked record still edits.
- [x] Verification: `cargo test --locked -p warp-flow --test artifacts_probe`
      passes.

## Dependencies

- Task 18 — shares the window's run/detail state (if a helper is needed there).

## Estimated scope

Small — 2–3 files.

## Comments

- 2026-12-19: `edit_permission` and Artifacts' own editability now refuse a
  record with `status: running` even when this window's host is not driving
  it, with an engine-owns sentence; paused/blocked records remain editable.
  artifacts_probe covers external-running refusal and paused editability.
