# Step evidence and durable changes — task list

Plan: [`step-evidence-plan.md`](step-evidence-plan.md) · Spec: [`../../SPEC-step-evidence.md`](../../SPEC-step-evidence.md)

## Phase 1 — Durable references and diffs

- [x] 01 — Record base and merge commit references on the task file
- [x] 02 — Resolve task diffs from recorded refs and recover legacy merges

### Checkpoint: references and diffs
- [x] Both test packages pass; TaskDiff consumers compile
- [x] A merged task diff is non-empty without its branch/worktree

## Phase 2 — Evidence capture

- [x] 03 — Add the core evidence file format and writer
- [x] 04 — Scan evidence files into the run
- [x] 05 — Record timing and gate evidence for dispatched steps
- [x] 06 — Record evidence for inline harness and merge steps
- [x] 07 — Record question wait and answer evidence

### Checkpoint: evidence capture
- [x] Both test packages pass
- [x] A test run's `steps/` folder contains real gate and harness evidence

## Phase 3 — Surfaces

- [x] 08 — Show gate output, real durations and honest gaps in the Run record
- [x] 09 — Rail duration comes from recorded evidence
- [x] 10 — Changes uses the resolved diff and explains unavailable ones
- [x] 11 — Run changed files use the resolved diff and open Changes

## Phase 4 — Verification

- [x] 12 — End-to-end merged-run probe and spec close-out

### Checkpoint: Complete
- [x] Both full test suites pass
- [x] Both format checks and both clippy commands pass
- [x] Every task is checked and the spec is marked implemented
