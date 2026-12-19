# Audit remediation — task list

Plan approved 2026-12-19; tracker tickets are `ready-for-agent`.

Plan: [`plan.md`](plan.md) · Spec:
[`.scratch/audit-fixes/spec.md`](../.scratch/audit-fixes/spec.md) · Tracker:
`.scratch/audit-fixes/issues/` (one ticket per task).

## Phase 1 — Workflow graph and editor correctness

- [x] [01 — Default workflow is a real gated pipeline](../.scratch/audit-fixes/issues/01-default-workflow-pipeline.md)
- [x] [02 — Editor safe on empty/unparsed graph](../.scratch/audit-fixes/issues/02-workflow-editor-empty-graph-safety.md)
- [x] [03 — Spent loop budget / edge findings never lie](../.scratch/audit-fixes/issues/03-edge-budget-and-findings.md)
- [x] [04 — Ambiguous edges and shared repair steps refused](../.scratch/audit-fixes/issues/04-ambiguous-edges-and-repair-ownership.md)
- [x] [05 — Step fields validated and gates confined](../.scratch/audit-fixes/issues/05-step-field-validation-and-confinement.md)

### Checkpoint 1 (after 01–05)
- [x] `cargo test --locked -p warp-flow-core` passes
- [x] `cargo test --locked -p warp-flow` passes
- [x] Default-workflow, zero-step editor and validation probes pass
- [x] `git diff` reviewed
- [x] Human review of Checkpoint 1 before Phase 2

## Phase 2 — Merge and run-state integrity

- [x] [06 — Merge resolves only a landed commit](../.scratch/audit-fixes/issues/06-merge-lands-commit-before-resolve.md)
- [x] [07 — Merge verifies the measured tree](../.scratch/audit-fixes/issues/07-merge-verifies-measured-tree.md)
- [x] [08 — Merge repair steps continue and receive answers](../.scratch/audit-fixes/issues/08-merge-repair-turn.md)
- [x] [09 — Terminal runs stay closed](../.scratch/audit-fixes/issues/09-terminal-runs-stay-closed.md)
- [x] [10 — Attempt budget persists across resume/retry](../.scratch/audit-fixes/issues/10-attempt-budget-persists.md)

### Checkpoint 2 (after 06–10)
- [x] `cargo test --locked -p warp-flow-core` passes
- [x] `cargo test --locked -p warp-flow` passes
- [x] Merge/host/CLI probes pass; duplicate-patch, crash, terminal and budget tests pass
- [x] Human review before Phase 3

## Phase 3 — Artifact, question and door contracts

- [x] [11 — Artifacts and verdicts enforced](../.scratch/audit-fixes/issues/11-artifacts-and-verdict-enforced.md)
- [x] [12 — Session questions read at the prompt path](../.scratch/audit-fixes/issues/12-session-question-protocol.md)
- [x] [13 — Transport errors are not step `blocked`](../.scratch/audit-fixes/issues/13-transport-errors-not-step-blocked.md)
- [x] [14 — Door unavailable waits](../.scratch/audit-fixes/issues/14-door-unavailable-waits.md)
- [x] [15 — Door session lifecycle cleanup](../.scratch/audit-fixes/issues/15-door-session-lifecycle.md)

### Checkpoint 3 (after 11–15)
- [x] Both suites and door/run/merge probes pass
- [x] Artifact, malformed-ask, transport, door-wait and session-cleanup tests pass
- [x] Human review of Checkpoint 3 before Phase 4

## Phase 4 — App truth, editor completion and tooling

- [x] [16 — Subfolder repository root](../.scratch/audit-fixes/issues/16-subfolder-repository-root.md)
- [x] [17 — Answered question no longer shows waiting](../.scratch/audit-fixes/issues/17-answered-question-ui-state.md)
- [x] [18 — Answer draft scoped to one question](../.scratch/audit-fixes/issues/18-answer-draft-scope.md)
- [x] [19 — Pause-while-waiting is visible](../.scratch/audit-fixes/issues/19-pause-waiting-coherence.md)
- [x] [20 — Workflow save revises from disk](../.scratch/audit-fixes/issues/20-workflow-save-revision.md)
- [x] [21 — Diff/Artifacts use the run's workflow](../.scratch/audit-fixes/issues/21-diff-and-artifacts-use-run-workflow.md)
- [x] [22 — Artifacts read-only under another driver](../.scratch/audit-fixes/issues/22-artifacts-external-driver-readonly.md)
- [x] [23 — Version check covers path-dependency manifests](../.scratch/audit-fixes/issues/23-version-check-path-dependencies.md)
- [x] [24 — Bump script safe after commit / portable interpreter](../.scratch/audit-fixes/issues/24-bump-script-post-commit-safety.md)
- [x] [25 — `on_exhausted` editable in the workflow editor](../.scratch/audit-fixes/issues/25-on-exhausted-editor.md)

### Checkpoint 4 (after 16–25)
- [x] Both suites and `workflow_probe`, `new_run_probe`, `run_probe`, `diff_probe`, `artifacts_probe`, `bump_probe` pass
- [x] Probes cover: subfolder repo run + default workflow editor + paused answer flow + pinned vs template-backed Task & diff (visual spot-check in final human review)
- [x] Human review before Phase 5

## Phase 5 — Documentation and close-out

- [x] [26 — Graph and loop ADR record sync](../.scratch/audit-fixes/issues/26-adr-graph-record-sync.md)
- [x] [27 — Run, merge and question ADR record sync](../.scratch/audit-fixes/issues/27-adr-run-record-sync.md)
- [x] [28 — Door, bump and security ADR + index sync](../.scratch/audit-fixes/issues/28-adr-door-and-bump-record-sync.md)
- [x] [29 — README, GLOSSARY and skills sync](../.scratch/audit-fixes/issues/29-user-docs-and-skill-sync.md)
- [x] [30 — Stale copy and retired probe cleanup](../.scratch/audit-fixes/issues/30-stale-copy-and-retired-probe-cleanup.md)

### Checkpoint 5 (complete)
- [x] `cargo fmt --all --check` + core fmt check pass
- [x] `cargo clippy --locked --all-targets -- -D warnings` + core clippy pass
- [x] `cargo test --locked -p warp-flow-core` and `cargo test --locked -p warp-flow` pass
- [x] All tracker tickets `resolved`; no open checkbox in this file or the plan
- [x] Human review and approval before merge/deploy

## Decisions resolved at approval (2026-12-19)

- [x] Q1 unrecognised answer: blocking retained; ADR-0023/UX amended (D8)
- [x] Q2 ADR-0010: amend to pinned-at-start; live revisions stay future
- [x] Q3 two bump writers: keep current behaviour, document in ADR-0019 (D9)
- [x] Q4 merge repair-step question blocks per ADR-0025 (D3)
- [x] Q5 generic default gate commands; no merge repair names while disabled (D4)
- [x] Q6 `flow gc` / `pr` mode / select·multi·text questions are future-only
- [x] Q7 in-place ADR amendments + ADR index update (D6)
