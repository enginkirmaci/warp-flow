# 24: Run held-result approval action

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 08, 18, 23
**Source:** [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md), [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Surface the durable held-result state on the Run page:

- In the Run state focus (`src/ui/run.rs`), when the scanned run is Blocked and
  the durable held marker is set, show "The result is on hold" with the real
  reason and an **Approve result** primary action. Do not show it for an
  ordinary block, a failed gate, a question or a cleaned-up/closed run.
- The action opens the shared confirmation modal from Task 23; confirm calls
  `Host::approve_held_result` (Task 08) exactly once, shows errors, and waits
  for the scan. It is not a new question and must not re-enable a `no` as if
  it were approval; no duplicate answer path is added.
- Add a Run workspace probe for held state rendering/eligibility (and normal
  blocked state not showing it), the shared modal, host call, and scan-driven
  transition; update any `run_probe`/`actions_probe` expectations for the held
  wording.

## Acceptance criteria

- [ ] Only a scanned held result shows "The result is on hold" with Approve
      result; ordinary blocks and non-held runs never show it.
- [ ] Approve opens the shared confirmation, calls the held host action once,
      surfaces errors and waits for the scan; no new question is written.
- [ ] The Run and Changes held actions share the same host path and modal.
- [ ] Run workspace/actions probes cover held vs ordinary blocked; existing
      state-focus actions are unchanged.

## Verification

- [ ] `cargo test --locked -p warp-flow --test run_workspace_probe --test actions_probe`
- [ ] `cargo test --locked -p warp-flow --test changes_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/run.rs`
- `src/ui/review_modal.rs` (reuse)
- `tests/run_workspace_probe.rs`
- `tests/actions_probe.rs` (only if held wording/expectations change)

## Dependencies

- 08 — engine/host held-result approval.
- 18 — Run workspace/state focus.
- 23 — shared review confirmation modal.

## Estimated scope

Small — 3–4 files, held focus + modal reuse + probes.
