# 29: README, GLOSSARY and shipped skills match the implemented behaviour

**Status:** resolved
**Category:** enhancement
**Blocked by:** 26, 27, 28

## What to build

- README: update the workflow/default-graph description (both human gates in
  the default menu, `on_exhausted` now editable, `summary → approve-result →
  cleanup`), the merge repair-step question behaviour (D3), attempt-budget
  persistence, the `ping` wording (app + protocol + schema, not a binary
  version, or add the field per the decision), and label `flow gc`, `pr`
  mode and select/multi/text questions as future/not implemented if they
  stay out of scope.
- GLOSSARY: add `on_gate_failed` to the conditional-step/merge entries;
  describe question kinds honestly (only approve is produced today, or the
  feature if it lands); align `revision` wording with ADR-0010's decision;
  remove the `flow gc` implication if it stays unimplemented.
- Skills: `review.md`'s verdict wording matches D2 (missing/empty refused);
  `merge-conflict.md` removes "Do not ask a question" or replaces it with
  ADR-0025's rule (the resolver may ask; that blocks the merge and the next
  attempt reads the answer).
- Question UX and docs: state D8's rule — an approval question expects a
  yes/no word and an unrecognised answer stops the run with a repair; it is
  neither approval nor rejection.
- Keep the template-probe doc assertions true (`approve-plan`,
  `approve-result`, cleanup dependency named in AGENTS/GLOSSARY/README).

## Where it lives

- `README.md`
- `GLOSSARY.md`
- `crates/warp-flow-core/skills/review.md`
- `crates/warp-flow-core/skills/merge-conflict.md`
- `AGENTS.md` only if an invariant's wording must follow the D decisions

## Done when

- [x] README describes the actual default workflow, merge-question, budget and
      door/ping contracts; no future feature is presented as current.
- [x] GLOSSARY matches the implemented terms and claims.
- [x] No shipped skill contradicts the engine prompt/parser or an ADR.
- [x] README/GLOSSARY/question copy state the unrecognised-answer rule (D8)
      and the pinned-at-start workflow (Task 27's choice).
- [x] Verification: `cargo test --locked -p warp-flow-core --test template_probe`
      and the full core/app suites pass.

## Dependencies

- Tasks 26–28 — ADR decisions are recorded first so the user docs quote them.

## Estimated scope

Small/Medium (docs) — 5 files.

## Comments

- 2026-12-19: README/GLOSSARY/AGENTS/review.md/merge-conflict.md now match
  the implemented default workflow, on_exhausted editor, merge repair
  questions, budget persistence, ping wording, future-only flow gc/pr/question
  kinds, D8 rule and D2 verdict enforcement. Added the D8 hint to the
  engine-written question body and the approve card; template_probe and full
  suites pass.
