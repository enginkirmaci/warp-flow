# 23: Changes review bar, confirmation modal and actions

**Status:** needs-triage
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

- [ ] The review bar shows honest landed/open-result/held/eligible-task states
      and exposes only eligibility-approved actions; Approve result shares the
      Run question and cannot be applied twice.
- [ ] The shared confirmation modal shows real scope/graph path/attempt/
      discarded facts, requires the request note, styles Restore destructively,
      and calls the correct host method on confirm only.
- [ ] Cancel/Esc/scrim/Back and in-flight/error paths mutate nothing and leave
      the diff intact; success waits for the engine scan.
- [ ] The modal is reusable by the Run held-result action (Task 24) and is
      recorded in history; no ineligible/PR/fixture action ships.
- [ ] Changes/host probes pass.

## Verification

- [ ] `cargo test --locked -p warp-flow --test changes_probe --test review_actions_probe`
- [ ] `cargo test --locked -p warp-flow --test changes_probe --test history_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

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
