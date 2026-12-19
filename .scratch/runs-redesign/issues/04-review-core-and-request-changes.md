# 04: Review-action core and Request changes

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** None
**Source:** [`SPEC.md`](../../../SPEC.md), [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Add the engine-side review-action API and implement the first verb, Request
changes, without touching the UI or the host protocol:

- A new engine module (top-level `review` or `run/review`) exported by the
  crate, with a typed eligibility result for a run/task and an engine action
  API that operates on the pinned workflow and run record under the engine's
  rules. It must run in engine probes with real scratch repositories and fake
  harnesses.
- Request changes requires an open run, no open question, no merge
  started/landed/in flight, a selected task, a completed review step for that
  task with its real review artifact, and a declared `verdict_changes` edge
  whose round budget still has a round for that task. A non-empty note is
  mandatory.
- Persist the note as the round's durable finding for that task (engine-owned
  markdown under the issue folder) and name it in the next code attempt's
  prompt. Do not rewrite the model's review artifact. Send only that task back
  through the existing edge, consuming one round and un-completing the target
  and intervening per-task span through the existing workflow helpers.
- Refusals (missing edge/artifact, spent budget, empty note, question, merge or
  closed record) mutate nothing and return an actionable sentence. The action
  is recorded durably so a reconstructed runner/resume sees the same state.
- Add `crates/warp-flow-core/tests/review_probe.rs` (or module tests) covering
  the happy path, each refusal, budget accounting and persistence.

## Acceptance criteria

- [ ] A valid Request changes sends only the selected task back along its
      review step's `verdict_changes` edge, consumes one edge round, records a
      durable finding file and includes it in the code prompt.
- [ ] The review artifact is not rewritten; other tasks and the plan are
      untouched; the engine's edge/uncomplete/budget helpers are reused.
- [ ] Each refusal mutates no files or in-memory completion state and names
      the missing condition in a sentence.
- [ ] The action survives rebuilding the runner from `run.md` (resume).
- [ ] No UI/host/network changes are made in this task.

## Verification

- [ ] `cargo test --locked -p warp-flow-core --test review_probe`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

## Where it lives

- `crates/warp-flow-core/src/review.rs` (new; or `run/review.rs`)
- `crates/warp-flow-core/src/lib.rs` — module export
- `crates/warp-flow-core/src/run/steps.rs` — prompt includes the durable finding
- `crates/warp-flow-core/src/run/graph.rs` — only if shared edge helpers need exposure
- `crates/warp-flow-core/tests/review_probe.rs` (new)

## Dependencies

None.

## Estimated scope

Medium-large — engine module + prompt + probe; no UI.
