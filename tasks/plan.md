# Implementation Plan: Step evidence and durable changes

Source spec: SPEC-step-evidence.md

## Overview

Make a finished warp-flow run explain itself after merge and cleanup: record
the task's base and merge commits, compute Changes diffs from those references,
write a durable per-step evidence file with real timings and the gate's last
20 output lines, scan that evidence into the run, and surface it in the Run
record, Steps rail and Changes with honest gaps where older runs recorded
nothing.

The completed runs-redesign plan is archived at
`tasks/archive/runs-redesign-plan.md`; this plan replaces it.

## Architecture Decisions

- **D1 — Evidence is one markdown file per step/task, latest attempt.** Written
  by the scheduler at `steps/<step>[-task-NN].md`, the same naming shape as
  sessions. Earlier attempts remain in `run.md`, repairs and sessions; the
  evidence file is the latest attempt's receipt, not a second database.
- **D2 — Gate evidence keeps the 20-line tail on pass and fail.** `GateOutcome`
  carries the tail for a passing gate too; the scheduler writes command, exit
  code, real `took`/measured duration and the tail. Full logs stay out.
- **D3 — Task references are durable markdown fields.** `**Base:**` is recorded
  when the task worktree is first created; `**Merged:**` when the merge lands.
  Both are validated SHAs and preserve the rest of the task file.
- **D4 — One diff resolver, two different facts.** `TaskDiff::exists` keeps
  meaning "the branch ref exists" (review/cleanup code relies on it). A new
  availability reading plus `note` says whether a diff could be read and why
  not. The resolver prefers recorded base→merged, then base→branch, then
  legacy `main...branch`, with merge-commit recovery for a legacy merged
  branch.
- **D5 — Evidence is best effort like sessions.** A failed evidence write is
  logged, not turned into a failed step; the UI shows the honest gap.
- **D6 — UI derives timing from recorded durations only.** The old
  timestamp-span duration is removed from the rail and record header; a missing
  duration is a sentence or omitted, never a fabricated number.
- **D7 — Deep link is one history step.** Opening a changed file in Changes
  pushes history once, selects the task and file in `ViewState`, and opens the
  Changes tab.
- **D8 — Existing tests are updated, not weakened.** Probes that seeded
  timestamp spans now seed evidence; new probes assert the honest gap and the
  merged-run deep link.

## Task List

### Phase 1 — Durable references and diffs

- [ ] **Task 01 — Record base and merge commit references on the task file**
  - Acceptance: optional `**Base:**`/`**Merged:**` parse as validated SHAs and
    malformed values fail; worktree creation records `Base` before `Branch`;
    merge and `already merged` record `Merged`; existing task-file bytes are
    preserved.
  - Verify: focused core tests plus `cargo test --locked -p warp-flow-core`
    and `cargo test --locked -p warp-flow`.
  - Files: `crates/warp-flow-core/src/artifact.rs`,
    `crates/warp-flow-core/src/worktree.rs`,
    `crates/warp-flow-core/src/run/steps.rs`,
    `crates/warp-flow-core/src/run/merge.rs`.
  - Dependencies: none.

- [ ] **Task 02 — Resolve task diffs from recorded refs and recover legacy merges**
  - Acceptance: base→branch, base→merged after branch deletion, and legacy
    `main...branch` all work; a legacy merged branch recovers its merge commit;
    an unavailable diff carries a note; `exists` still means branch ref exists;
    `TaskDiff`'s base label names a recorded base commit.
  - Verify: focused diff tests plus both test packages.
  - Files: `crates/warp-flow-core/src/diff.rs`,
    `src/ui/changes_model.rs` (test fixture), `src/ui/task_read.rs` tests if
    needed.
  - Dependencies: Task 01.

### Checkpoint: references and diffs

- [ ] Both test packages pass; TaskDiff consumers compile.
- [ ] A merged task diff is non-empty without its branch/worktree.

### Phase 2 — Evidence capture

- [ ] **Task 03 — Add the core evidence file format and writer**
  - Acceptance: `StepEvidence` writes/reads the documented front matter and
    body; one step/task path; gate output round-trips after its heading;
    optional fields omitted when absent; atomic write.
  - Verify: focused `evidence` unit tests; core tests.
  - Files: `crates/warp-flow-core/src/evidence.rs` (new),
    `crates/warp-flow-core/src/lib.rs`.
  - Dependencies: none.

- [ ] **Task 04 — Scan evidence files into the run**
  - Acceptance: `Run` carries the scanned `steps/` evidence; bad files are a
    note, not a failed scan; evidence does not enter Documents; fixtures in UI
    unit tests compile.
  - Verify: store tests + `cargo test --locked -p warp-flow`.
  - Files: `src/store/model.rs`, `src/store/reads.rs`, `src/store/scan.rs`,
    `src/store.rs`, and existing `Run` test constructors.
  - Dependencies: Task 03.

- [ ] **Task 05 — Record timing and gate evidence for dispatched steps**
  - Acceptance: passing and failing gates write an evidence file with exit
    code, real duration and 20-line tail; dispatched harness attempts write
    measured duration and session id; door waits write no attempt evidence;
    workers still write nothing to the issue folder.
  - Verify: new runner tests in `run/steps/tests.rs` and `gate` tests; both
    packages.
  - Files: `crates/warp-flow-core/src/gate.rs`,
    `crates/warp-flow-core/src/run/steps.rs`,
    `crates/warp-flow-core/src/run/session.rs`.
  - Dependencies: Task 03.

- [ ] **Task 06 — Record evidence for inline harness and merge steps**
  - Acceptance: the merge's inline repair harness attempts record measured
    duration and session id; a merge records its duration and landed commit;
    failed inline attempts record their outcome.
  - Verify: focused merge/runner tests; both packages.
  - Files: `crates/warp-flow-core/src/run/steps.rs`,
    `crates/warp-flow-core/src/run/merge.rs`.
  - Dependencies: Task 05.

- [ ] **Task 07 — Record question wait and answer evidence**
  - Acceptance: an asked question records when it was asked; answering writes
    evidence with `waited_ms` separate from active duration; held/answered
    outcomes are recorded; old question files without a start stamp degrade
    honestly.
  - Verify: focused question runner tests; both packages.
  - Files: `crates/warp-flow-core/src/run/session.rs`,
    `crates/warp-flow-core/src/run/steps.rs`.
  - Dependencies: Task 05.

### Checkpoint: evidence capture

- [ ] Both test packages pass.
- [ ] A test run's `steps/` folder contains real gate and harness evidence.

### Phase 3 — Surfaces

- [ ] **Task 08 — Show gate output, real durations and honest gaps in the Run record**
  - Acceptance: gate section shows exit code/duration and the 20-line output
    for pass and fail; header duration comes from evidence; missing evidence
    names the gap; question wait is shown separately; attempt list no longer
    uses the timestamp span.
  - Verify: `run_record_probe` and both packages.
  - Files: `src/ui/run_record.rs`, `src/ui/run.rs`,
    `tests/run_record_probe.rs`.
  - Dependencies: Tasks 04, 05, 07.

- [ ] **Task 09 — Rail duration comes from recorded evidence**
  - Acceptance: rail rows show the latest recorded duration per step/task;
    no evidence draws no fabricated span; existing rail probes updated.
  - Verify: `run_workspace_probe` and both packages.
  - Files: `src/ui/run_rail.rs`, `tests/run_workspace_probe.rs`.
  - Dependencies: Tasks 04, 05.

- [ ] **Task 10 — Changes uses the resolved diff and explains unavailable ones**
  - Acceptance: merged/cleaned tasks show their diff; base provenance names
    the recorded base; a `note` is rendered instead of "nothing to review";
    branch-existence checks still drive review scope.
  - Verify: `changes_probe` and both packages.
  - Files: `src/ui/screens/changes.rs`, `tests/changes_probe.rs`.
  - Dependencies: Tasks 02, 04.

- [ ] **Task 11 — Run changed files use the resolved diff and open Changes**
  - Acceptance: merged code step lists changed files; section and expanded
    file offer Open in Changes; clicking selects task/file and opens the
    Changes tab as one history step; unavailable diff shows its note.
  - Verify: `run_record_probe`, `changes_probe`; both packages.
  - Files: `src/ui/run_record.rs`, `src/ui/window.rs`,
    `tests/run_record_probe.rs` (and a probe helper if needed).
  - Dependencies: Tasks 08, 10.

### Phase 4 — Verification

- [ ] **Task 12 — End-to-end merged-run probe and spec close-out**
  - Acceptance: one probe seeds recorded base/merge, evidence with gate output
    and a duration, opens the Run record, opens Changes from a changed file,
    and asserts the diff; spec status updated; all documented checks pass.
  - Verify: the new/updated probe, both full test packages,
    `cargo fmt --all --check`, both documented clippy commands.
  - Files: `tests/run_record_probe.rs` (or a new probe),
    `SPEC-step-evidence.md`.
  - Dependencies: Task 11.

### Checkpoint: Complete

- [ ] Both full test suites pass.
- [ ] Both format checks and both clippy commands pass.
- [ ] Every task box in `tasks/todo.md` is checked; the spec is marked
      implemented.

## Risks and Mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| Evidence files break scanner or Documents tests | Medium | New `steps/` folder handled by the store reader only; Documents keeps its fixed folder set; test a bad evidence file is a note. |
| Changing `TaskDiff::exists` semantics breaks review eligibility | High | Keep `exists` as branch existence; add `diff_available` and update only display consumers. |
| Old tests rely on timestamp-span durations | Medium | Update probes to seed evidence or assert the honest gap; never keep the misleading span. |
| Base SHA recorded after commits exist | High | Record `Base` from the freshly created worktree HEAD before the branch line or any step runs; test a resumed worktree does not overwrite it. |
| Merge commit lost after cleanup | High | Resolve recorded `Merged` commit to base; core test deletes worktree and branch before reading the diff. |
| Gate pass tail regressions | Medium | `GateOutcome::Passed` carries the tail and `took`; update the few exhaustive matches and test both pass and fail. |

## Open Questions

Resolved for this implementation:

- Duration excludes human wait; question wait is `waited_ms`.
- Evidence is one latest-attempt file per step/task; previous attempts remain
  in run.md/repairs/sessions.
- Legacy merged-branch recovery is in scope; backfilling output/duration for
  old runs is not.
- Step evidence feeds Run/Changes only, not the Documents list.
- Deep link targets the file level for this version.
