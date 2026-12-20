# 26: Review-actions ADR

**Status:** resolved
**Category:** enhancement
**Blocked by:** 04, 05, 06, 07, 08
**Source:** [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md), [`docs/adr/README.md`](../../../docs/adr/README.md)

## What to build

Record the chosen engine contract for the four human review actions as the
next family ADR:

- Write `docs/adr/0027-review-actions-and-held-results.md` with the accepted
  decision: review actions are engine/host operations recorded in markdown,
  not UI simulation or host command files; Request changes uses a declared
  review→code edge and its budget with a durable human finding; Restart and
  Restore are task-scoped, respect the merge barrier/recorded branch/journal
  and attempt-window rules; held results are durable after approve-result `no`
  and a later approval is the only path, preserving cleanup order. Include the
  rejected alternatives (UI mutation, host-written commands, un-merging main,
  bypassing budgets).
- Update the `docs/adr/README.md` index to list 0027 and its status.
- Check the ADR against the implemented code/probes from Tasks 04–08; amend
  the text to what is actually enforced rather than aspirational behavior.
  Do not modify accepted ADRs unless a tested contract genuinely changes (if
  so, amend with an explicit date line and update the index).

## Acceptance criteria

- [x] ADR 0027 exists, has the accepted status block and explains all four
      actions, eligibility, durable records, budgets/edges, merge barrier,
      cleanup order and rejected alternatives.
- [x] The ADR index lists it; no numbering conflict exists.
- [x] Every behavioral claim matches the code/tests from 04–08; unsupported
      promises are not left in the record.
- [x] Documentation-only task; no runtime behavior is changed.

## Verification

- [x] Read the ADR against `SPEC-review-actions.md` and the probes
- [x] `cargo test --locked -p warp-flow-core` (no behavior regression during docs edits)
- [x] Check `docs/adr/README.md` numbering/index and links

## Where it lives

- `docs/adr/0027-review-actions-and-held-results.md` (new)
- `docs/adr/README.md`

## Dependencies

- 04–08 — the implemented engine/host behavior this ADR records.

## Estimated scope

Small — 2 files, ADR + index.

## Comments

- 2026-12-20: wrote
  `docs/adr/0027-review-actions-and-held-results.md` — 0027 was free (highest
  existing was 0026), so the ticket's proposed number is kept. It records the
  accepted decision that the four review actions are engine/host operations
  whose durable record is markdown under the issue folder (findings, log rows,
  `restarted:`/`restored:`, `task_attempt_windows`, `held_result`), with the
  eligibility/order, merge barrier, branch/journal/window rules, held-state
  trigger and later-approval path checked against `review.rs`, `run/graph.rs`,
  `run/steps.rs`, `run/session.rs`, `worktree.rs`, `src/host.rs`, the store
  scanner and the probes; rejected UI mutation, host-written commands,
  un-merging/resetting `main`, bypassed budgets and a new door/question
  vocabulary. Added a records index to `docs/adr/README.md` listing 0008–0027
  with statuses and links, and advanced its next-number note to 0028.
  Verified: `cargo test --locked -p warp-flow-core` (all passed, including 48
  `review_probe` tests), `cargo test --locked -p warp-flow --test
  review_actions_probe` (48 passed), and an index check of all 19 ADR links
  (none missing, every record indexed). Documentation-only; no runtime behavior
  changed.
