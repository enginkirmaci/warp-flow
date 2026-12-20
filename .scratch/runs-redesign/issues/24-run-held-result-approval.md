# 24: Run held-result approval action

**Status:** resolved
**Category:** enhancement
**Blocked by:** 08, 18, 23
**Source:** [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md), [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Surface the durable held-result state on the Run page:

- In the Run state focus (`src/ui/run.rs`), when the scanned run is Blocked and
  the durable held marker is set, show "The result is on hold" with the real
  reason and an **Approve result** primary action. Do not show it for an
  ordinary block, a failed gate, a question or a cleaned-up/closed run.
- The action opens the shared confirmation modal from Task 23; confirm calls
  `Host::approve_held_result` (Task 08) exactly once, shows errors, and waits
  for the scan. It is not a new question and must not re-enable a `no` as if
  it were approval; no duplicate answer path is added.
- Add a Run workspace probe for held state rendering/eligibility (and normal
  blocked state not showing it), the shared modal, host call, and scan-driven
  transition; update any `run_probe`/`actions_probe` expectations for the held
  wording.

## Acceptance criteria

- [x] Only a scanned held result shows "The result is on hold" with Approve
      result; ordinary blocks and non-held runs never show it.
- [x] Approve opens the shared confirmation, calls the held host action once,
      surfaces errors and waits for the scan; no new question is written.
- [x] The Run and Changes held actions share the same host path and modal.
- [x] Run workspace/actions probes cover held vs ordinary blocked; existing
      state-focus actions are unchanged.

## Verification

- [x] `cargo test --locked -p warp-flow --test run_workspace_probe --test actions_probe`
- [x] `cargo test --locked -p warp-flow --test changes_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/run.rs`
- `src/ui/review_modal.rs` (reuse)
- `tests/run_workspace_probe.rs`
- `tests/actions_probe.rs` (only if held wording/expectations change)

## Dependencies

- 08 — engine/host held-result approval.
- 18 — Run workspace/state focus.
- 23 — shared review confirmation modal.

## Estimated scope

Small — 3–4 files, held focus + modal reuse + probes.

## Comments

- 2026-12-20: implemented the Run held-result action without adding a second
  answer path. `src/ui/run.rs` adds `is_held()` (`run.held_result &&
  run.status.is_blocked() && run.question.is_none()`), so the held focus is
  entered only for a scanned, still-open, blocked held result; terminal records
  are handled by the landed/closed focus first, an open question by the waiting
  card, and an ordinary block/failed gate by the existing blocked card. The
  new held focus (`flow-run-held`) shows "The result is on hold"
  (Status), the engine's real reason from `Run::stop_reason` (with a truthful
  fallback when the record carries no stop note), and the filled primary
  **Approve result** (`flow-run-approve-result`); the head no longer duplicates
  the blocked plan's Resume/Retry for a held run. The action queries the host's
  run-scoped `held_result_eligibility` and opens the shared Task 23 modal via
  `FlowApp::open_held_result_modal` / `ReviewModalRequest::approve_held`; its
  confirm path is the one shared `Host::approve_held_result` dispatch, keeps
  errors in the modal, and waits for the scan. `held_approval_pending` hides
  the action and shows "Approval sent; waiting for the next scan." until the
  scan clears the marker, and is reset on a run switch or a scan that is no
  longer held. Removed the now-unused `allow(dead_code)` seams in
  `src/ui/review_modal.rs`; no new question/answer route was added.

  `tests/run_workspace_probe.rs` gained a committed held fixture, a probe host
  whose continuation driver stops immediately, and four scenarios: the held
  focus + shared modal + real cleanup scope + single host approval (durable
  `held result approved`, gate `done`, marker cleared, earlier `no`/consumed
  question untouched, no new question, no cleanup row) + scan-driven return to
  the ordinary blocked focus; a host refusal (open question appearing before
  confirm) staying in the modal as the engine's sentence with no mutation and
  a no-op Cancel; an open question outranking a stale held marker; and a
  cleaned-up closed record with a stale marker never offering the approval.
  Existing blocked/waiting/landed probes now also assert the held focus and
  action are absent. `run_probe`/`actions_probe` needed no expectation updates
  (no held fixtures/wording existed there; ordinary state-focus behavior is
  unchanged).

  Verification: `cargo test --locked -p warp-flow --test run_workspace_probe
  --test actions_probe` (18 + 9 passed), `cargo test --locked -p warp-flow
  --test changes_probe` (21 passed), full `cargo test --locked -p warp-flow`
  (all probes + 217 lib unit tests passing), `cargo test --locked -p
  warp-flow-core` (323 unit tests + all core probes passing), `cargo build
  --locked`, `cargo fmt --all --check`, and `cargo clippy --locked
  --all-targets -- -D warnings` all pass; only the pre-existing
  `.cargo/config.toml` path-override warnings remain.
