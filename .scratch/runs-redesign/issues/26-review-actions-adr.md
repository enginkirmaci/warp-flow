# 26: Review-actions ADR

**Status:** needs-triage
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

- [ ] ADR 0027 exists, has the accepted status block and explains all four
      actions, eligibility, durable records, budgets/edges, merge barrier,
      cleanup order and rejected alternatives.
- [ ] The ADR index lists it; no numbering conflict exists.
- [ ] Every behavioral claim matches the code/tests from 04–08; unsupported
      promises are not left in the record.
- [ ] Documentation-only task; no runtime behavior is changed.

## Verification

- [ ] Read the ADR against `SPEC-review-actions.md` and the probes
- [ ] `cargo test --locked -p warp-flow-core` (no behavior regression during docs edits)
- [ ] Check `docs/adr/README.md` numbering/index and links

## Where it lives

- `docs/adr/0027-review-actions-and-held-results.md` (new)
- `docs/adr/README.md`

## Dependencies

- 04–08 — the implemented engine/host behavior this ADR records.

## Estimated scope

Small — 2 files, ADR + index.
