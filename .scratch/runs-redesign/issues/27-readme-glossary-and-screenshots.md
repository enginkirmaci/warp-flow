# 27: README, GLOSSARY and screenshots

**Status:** resolved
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

- [x] README describes the current Runs/New run/Run/Changes/Documents and
      title-bar behavior truthfully; no stale UI claim or unsupported fixture
      capability remains.
- [x] GLOSSARY defines the new terms consistently and does not contradict
      AGENTS/ADRs.
- [x] Referenced screenshots show the current app (or stale references are
      removed); alt text matches.
- [x] Link/path checks pass; no documentation task leaves a claim the code
      does not support.

## Verification

- [x] Read README/GLOSSARY against the final implementation and ADR 0027
- [x] `rg -n 'Task & diff|four tabs|Artifacts|Jira|PR queue|matrix|History' README.md GLOSSARY.md`
      and confirm every remaining hit is intentional history/ADR wording
- [x] Capture/verify screenshots in the running app at 1500×960
- [x] Full final checkpoint commands for the repository (format, clippy, both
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

## Comments

- 2026-12-20: updated `README.md` to describe the shipped Runs redesign
  truthfully: the title-bar lane-status group (global counts, `Run statuses`
  popover), Back/`Alt+←` view history, `Ctrl+K` search and the Runs list's
  automatic fold below 1180 px; the repository scope list and the seven-lane
  repository-row board (Paused included) with its sticky repository cells,
  filter and contextual empty states; New run as a page with real local-file
  and repository-document (`README.md` + `docs/**/*.md`) sources and source-only
  creation; the Run workspace (Run/Changes/Documents tabs, 60/40 split,
  Steps/Workflow rail with Template, persistent Waiting on you card, selected
  step/task record); Changes (task rail, review bar, file list/diff, shared
  confirmations); Documents (240/760 reader, read-only engine files, guarded
  Edit/Save for owner files); and the four engine review actions with their
  eligibility, budget/finding, merge-barrier and held-result behaviour
  (ADR-0027). Removed the old matrix, four-tab table (Artifacts, Task & diff,
  Workflow), modal New run, and stale `Artifacts`/`Repos › Workflow` wording;
  updated the Design section to ADR-0008–0027 with the ADR index link and the
  door's additive `paused` lane value. Updated the `run.png` alt text to the
  new board capture; the `workflow.png` reference/alt text is untouched.

  Added `GLOSSARY.md` terms for Runs, Paused lane, Changes, Documents, history,
  view state, source, held result and review action, and refreshed `attachment`
  to cover sources and the current creation path. Family terms were left
  untouched.

  Verified: `rg -n 'Task & diff|four tabs|Artifacts|Jira|PR queue|matrix|History'
  README.md GLOSSARY.md` returns no matches (exit 1); a local-link/image check
  over README.md and GLOSSARY.md found every local path present
  (`docs/screenshots/run.png`, `docs/screenshots/workflow.png`, `docs/adr/`,
  `docs/adr/README.md`, `LICENSE`); README/GLOSSARY were read against
  `src/ui/{chrome,status_group,runs,board,board_model,new_run,run,run_rail,run_question,run_record,changes_model,review_modal}.rs`,
  `src/ui/screens/{changes,documents}.rs`, `src/host.rs`, `crates/warp-flow-core/src/review.rs`,
  the resolved Run-redesign tickets and ADR 0027. Screenshots: the Lead captured
  the new `docs/screenshots/run.png` from the real app at 1500×960 — the Runs
  board with the repository scope list, title-bar Back/search/status group and
  seven-lane repository-row board, 5 runs across 1 repository — and will place
  the binary in the integration commit; this docs commit does not touch image
  files. `docs/screenshots/workflow.png` content is unchanged visually (the
  shared `Diagram` helper preserves its rendering), so no refresh is claimed
  and its alt text/reference stays as-is. Documentation-only change: no runtime
  code was touched, so the full format/clippy/test checkpoint was not run; the
  ticket's verification was grep, link/path and implementation/ADR review.
