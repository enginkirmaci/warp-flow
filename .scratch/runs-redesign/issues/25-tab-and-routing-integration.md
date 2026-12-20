# 25: Run tabs and routing integration

**Status:** resolved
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

- [x] The run head shows exactly Run, Changes and Documents; no top-level
      Workflow tab or old Artifacts/Task & diff label remains.
- [x] Changes maps to the review desk, Documents to the reader; the run graph
      exists only in the Run rail and the Repos workflow editor stays reachable.
- [x] Run history/Back uses the new tabs; opening a run shows Run; no dead
      matrix/replaced-screen routes remain in active code.
- [x] `screens_probe` and affected probes pass; `rg` finds no stale active
      references to the removed tab/routes.
- [x] No behavior from Tasks 15–24 is lost in the integration.

## Verification

- [x] `cargo test --locked -p warp-flow --test screens_probe --test run_probe`
- [x] `cargo test --locked -p warp-flow --test changes_probe --test documents_probe --test history_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-20: switched the run head and routing to the one pure
  `ui::view_state::RunTab` vocabulary — Run, Changes and Documents. Removed the
  staged four-tab `window::RunTab` enum, its `contract_tab` mapping and the
  top-level Workflow run route. The tab-to-screen mapping now lives in
  `screens/mod.rs` (`RunTab::screen` / `RunTab::from_screen`), with
  `Screen::Diff` → `Screen::Changes` and `Screen::Artifacts` →
  `Screen::Documents`; `Screens::show` was split into `show_documents` and
  `show_settings_run` so no Workflow run arm remains. Repos keeps its workflow
  editor route (`Screen::Workflow`, `show_repo`, `open_run_template`). The head
  renders exactly `flow-nav-run`, `flow-nav-changes` and `flow-nav-documents`
  with Run/Changes/Documents labels; `detail.rs` drops the Workflow tab and
  its step count. `ViewSnapshot.run_tab` stores the pure tab key, opening a run
  defaults to Run, `apply_view`/Back and the pure `ViewState::selected_tab`
  restore the tab, and returning to Runs from another section keeps the last
  run tab. The New run page stays a page/overlay, not a tab, and Settings keeps
  its run-aware refresh. Cleaned stale staged comments/labels in
  `window.rs`, `detail.rs`, `view_state.rs`, `screens/mod.rs`,
  `theme.rs`, `document.rs` and the workflow screen docs; no matrix or old
  state-card branch remains in active code.

  Task 12 follow-up fixed: `run.rs` (`detail_width` and the rail drag handler)
  now measures the list with `list_effectively_hidden(window)` rather than the
  stored `list_hidden`, so the 60/40 split is computed from the detail actually
  drawn when the Runs list auto-folds below 1180 px. `chrome.rs`'s title-bar
  list toggle now derives its glyph and accessible label from the effective
  visibility as well (Show when auto-folded, Hide when drawn), while the
  stored preference, the toggle at normal widths and width restoration when
  widening are unchanged. Added `.test_support()` to the title-bar toggle and
  run tabs so accessibility probes can observe them. `list_layout_probe`
  asserts the toggle name at 1500/1179/1180/1000 and across Repos/auto-fold
  cycles; `run_workspace_probe` adds
  `the_run_split_uses_the_effective_auto_folded_list_width` for the narrow
  60/40 split and post-widening restoration.

  Probes: `screens_probe` now asserts the three tab selectors and accessible
  labels, no Workflow/old selectors, the review desk and reader under Changes
  and Documents, the list and last tab retained across navigation, and the
  Repos workflow editor reachable. `history_probe` switches through Changes
  and Documents instead of Workflow and asserts the pure selected-tab key
  survives Back; `changes_probe` uses `flow-nav-changes`;
  `run_question_probe`/`run_record_probe` expect `Screen::Documents`;
  `run_workspace_probe` asserts the top-level Workflow tab is gone and uses
  Documents for tab-switch retention. No old tab-count expectation remains.

  Verification: `cargo test --locked -p warp-flow --test screens_probe --test
  run_probe` (6 + 14 passed); `cargo test --locked -p warp-flow --test
  changes_probe --test documents_probe --test history_probe` (21 + 8 + 7
  passed); `cargo test --locked -p warp-flow --test new_run_probe --test
  search_probe --test status_probe --test run_workspace_probe` (12 + 7 + 7 +
  21 passed); `cargo test --locked -p warp-flow` (full app suite passed);
  `cargo test --locked -p warp-flow-core` (passed); `cargo build --locked`;
  `cargo fmt --all --check` and `cargo fmt --all --manifest-path
  crates/warp-flow-core/Cargo.toml --check`; `cargo clippy --locked
  --all-targets -- -D warnings` and `cargo clippy --locked --all-targets -p
  warp-flow-core -- -D warnings` (clean; only the pre-existing Cargo path
  override warnings for the local warpui kits).

  `rg` sweep over `src` and `tests`: no active `flow-nav-workflow`,
  `RunTab::Workflow`, `RunTab::TaskDiff`, `RunTab::Artifacts`, `Screen::Diff`,
  `Screen::Artifacts`, `Task & diff`, old Artifacts screen/Workflow tab route
  or four-tab label remains. The only `flow-nav-workflow`/top-level Workflow
  tab hits are negative probe assertions (`is_none`) in `screens_probe` and
  `run_workspace_probe`; `Artifacts` only remains as the selected-step
  record's section name in `run_record.rs`/`run_record_probe.rs`, and
  `Screen::Workflow`/`flow-screen-workflow` remain only for the repository
  Workflow editor in Repos.
