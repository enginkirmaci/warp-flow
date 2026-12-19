# 05: Host review-action API

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 04
**Source:** [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Expose the engine's review action through `Host` as the only app-side writer:

- Add typed host methods for the read-only eligibility query and for Request
  changes (the other verbs land in Tasks 06–08). The real action runs in a host
  worker under the existing per-repository lock, prepares the run, invokes the
  core action and drives the run if the action says work should continue.
- If a worker is already actively driving the run/repository, refuse cleanly
  with a sentence (the UI can offer the action again after the run stops);
  do not race the engine or write a command file. Validation errors are
  returned; later engine/turn failures surface through the existing host
  snapshot/log path.
- Keep start/resume/retry/pause/abandon/answer behavior and error wording
  unchanged. Add a host probe for the Request-changes success, each refusal,
  eligibility and no-leaked-worker behavior using a scratch repo and a fake
  harness/driver.

## Acceptance criteria

- [ ] `Host` exposes typed eligibility and Request-changes methods; the
      action invokes the Task 04 core engine and returns a clear result.
- [ ] No app view or host command file writes `run.md` or task branches; the
      engine is the writer and the action survives restart.
- [ ] Actively driving runs are refused without racing the worker; existing
      host verbs keep their behavior and tests.
- [ ] `tests/review_actions_probe.rs` proves success, refusals, eligibility
      and worker cleanup; no network or model is used.

## Verification

- [ ] `cargo test --locked -p warp-flow --test review_actions_probe --test host_probe`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

## Where it lives

- `src/host.rs` — typed methods, worker action seam, eligibility wiring
- `tests/review_actions_probe.rs` (new)

## Dependencies

- 04 — engine Request-changes and eligibility API.

## Estimated scope

Medium — 2 files, host seam and probe.
