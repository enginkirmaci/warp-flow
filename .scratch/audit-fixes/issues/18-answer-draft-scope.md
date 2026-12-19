# 18: An answer draft belongs to one run question

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- The window-level answer input must not carry text from one run/question to
  another. Clear it (or key it by the question path) whenever the open run,
  the selected question, or the details pane changes, and on close.
- The question card must enable Answer only for text entered for the
  question currently shown.
- Add a probe that types an answer for one run's question, switches to
  another run/question, and proves the old draft is not shown or submitted.

## Where it lives

- `src/ui/window.rs` — `open_run`, `close_detail`, `open_section`,
  `prepare_run_body` (whatever resets `run_ui`)
- `src/ui/run.rs` — `submit_answer` and the question card field
- `tests/run_probe.rs` — answer probes

## Done when

- [x] Switching runs or questions clears/rekeys the field; no text from run A
      can be submitted as run B's answer.
- [x] Existing answer flows (approve yes/no, select, multi, text) still write
      the same files.
- [x] Verification: `cargo test --locked -p warp-flow --test run_probe` and
      `cargo test --locked -p warp-flow` pass.

## Dependencies

None.

## Estimated scope

Small — 3 files.

## Comments

- 2026-12-19: answer field (plus multi picks/details) is keyed to the current
  question path and cleared on run/question change/close; the question card
  only enables Answer for that question. run_probe proves run A's draft cannot
  reach run B and is gone after close/reopen.
