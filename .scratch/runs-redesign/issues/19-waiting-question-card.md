# 19: Persistent waiting question and Open brief

**Status:** resolved
**Category:** enhancement
**Blocked by:** 18
**Source:** [`SPEC-run-workspace.md`](../../../spec/SPEC-run-workspace.md)

## What to build

Make the waiting question its own persistent card above the selected-step
detail:

- `src/ui/run_question.rs` (new) + `src/ui/run.rs`: when the run has an open
  question, render exactly one Waiting on you card above the step detail for
  every selected step. It contains only the real question title/explanation,
  options/controls, optional note, primary Answer, helper and Abandon. Gate
  stats/evidence/step record stay below, not inside the card.
- For engine approve questions, use two radio-choice cards with labels and
  consequences. For the shipped plan/result gates use the approved labels and
  CTAs (Approve the plan/Send back with notes; Approve the result/Hold the
  result); other approvals use neutral labels with real graph consequences.
  Require choosing a side; a note alone is not a valid approval. Write literal
  `yes`/`no` (case-insensitive engine contract) plus optional `: note`; never
  write "hold"/"send back"/"skip" as the answer. On failure show the host
  error; disable duplicate submission; wait for the scan.
- Open brief opens a centred read-only dialog with real planning evidence for
  plan gates and `summary.md`/changed files for result gates, naming real
  files and live provenance. ×, Esc, scrim, Close and Back close it through
  one history step; the footer offers Open in Documents via Task 17. Answers
  stay on the card. No answers in the modal.
- Keep the existing generic controls for non-approve question kinds as a
  fallback; do not add PR queue/structured options. Remove the old top state
  card question path and update `run_probe` question expectations plus a
  focused question/brief probe.

## Acceptance criteria

- [x] A waiting run shows one persistent question card above the selected step
      for every selection; the card has only the question, options, note,
      Answer, helper and Abandon; stats/evidence live below.
- [x] Approve questions require a side; the answer written is exactly yes/no
      plus optional note; plan/result copy and CTAs match the approved spec;
      host errors are shown and duplicate submits are blocked.
- [x] Open brief is read-only, shows real files/evidence, closes via one
      history step and can switch to Documents on the same real document.
- [x] No fixture PR/queue/options or unsupported intent words ship; generic
      fallback question kinds still work.
- [x] Question/brief probes and the rewritten `run_probe` pass.

## Verification

- [x] `cargo test --locked -p warp-flow --test run_probe`
- [x] `cargo test --locked -p warp-flow --test run_question_probe` (new)
- [x] `cargo test --locked -p warp-flow --test documents_probe`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/run.rs`
- `src/ui/run_question.rs` (new)
- `src/ui/window.rs` — overlay snapshot/history wiring
- `tests/run_probe.rs`
- `tests/run_question_probe.rs` (new, or workspace probe extension)

## Dependencies

- 18 — Run workspace frame and selection state.

## Estimated scope

Medium-large — 4–5 files, question semantics + modal + probes.

## Comments

- 2026-12-19: moved the waiting question and Open brief into
  `src/ui/run_question.rs` and kept exactly one persistence card above the
  selected-step detail for every rail selection; the old state-card question
  path and `details_for` rejection mode are gone. Engine approvals now render
  two radio-choice cards with real consequences, require a chosen side, and
  write literal `yes`/`no` plus an optional `: note`; the plan/result gates use
  the approved spec labels and CTAs (Approve the plan / Send it back with notes
  → Approve and start coding / Send back to analyze; Approve the result / Hold
  the result → Approve result / Hold the run), other approvals use neutral
  Approve/Reject labels with graph-derived consequences, host errors render
  inline, and an in-flight answer locks duplicate submissions until the scan
  closes the card. Open brief is a centred read-only dialog over the shared
  `document` and `task_read` readers (real spec/tasks/plan documents for the
  plan gate; `summary.md` and task-branch changed files with branch/base
  provenance for the result gate), closes through one history step via ×, Esc,
  scrim, Close or Back, and its footer opens the same real file in Documents.
  `window.rs` carries only the overlay identity in `ViewSnapshot`, the brief
  focus/read-generation and `answer_pending` answer state. Added
  `tests/run_question_probe.rs` (8 scenarios) and updated the approve
  expectations in `run_probe`, `screens_probe` and `actions_probe`.
  Verification: `cargo test --locked -p warp-flow --test run_probe` (14),
  `--test run_question_probe` (8), `--test documents_probe` (8), full
  `cargo test --locked -p warp-flow` and `cargo test --locked -p warp-flow-core`
  green, `cargo build --locked`, `cargo fmt --all --check`, and `cargo clippy
  --locked --all-targets -- -D warnings` pass (only the pre-existing unused
  `warpui-kit-picker` manifest warning).
