# 23: Changes review bar, confirmation modal and actions

**Status:** resolved
**Category:** enhancement
**Blocked by:** 05, 06, 07, 08, 22
**Source:** [`SPEC-changes.md`](../../../spec/SPEC-changes.md), [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Add the review desk and wire the real review actions:

- `src/ui/changes_model.rs` + `src/ui/screens/changes.rs`: review bar with
  honest states and helpers. Landed is quiet with real landing facts. An open
  result gate offers **Approve result** (opens the confirm modal, writes `yes`
  through `Host::answer` — the same question/action as the Run card; after
  answering neither surface offers it again). A held result offers the host's
  held approval. Non-landed eligible states offer **Request changes**,
  **Restart from code** and overflow **Restore last good**; availability comes
  from the host eligibility query, with disabled controls carrying the real
  reason and actions that cannot apply hidden. No dead PR/fixture actions.
- Shared `src/ui/review_modal.rs`: centered confirmation table with real
  **Scope**, **Will run/Will do** (derived from the pinned graph and
  `Workflow::dependencies` for task resets; real cleanup scope for approve),
  **Attempt** (real next/budget from the record, never fixed 3) and **Discarded/
  Will revert/Then** facts. Request changes requires a non-empty note field;
  Restore is destructive-styled; Approve/Restart use real consequences. Opening
  pushes one history step; ×/Esc/scrim/Cancel/Back close with no action; confirm
  sends exactly one host call, disables in flight, shows engine errors and
  waits for the scan; never simulates diff removal or task state.
- `src/ui/window.rs`/overlay seam if needed so the modal state is captured in
  history and the shared modal can be used by the Run held-result card in Task
  24. Do not duplicate the Run question; Approve at an open gate uses
  `Host::answer`.
- Extend `tests/changes_probe.rs` for bar states, eligibility/disabled actions,
  note validation, modal history/no-op close, host errors, real attempt/chain
  facts and held approval.

## Acceptance criteria

- [x] The review bar shows honest landed/open-result/held/eligible-task states
      and exposes only eligibility-approved actions; Approve result shares the
      Run question and cannot be applied twice.
- [x] The shared confirmation modal shows real scope/graph path/attempt/
      discarded facts, requires the request note, styles Restore destructively,
      and calls the correct host method on confirm only.
- [x] Cancel/Esc/scrim/Back and in-flight/error paths mutate nothing and leave
      the diff intact; success waits for the engine scan.
- [x] The modal is reusable by the Run held-result action (Task 24) and is
      recorded in history; no ineligible/PR/fixture action ships.
- [x] Changes/host probes pass.

## Verification

- [x] `cargo test --locked -p warp-flow --test changes_probe --test review_actions_probe`
- [x] `cargo test --locked -p warp-flow --test changes_probe --test history_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/screens/changes.rs`
- `src/ui/changes_model.rs`
- `src/ui/review_modal.rs` (new, shared)
- `src/ui/window.rs` — modal/overlay snapshot seam
- `tests/changes_probe.rs`

## Dependencies

- 05 — host Request changes/eligibility API.
- 06 — host Restart action.
- 07 — host Restore action.
- 08 — host held-result approval.
- 22 — Changes task rail/diff desk.

## Estimated scope

Medium-large — 5 files incl. shared modal and probes.

## Comments

- 2026-12-20: added the pure review bar and confirmation model to
  `src/ui/changes_model.rs`: `ReviewAction`, `BarAction`, `ReviewBarState`
  (`Landed`, `Closed`, `OpenResult`, `Held`, `Review`, `Waiting`,
  `Unavailable`), `ReviewBar`, `TaskBranch`, `ConfirmRow`/`ConfirmContent` and
  its builder. The bar reads the scanned run plus the host's task and
  held-result eligibility verdicts: Landed is quiet with only real record
  facts (workflow, recorded tasks/attempts, age; "The run landed." when there
  are none, no invented commit); Closed and Waiting offer no buttons; the open
  result gate is tied to the same first open question the Run card answers
  (`Run::question` + `Workflow::result_gate`) and offers Approve result; Held
  appears only for the durable `held_result` marker on a blocked run and
  offers the host's `ApproveResultHeld`; the Review state exposes only
  eligibility-approved actions, keeps refused supported actions disabled
  with the engine's real reason, and hides all buttons in favour of the
  engine reason when no action is eligible. In the open-result/held states
  task resets stay hidden unless the engine reports them eligible. No PR or
  fixture actions ship.

  The confirmation rows are real: Scope (`task NN · title` or the result's
  tasks/files/summary), Will run/Will do (downstream per-task steps derived
  from the pinned graph and `Workflow::dependencies`/`per_task_downstream_of`
  for Request/Restart/Restore, real cleanup scope with merged tasks, recorded
  branches, cleanup step and summary publication for Approve), Attempt (next
  attempt computed from the record's rows and `Run.attempt_budget`, fresh
  attempt 1 for resets, `—` when there is no run record; Approve reports the
  recorded attempt count and real budget), and Discarded/Will revert/Not
  touched/Then consequences. Request changes requires a non-empty note and
  passes it to the host unchanged (the host trims); Restore is
  destructive-styled; open-gate Approve says it answers the Run question with
  yes; held Approve keeps the earlier hold and says nothing merged is touched.

  Added the shared `src/ui/review_modal.rs` (dialog chrome, required note,
  single confirm dispatch, in-flight guard, engine error line, probe
  accessors) and a minimal window seam in `src/ui/window.rs`: the modal lives
  in `RunScreenState.review_modal`, its presence is the `review-confirm`
  history overlay key, opening pushes one history step (guarded against a
  duplicate-collapse), ×/Esc/scrim/Cancel/Back close with no host call and
  consume that step, and confirm calls exactly one host method — `Host::answer`
  with literal `yes` for the open result question, `Host::approve_held_result`
  for a held result, and `Host::request_changes`/`restart_from_code`/
  `restore_last_good` for the task actions. Success clears the dialog and its
  history step without touching the diff/task state and waits for the next
  scan; errors stay in the dialog and mutate nothing. `answer_pending`, the
  new `held_approval_pending` flag and Changes' one-shot suppression keep both
  surfaces from offering the same approval twice before the scan. The modal
  is reusable by Task 24 through `FlowApp::open_held_result_modal` /
  `ReviewModalRequest::approve_held` (currently `allow(dead_code)` until the
  Run card calls it) and exposes `review_modal_*_for_probe` /
  `held_approval_pending_for_probe`.

  `src/ui/screens/changes.rs` now draws the review bar beneath the task rail
  (state word, scope, eligibility-backed buttons, a deferred anchored overflow
  for Restore last good, helper line, visible disabled reasons) with
  accessible names and debug selectors, queries task and held eligibility off
  the UI thread alongside the task read, records the real branch/worktree
  facts for the confirmation, and keeps the existing task rail, file list,
  diff renderer, conflict handling and copy-branch behavior. The three/five-tab
  strip is untouched.

  Extended `tests/changes_probe.rs` with 10 new scenarios (landed quiet facts,
  open result gate approve sharing the Run question and single-answer guard,
  held host approval and cleanup scope, non-held blocked runs, review-bar
  eligibility/disabled reasons, modal rows for an arbitrary graph chain and
  real attempt budget, restore destructive + no-op close, note validation and
  one finding, host refusal in the dialog with no mutation, merged-run reason
  without dead buttons) and added 5 pure model tests in `changes_model.rs`.
  Verification: `cargo test --locked -p warp-flow --test changes_probe
  --test review_actions_probe` (changes 21, review-actions 48), the same with
  `--test history_probe` (history 7), full `cargo test --locked -p warp-flow`
  (all probes green), `cargo test --locked -p warp-flow-core` (all green),
  `cargo build --locked`, `cargo fmt --all --check`, and app/core clippy with
  `-D warnings` all pass.
