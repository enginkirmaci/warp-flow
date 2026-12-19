# 20: Workflow saves append revisions from the file on disk

**Status:** resolved
**Category:** bug
**Blocked by:** 02, 05

## What to build

- `Workflow::save` must derive the next revision from the file it reads, not
  from the in-memory `self.revision`. When the content on disk differs and
  its revision is not the revision the caller loaded, refuse with a sentence
  ("the file changed on disk; reload") instead of overwriting another edit or
  reusing its revision number. A no-op save still returns the current file
  unchanged.
- Serialize saves per path in the workflow screen: ignore/disable a second
  Save while the first is in flight, so the editor cannot race itself.
- Tests: external edit then save is refused; unchanged save keeps revision;
  a normal edit writes `current.revision + 1`; UI probe/save-flow covers
  double press if practical.

## Where it lives

- `crates/warp-flow-core/src/graph.rs` — `Workflow::save` and inline tests
- `src/ui/screens/workflow.rs` — `save` (in-flight state).
- `tests/workflow_probe.rs` — save/revision probe

## Done when

- [x] An external content change with a newer revision makes the next save
      refuse instead of writing a duplicate/rewritten revision.
- [x] A normal save writes exactly `on-disk revision + 1`; an unchanged graph
      writes nothing and keeps its revision.
- [x] The screen cannot start a second save while one is in flight and
      surfaces the changed-on-disk refusal.
- [x] Verification: `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow --test workflow_probe` pass.

## Dependencies

- Tasks 02, 05 — share `workflow.rs` / `graph.rs` and their tests.

## Estimated scope

Small/Medium — 3 files.

## Comments

- 2026-12-19: `Workflow::save` reads disk first, refuses a changed external
  revision ("file changed on disk; reload"), writes on-disk revision+1, and
  refuses an unparseable existing file; the screen ignores an in-flight second
  Save per path. Core and workflow_probe tests cover external edits, no-op,
  disk revision 7→8 and double press.
