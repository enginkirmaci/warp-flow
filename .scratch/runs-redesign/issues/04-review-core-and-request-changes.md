# 04: Review-action core and Request changes

**Status:** resolved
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

- [x] A valid Request changes sends only the selected task back along its
      review step's `verdict_changes` edge, consumes one edge round, records a
      durable finding file and includes it in the code prompt.
- [x] The review artifact is not rewritten; other tasks and the plan are
      untouched; the engine's edge/uncomplete/budget helpers are reused.
- [x] Each refusal mutates no files or in-memory completion state and names
      the missing condition in a sentence.
- [x] The action survives rebuilding the runner from `run.md` (resume).
- [x] No UI/host/network changes are made in this task.

## Verification

- [x] `cargo test --locked -p warp-flow-core --test review_probe`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: added the engine `review` module with read-only
  `eligibility(issue, task)` (`ReviewEligibility`/`RequestChangesEligibility`)
  and the durable `request_changes(issue, task, note)` action
  (`RequestChangesOutcome`/`RequestChangesApplied`). It checks open run, task,
  no open question, no merge started/landed/in flight, a completed per-task
  review step, its real review artifact and a remaining `verdict_changes` edge
  round; the trimmed-empty note is refused first. The accepted action writes the
  note as a numbered engine-owned finding under `findings/` and takes the edge
  through `Runner::take_edge`, reusing `Workflow::edge_span`,
  `uncomplete_span_in`, `edge_rounds_in` and `replay_run`; the shared replay
  was extracted from `load_run` so the read-only query and resumed scheduler
  see the same completion, attempt and `sent-back` state. The code prompt names
  a person's finding for the round it belongs to; the model's review artifact
  and other tasks are untouched. `tests/review_probe.rs` covers happy path,
  resume persistence, round-by-round budget spending, model/person shared
  budget, every listed refusal and merge started/landed/in-flight, asserting
  refusals leave the issue folder byte-for-byte unchanged. Verified:
  `cargo test --locked -p warp-flow-core --test review_probe` (13 passed),
  `cargo test --locked -p warp-flow-core` (all passed),
  `cargo test --locked -p warp-flow` (all passed), `cargo build --locked`,
  core clippy `-D warnings`, and both rustfmt invocations.
