# 26: The graph and loop ADRs state the contracts the code enforces

**Status:** resolved
**Category:** enhancement
**Blocked by:** 03, 04, 05

## What to build

- Bring the workflow-graph ADRs in line with the post-task behaviour, using the
  repository's amendment style (a status-line note for each amendment):
  - **ADR-0014:** the editor no longer draws an indented tree; it is a node
    graph with arrows/back-edges (ADR-0023). Add the superseded-in-this-respect
    note or correct the sentence.
  - **ADR-0018:** correct "the shipped template drops almost all edges"; the
    current template names the gate/review/close chains explicitly.
  - **ADR-0022:** "the schema stays 2" is stale — the current schema is 3 and
    schema 2 is refused per ADR-0023's amendment.
  - **ADR-0023:** state D8 — an unrecognised answer is not read as `no` or as
    permission; the question blocks with a repair — and clarify
    `on_exhausted = "continue"` per Task 03/D1.
  - Any other sentence in these four records contradicted by Tasks 03–05.
- Do not rewrite history or invent decisions: every change matches a task
  decision or an answered Open Question.

## Where it lives

- `docs/adr/0014-a-steps-place-is-its-dependencies.md`
- `docs/adr/0018-the-file-is-read-downwards.md`
- `docs/adr/0022-analyze-writes-the-plan.md`
- `docs/adr/0023-a-graph-may-loop.md`

## Done when

- [x] Each of the four ADRs either matches the implemented contract or carries
      an explicit amendment note pointing at the current decision.
- [x] No claim names a removed mechanism as current ("schema stays 2",
      indented tree, "only the fork names a parent").
- [x] `cargo test --locked -p warp-flow-core --test template_probe` still
      passes.

## Dependencies

- Tasks 03, 04, 05 — the loop/validation behaviour these records describe.
- D8 (blocking retained) applies to ADR-0023's answer wording.

## Estimated scope

Small (docs-only) — 4 files.

## Comments

- 2026-12-19: amended ADR-0014 (node graph), ADR-0018 (current explicit
  chains), ADR-0022 (schema 3), ADR-0023 (D8 blocking answer rule and
  on_exhausted/D1) with amendment/supersession notes. template_probe and
  core/app suites pass.
