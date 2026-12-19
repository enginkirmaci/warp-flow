# 15: Door client cleans up failed sessions and cannot finish a turn on a stale event

**Status:** resolved
**Category:** bug
**Blocked by:** 14

## What to build

- After `harness create` succeeds, any later error (send_prompt, await_idle
  connection close, transcript failure) must:
  - best-effort interrupt/cancel the harness session;
  - still leave a `SessionRecord` with a failed/error status for the
    scheduler to write;
  - unsubscribe the session subscription before returning.
- Drain/ignore session events that predate the prompt: after the narrow
  subscription, before `send_prompt`, discard queued frames for the new
  session so an initial `session-status idle`/`error` emitted at creation
  cannot complete the turn before the prompt is answered. (Do not discard
  the prompt's own answer.)
- Handle a door `subscribe-overflow` push explicitly: resubscribe and
  reconcile, or fail the attempt with a repair naming the lost stream —
  never wait out the silence/turn ceiling for an `idle` that will not come.

## Where it lives

- `crates/warp-flow-core/src/door.rs` — `run_step`, `await_idle`,
  `reader_loop`/event routing
- `crates/warp-flow-core/tests/door_probe.rs` — fake door tests for error
  after create, pre-prompt idle, subscribe-overflow, interrupt observation

## Done when

- [x] A fake door that errors after create observes an `interrupt`/cancel
      request and the runner records a failed `sessions/…md` for the step.
- [x] A fake door that pushes `idle` at create (before the prompt) does not
      finish the step before the prompt's own answer arrives.
- [x] A `subscribe-overflow` push either re-subscribes and continues or makes
      the step fail quickly with a repair naming the lost stream; it never
      waits out the full silence budget.
- [x] `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow-core --test door_probe` pass.

## Dependencies

- Task 14 — same door error path and fake-door test fixture.

## Estimated scope

Medium — 2–3 files.

## Comments

- 2026-12-19: post-create errors now best-effort interrupt the session, leave
  a failed SessionRecord and unsubscribe; pre-prompt events are drained so an
  initial idle cannot finish the turn early; `subscribe-overflow` fails the
  attempt quickly. door_probe (15 tests) and core/app suites pass.
