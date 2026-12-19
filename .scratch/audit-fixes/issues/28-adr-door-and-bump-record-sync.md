# 28: The door, bump and security ADRs and the ADR index match reality

**Status:** resolved
**Category:** enhancement
**Blocked by:** 14, 15, 23, 24

## What to build

- Update the remaining records:
  - **ADR-0011:** door unavailability waits/pauses (Task 14); align the
    `cancel`/`status` wording with what the client actually calls (Tasks 14–15).
  - **ADR-0019:** warp-suite retired its `.flow/workflow.toml`; the claim that
    the suite template also runs the bump as a gate is stale. Record the
    bump-gate behaviour actually implemented, including D9: the pre-commit
    hook still bumps inside task worktrees while the run's gate bumps once on
    `main`; no code change in this plan.
  - **ADR-0026:** keep `proposed`; state that the boundary is not enforced and
    point at the separate security follow-up.
  - **`docs/adr/README.md`:** describe the amendment-in-place convention (D6)
    and fix the stale numbering example; keep "one record per decision".
- Do not rewrite history or invent decisions.

## Where it lives

- `docs/adr/0011-warp-flow-reaches-harnesses-through-the-door.md`
- `docs/adr/0019-the-bump-runs-as-a-gate.md`
- `docs/adr/0026-the-session-write-boundary-belongs-to-the-harness.md`
- `docs/adr/README.md`

## Done when

- [x] ADR-0011 records the door-wait behaviour and the client's actual
      verb usage; ADR-0019 stops claiming the retired suite template;
      ADR-0026 remains an explicit open security record.
- [x] `docs/adr/README.md` explains amendments and no longer carries the stale
      "0019 after ... 0018" example.
- [x] No current-tense claim names a mechanism not implemented.

## Dependencies

- Tasks 14, 15, 23, 24 — the door and bump behaviour these records describe.
- D9 (two version writers stay; document the real behaviour) applies to
  ADR-0019.

## Estimated scope

Small (docs-only) — 4 files.

## Comments

- 2026-12-19: amended ADR-0011 (door wait and actual client verbs), ADR-0019
  (retired suite template; D9 two version writers), ADR-0026 (proposed,
  unenforced, security follow-up), and docs/adr/README.md (in-place
  amendment convention D6, fixed numbering example).
