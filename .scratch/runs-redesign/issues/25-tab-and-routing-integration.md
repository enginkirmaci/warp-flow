# 25: Run tabs and routing integration

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 16, 17, 18, 19, 20, 21, 22, 23, 24
**Source:** [`SPEC.md`](../../../SPEC.md), [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md)

## What to build

Finish the user-visible structure once all three screens exist:

- Switch `RunTab`/screen routing to exactly **Run**, **Changes**, **Documents**.
  Remove the top-level **Workflow** tab and its run route; the pinned graph is
  reached only from the Run rail (Task 21). Map Changes to the evolved
  `changes.rs` screen and Documents to `documents.rs` in `screens/mod.rs`.
- Clean dead paths left by the staged work: old four-tab labels, old Run
  matrix/state-card branches, old Artifacts/Task & diff routes if still
  referenced, and any unused methods/imports. Keep the repository Workflow
  editor route in Repos and the shared login/history state.
- Ensure history snapshots use the new tab keys; opening a run defaults to Run;
  tab switches/Back still restore; the New run page remains a page, not a tab.
- Update `tests/screens_probe.rs` to assert three tab labels, no Workflow tab,
  no `flow-nav-workflow`, the right screen content under each tab, and run
  navigation/list retention. Adjust any remaining selector/copy assumptions in
  `run_probe`, `actions_probe` or `history_probe`; no tab-count old expectation
  may remain.

## Acceptance criteria

- [ ] The run head shows exactly Run, Changes and Documents; no top-level
      Workflow tab or old Artifacts/Task & diff label remains.
- [ ] Changes maps to the review desk, Documents to the reader; the run graph
      exists only in the Run rail and the Repos workflow editor stays reachable.
- [ ] Run history/Back uses the new tabs; opening a run shows Run; no dead
      matrix/replaced-screen routes remain in active code.
- [ ] `screens_probe` and affected probes pass; `rg` finds no stale active
      references to the removed tab/routes.
- [ ] No behavior from Tasks 15–24 is lost in the integration.

## Verification

- [ ] `cargo test --locked -p warp-flow --test screens_probe --test run_probe`
- [ ] `cargo test --locked -p warp-flow --test changes_probe --test documents_probe --test history_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/window.rs` — RunTab enum/labels/routes/history keys
- `src/ui/detail.rs` — run head tab strip
- `src/ui/screens/mod.rs` — screen routing
- `src/ui/run.rs` — remove staged/old paths
- `tests/screens_probe.rs`

## Dependencies

- 16 — New run page.
- 17 — Documents screen.
- 18–21 — Run workspace, question, record, graph rail.
- 22–24 — Changes desk, review bar/modal, held-result action.

## Estimated scope

Medium — 5 files, routing cleanup + probe updates.
