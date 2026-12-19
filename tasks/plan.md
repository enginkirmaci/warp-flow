# Implementation Plan: Audit remediation — Warp Flow correctness hardening

Source spec: [`.scratch/audit-fixes/spec.md`](../.scratch/audit-fixes/spec.md)

## Overview

This plan turns the 2026-12-19 audit of warp-flow into a sequence of small,
testable repairs. The work is sliced by user-visible guarantee (the default
workflow, a merge that only resolves committed work, an artifact that must
exist, a door outage that waits, an honest run screen) rather than by layer.
Every task lands with its own tests and leaves both suites green.

Tasks are tracked in the repository's local markdown issue tracker as
`.scratch/audit-fixes/issues/NN-*.md`. The plan and its decisions were approved
on 2026-12-19 and the tickets were flipped from `needs-triage` to
`ready-for-agent`. The Task List below is the ordered index; the ticket files
carry acceptance criteria, files and verification steps.

## Architecture Decisions

- **D1 — `on_exhausted = "continue"` never launders a failure or rejection.**
  When a gate-failed/rejected edge's budget is spent, the step's ordinary
  failure consequence applies; never a synthetic `passed`/`done`.
- **D2 — `produces` is a promise; a declared verdict must be stated.** A
  harness `Done` with a missing/unreadable `produces` artifact is a failed
  attempt. A missing/blank `verdict:` on a step with a verdict edge is
  refused; only `ready`/`changes` pass.
- **D3 — merge repair-step questions follow ADR-0025.** The run blocks with a
  repair naming the question; the next merge turn gives the answer to the
  named step before a fresh merge attempt.
- **D4 — the default graph mirrors the shipped template's structure**, except
  that every step starts disabled and gate commands stay repository-agnostic.
  `merge` names no repair step while those steps are disabled.
- **D5 — the attempt budget is part of the run record.** `max_attempts` is
  written to `run.md` and read on resume; the CLI flag applies to a fresh
  record (or is refused when it conflicts with the record).
- **D6 — accepted ADRs are amended in place** with an explicit amendment line
  in the status block, matching the repository's existing practice; the ADR
  index is updated to describe that convention.
- **D7 — fix behaviour at the one decision owner.** Engine decisions stay in
  `warp-flow-core` (tests pin them); the app renders/store-reads what the
  engine recorded. Documentation follows the code and the answered Open
  Questions.
- **D8 — an unrecognised answer blocks.** The current code and test stay; the
  ADR, README and question UX/skills are amended so a yes/no question stops on
  an answer it does not recognise.
- **D9 — two version writers remain for now.** No code change for the
  pre-commit hook versus bump gate; ADR-0019 documents the real behaviour and
  a single owner remains a future decision.

## Task List

### Phase 1 — Workflow graph and editor correctness (foundation)

- [x] [Task 01 — Make the new-repository default workflow a real gated pipeline](../.scratch/audit-fixes/issues/01-default-workflow-pipeline.md)
- [x] [Task 02 — The workflow editor cannot panic or offer edits on an empty/unparsed graph](../.scratch/audit-fixes/issues/02-workflow-editor-empty-graph-safety.md)
- [x] [Task 03 — A spent loop budget or edge finding never lies to the run](../.scratch/audit-fixes/issues/03-edge-budget-and-findings.md)
- [x] [Task 04 — Ambiguous edges and shared repair steps are refused before a run](../.scratch/audit-fixes/issues/04-ambiguous-edges-and-repair-ownership.md)
- [x] [Task 05 — Step fields are validated for their kind and gates stay inside the measured tree](../.scratch/audit-fixes/issues/05-step-field-validation-and-confinement.md)

### Checkpoint: Foundation (after Tasks 01–05)

- [x] `cargo test --locked -p warp-flow-core` passes
- [x] `cargo test --locked -p warp-flow` passes
- [x] The default-workflow probe proves the resolved chain, both human gates,
      the cleanup chain and the review loop; the zero-step/unparsed editor
      probes pass; the new validation tests pass
- [x] `git diff` reviewed against the AGENTS.md invariants
- [x] Human review of Checkpoint 1 before Phase 2 starts

### Phase 2 — Merge and run-state integrity

- [x] [Task 06 — A merge resolves a task only when it landed a commit](../.scratch/audit-fixes/issues/06-merge-lands-commit-before-resolve.md)
- [x] [Task 07 — Merge refuses a worktree or main checkout it did not measure](../.scratch/audit-fixes/issues/07-merge-verifies-measured-tree.md)
- [x] [Task 08 — Merge's named repair steps continue and receive answers like normal steps](../.scratch/audit-fixes/issues/08-merge-repair-turn.md)
- [x] [Task 09 — Terminal run records cannot be resumed or restarted through another surface](../.scratch/audit-fixes/issues/09-terminal-runs-stay-closed.md)
- [x] [Task 10 — The attempt budget is recorded and survives resume and retry](../.scratch/audit-fixes/issues/10-attempt-budget-persists.md)

### Checkpoint: Merge and resume (after Tasks 06–10)

- [x] `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow` pass
- [x] Merge probes cover duplicate-patch rebase, no-op merge, crash
      reconciliation, push on reconciliation and post-gate dirty tree/main
      checkout; host/CLI probes cover terminal refusal and budget persistence
- [x] No task can be resolved without a merged commit; no terminal record can
      be driven
- [x] Human review of Checkpoint 2 before Phase 3 starts

### Phase 3 — Artifact, question and door contracts

- [x] [Task 11 — Declared artifacts and verdicts are enforced before a step advances](../.scratch/audit-fixes/issues/11-artifacts-and-verdict-enforced.md)
- [x] [Task 12 — Session questions are read at the prompt's path and malformed asks fail loudly](../.scratch/audit-fixes/issues/12-session-question-protocol.md)
- [x] [Task 13 — A transport failure is not a session's own `blocked` report](../.scratch/audit-fixes/issues/13-transport-errors-not-step-blocked.md)
- [x] [Task 14 — A run waits instead of blocking while warp-agent's door is unavailable](../.scratch/audit-fixes/issues/14-door-unavailable-waits.md)
- [x] [Task 15 — Door client cleans up failed sessions and cannot finish a turn on a stale event](../.scratch/audit-fixes/issues/15-door-session-lifecycle.md)

### Checkpoint: Contracts (after Tasks 11–15)

- [x] Both test suites and the door/run/merge probes pass
- [x] Missing artifacts/verdicts, malformed asks, transport errors, an
      unavailable door and failed-session cleanup all have tests
- [x] Human review of Checkpoint 3 before Phase 4 starts

### Phase 4 — App truth, editor completion and tooling

- [x] [Task 16 — A repository added by a subfolder runs and edits at its git root](../.scratch/audit-fixes/issues/16-subfolder-repository-root.md)
- [x] [Task 17 — The run screen stops showing a resolved session question as waiting](../.scratch/audit-fixes/issues/17-answered-question-ui-state.md)
- [x] [Task 18 — An answer draft belongs to one run question](../.scratch/audit-fixes/issues/18-answer-draft-scope.md)
- [x] [Task 19 — Pausing a waiting run is visible and the answer footer is honest](../.scratch/audit-fixes/issues/19-pause-waiting-coherence.md)
- [x] [Task 20 — Workflow saves append revisions from the file on disk](../.scratch/audit-fixes/issues/20-workflow-save-revision.md)
- [x] [Task 21 — Task & diff and Artifacts show the workflow the run actually uses](../.scratch/audit-fixes/issues/21-diff-and-artifacts-use-run-workflow.md)
- [x] [Task 22 — Artifacts refuse edits while another process drives the run](../.scratch/audit-fixes/issues/22-artifacts-external-driver-readonly.md)
- [x] [Task 23 — The version check covers path-dependency manifests](../.scratch/audit-fixes/issues/23-version-check-path-dependencies.md)
- [x] [Task 24 — The bump gate cannot fail after its commit and uses a portable interpreter](../.scratch/audit-fixes/issues/24-bump-script-post-commit-safety.md)
- [x] [Task 25 — An edge's `on_exhausted` can be authored in the workflow editor](../.scratch/audit-fixes/issues/25-on-exhausted-editor.md)

### Checkpoint: App and tooling (after Tasks 16–25)

- [x] Both test suites plus the affected app probes pass (`workflow_probe`,
      `new_run_probe`, `run_probe`, `diff_probe`, `artifacts_probe`,
      `bump_probe`)
- [x] Automated probes cover the manual-check path: subfolder repo run and
      workflow editor, default workflow chain/gates, paused answer flow,
      pinned vs template-backed Task & diff (visual spot-check remains part of
      the final human review)
- [x] Human review of Checkpoint 4 before Phase 5 starts

### Phase 5 — Documentation and close-out

- [x] [Task 26 — The graph and loop ADRs state the contracts the code enforces](../.scratch/audit-fixes/issues/26-adr-graph-record-sync.md)
- [x] [Task 27 — The run, merge and question ADRs state the contracts the code enforces](../.scratch/audit-fixes/issues/27-adr-run-record-sync.md)
- [x] [Task 28 — The door, bump and security ADRs and the ADR index match reality](../.scratch/audit-fixes/issues/28-adr-door-and-bump-record-sync.md)
- [x] [Task 29 — README, GLOSSARY and shipped skills match the implemented behaviour](../.scratch/audit-fixes/issues/29-user-docs-and-skill-sync.md)
- [x] [Task 30 — Remove stale user-visible claims and the retired suite-template probe](../.scratch/audit-fixes/issues/30-stale-copy-and-retired-probe-cleanup.md)

### Checkpoint: Complete

- [x] `cargo fmt --all --check` and
      `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check` pass
- [x] `cargo clippy --locked --all-targets -- -D warnings` and the same for
      `-p warp-flow-core` pass
- [x] `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow` pass
- [x] Every tracker ticket is `resolved`; no `tasks/plan.md` or
      `tasks/todo.md` checkbox remains open
- [x] Human review and approval before merge/deploy

## Risks and Mitigations

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Changing a test that codified the old (wrong) behaviour hides intent | Medium | Every changed test names the ADR/invariant it now enforces; Task 03/06/08/11 call out the specific tests to replace |
| Merge record reordering regresses crash recovery | High | Keep reconciliation idempotent and add duplicate-patch, no-op merge, crash and push probes before changing the ordering |
| A waiting door phase confuses the UI or makes runs un-startable | Medium | Typed availability outcome, Host/action tests, a note naming the door; only pre-session unavailability waits |
| Artifact enforcement rejects valid existing workflows/tests | Medium | Check only declared `produces`; allow no verdict edge to mean no verdict check; update the one lenient test |
| Schema/front-matter additions break old records | Low | `max_attempts` is additive; old records without it fall back to the default; tests cover both |
| Documentation tasks drift from answered decisions | Medium | Phase 5 runs after code and after Open Questions are closed; ADR status lines are the single decision record |
| Tasks sharing `run/graph.rs`, `run/steps.rs`, `graph.rs` or probe files conflict | Medium | Dependencies and checkpoints in this plan keep the shared-file tasks sequential; parallel work is limited to disjoint files |

## Resolved at plan approval (2026-12-19)

1. **Unrecognised answer:** blocking retained; no code change. ADR-0023 and
   the question UX/skills are amended to state it (D8).
2. **ADR-0010:** pinned-at-start is accepted and the ADR is amended; live
   reload plus author/reason revision metadata remains a future feature.
3. **Two version writers:** current behaviour stays, no code change; ADR-0019
   records it (D9).
4. **Merge repair-step question status:** D3 confirmed (block with a repair
   per ADR-0025).
5. **Default graph gate commands:** D4 confirmed (generic commands, not this
   repository's app+core commands; merge names no disabled repair steps).
6. **`flow gc`, `pr` merge mode, `select`/`multi`/`text` question kinds:**
   documented as future/not implemented; out of this plan.
7. **ADR amendment convention:** D6 confirmed (amend accepted ADRs in place
   and update the ADR index).

## Parallelization Opportunities

- **Safe to parallelize after Checkpoint 1:** the merge stream (Tasks
  06 → 07 → 08) and the resume stream (Tasks 09 → 10) touch disjoint files;
  Task 23/24 and the independent app views (17, 18, 21) can also start.
- **Safe to parallelize after Checkpoint 4:** Tasks 26, 27 and 28 touch
  disjoint ADR files; Task 30 is independent of the ADR sweep; Task 29 waits
  for 26–28.
- **Must stay sequential:** 01 → 02 (shared helpers/probe); 04 → 05 (shared
  `graph.rs`); 11 → 12 → 13 → 14 → 15 (shared `run/graph.rs`/`run/steps.rs`/
  door); 18 → 19 and 18 → 22 (shared window/run UI); 23 → 24 (shared bump
  probe); 26/27/28 → 29 (ADR decisions before the prose); all of 26–30 after
  the code tasks they describe.
- **Coordination needed:** any task touching `run/graph.rs` (03, 09, 10, 11),
  `graph.rs` (04, 05, 20), `workflow.rs` (02, 16, 20), `door.rs` (05, 14, 15)
  or a shared probe file; the tracker dependencies encode the ordering.
- **Out of scope for parallel work:** the ADR-0026 security boundary requires
  a separate cross-repository plan with warp-agent.

## Out of Scope (recorded, not planned here)

See `.scratch/audit-fixes/spec.md` for the audit items deferred with reasons:
ADR-0026 sandbox/confinement, ADR-0010 live revision implementation,
two-writer bump policy, `pr` mode, `flow gc`, non-approve question kinds,
non-UTF-8 paths, linked-worktree lock sharing, resume with an edited pinned
workflow, pane navigation on non-Run tabs, nested-repository guard asymmetry,
UI-thread I/O cleanup, pasted-image MIME sniffing, `wontfix` pill label and
the `ping` `version` field debate.
