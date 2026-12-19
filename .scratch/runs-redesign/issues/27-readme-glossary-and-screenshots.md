# 27: README, GLOSSARY and screenshots

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 25, 26
**Source:** [`SPEC.md`](../../../SPEC.md), [`README.md`](../../../README.md), [`GLOSSARY.md`](../../../GLOSSARY.md)

## What to build

Bring the user-facing documentation in line with the shipped Runs redesign:

- Update [`README.md`](../../../README.md): the Runs section now describes the
  repository-row seven-lane board (Paused included), the repository scope
  list, the title-bar lane-status group/Back/Ctrl-K search and auto-fold, the
  New run page with real file/document sources and source-only creation, the
  Run workspace (Run/Changes/Documents; Steps/Workflow rail; 60/40 split;
  persistent waiting card; real step record), Changes (task rail/review bar/
  confirmations), Documents (reader with guarded Edit/Save), and the four real
  review actions/held approval. Remove stale claims about the old matrix,
  four tabs, modal New run, Artifacts, History/Workflow tabs and fixture-only
  capabilities (Jira, PR queue). Update the screenshot alt text.
- Update [`GLOSSARY.md`](../../../GLOSSARY.md) with concise terms for the new
  concepts: Paused lane, review actions (Request changes/Restart/Restore),
  held result, source (local file/repository document), history/view state,
  and any changed meaning of Documents/Runs. Keep family terms untouched.
- Refresh the referenced screenshots under `docs/screenshots/` from the real
  app at 1500×960: at minimum `run.png` (new Run workspace or board) and
  `workflow.png` if its content changed; remove/replace stale alt references.
  If a planned screenshot cannot be captured, do not claim it in README.
- Add a final docs grep review for old claims ("Task & diff", "four tabs",
  "History", "matrix", "Jira", "PR queue") ensuring only legitimate history/
  ADR mentions remain.

## Acceptance criteria

- [ ] README describes the current Runs/New run/Run/Changes/Documents and
      title-bar behavior truthfully; no stale UI claim or unsupported fixture
      capability remains.
- [ ] GLOSSARY defines the new terms consistently and does not contradict
      AGENTS/ADRs.
- [ ] Referenced screenshots show the current app (or stale references are
      removed); alt text matches.
- [ ] Link/path checks pass; no documentation task leaves a claim the code
      does not support.

## Verification

- [ ] Read README/GLOSSARY against the final implementation and ADR 0027
- [ ] `rg -n 'Task & diff|four tabs|Artifacts|Jira|PR queue|matrix|History' README.md GLOSSARY.md`
      and confirm every remaining hit is intentional history/ADR wording
- [ ] Capture/verify screenshots in the running app at 1500×960
- [ ] Full final checkpoint commands for the repository (format, clippy, both
      test suites) if any code touched

## Where it lives

- `README.md`
- `GLOSSARY.md`
- `docs/screenshots/run.png`
- `docs/screenshots/workflow.png` (if refreshed)

## Dependencies

- 25 — final three-tab routing/UI.
- 26 — review-actions ADR terminology.

## Estimated scope

Medium — 4 files, documentation + captures.
