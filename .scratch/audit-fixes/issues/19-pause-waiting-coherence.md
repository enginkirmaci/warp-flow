# 19: Pausing a waiting run is visible and the answer footer is honest

**Status:** resolved
**Category:** bug
**Blocked by:** 18

## What to build

- Pausing a run that is waiting on a question (`Phase::Paused` with an open
  question) must be visible: the run's plan/state card must show the paused
  state and return **Resume** (and Abandon), not hide the pause behind the
  question card.
- The question card's footer must tell the truth for the phase: an answer
  resumes only when the host is in `Phase::Waiting`; while `Paused`, say the
  answer is recorded and Resume continues the run (or make the host resume
  in that case — choose one and test it).
- Keep `actions::plan` and the rendered cards in agreement; add plan unit
  tests for (`Waiting` + question, `Paused` + question) and a probe if the
  card copy changes.

## Where it lives

- `src/ui/actions.rs` — `plan`
- `src/ui/run.rs` — `render_state_card` / question footer
- `src/host.rs` — only if the chosen behaviour changes `answer`
- `tests/host_probe.rs` / `tests/actions_probe.rs` — whichever pins the
  behaviour

## Done when

- [x] After Pause on a waiting run, the plan offers Resume and the state card
      shows the paused state; no spinner or misleading "Answering resumes" copy.
- [x] An answer submitted while paused is either recorded (with truthful
      copy) or resumes the run by one tested, documented rule.
- [x] Existing pause/resume/answer probes still pass; new tests cover the
      waiting+paused combination.
- [x] Verification: `cargo test --locked -p warp-flow` passes.

## Dependencies

- Task 18 — shares the answer field/question card in `run.rs`.

## Estimated scope

Small/Medium — 3–4 files.

## Comments

- 2026-12-19: paused state takes precedence over the question-owned primary
  in `plan`; the state card stacks the paused note and shows a phase-truthful
  answer footer; host answer remains Recorded while paused and Resume
  continues. actions_probe/host_probe cover Waiting and Paused cases.
