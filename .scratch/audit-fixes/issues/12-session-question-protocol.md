# 12: Session questions are read at the prompt's path and malformed asks fail loudly

**Status:** resolved
**Category:** bug
**Blocked by:** 11

## What to build

- For a harness step, look for the question at the path(s) the prompt names
  (`questions/ask-<step>.md`, and `ask-<step>-task-NN.md` for a per-task
  step). If that file exists but cannot be parsed or lacks a required field
  (`kind: question`, `asked_by`, `state`, and `task:` for a per-task ask), the
  attempt fails with a repair naming the file and the defect — never a silent
  `Done`.
- Make the order of multiple ask files deterministic (file name/task number,
  not `read_dir` order); a planted numeric file must not outrank the real ask.
- Require per-task questions to match by front-matter `task:` or the
  prompt-named file name; remove the loose `body.contains("task NN")`
  fallback. A question about another task cannot be selected.
- Fix the prompt's question-protocol paragraph to name the per-task artifact
  via `artifact_name` (not raw `step.produces`), matching the earlier
  `Write the result to \`…\`` sentence.

## Where it lives

- `crates/warp-flow-core/src/run/session.rs` — `question_paths`,
  `open_question_from`, `question_in_state`
- `crates/warp-flow-core/src/run/steps.rs` — question prompt text
- `crates/warp-flow-core/src/run/session/tests.rs` — malformed/ordering/task
  tests
- `crates/warp-flow-core/src/run/steps/tests.rs` — prompt text assertion

## Done when

- [x] An ask file at the named path with a broken front matter, wrong
      `asked_by`, missing `state`, or wrong `kind` produces a failed attempt
      with a repair naming the file; no `done` row is recorded.
- [x] Two ask files for one step are read in a deterministic order, and a
      numeric file planted in `questions/` cannot outrank the named ask file.
- [x] A per-task question whose body mentions another task's number is not
      matched to that task.
- [x] A per-task harness prompt names `review-01.md` (or whatever artifact
      the step produces) in both the result and question paragraphs.
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

- Task 11 — shares the runner's Done/artifact path and tests.

## Estimated scope

Medium — 4 files.

## Comments

- 2026-12-19: harness asks are read from prompt-named paths
  (ask-<step>[-task-NN].md) with strict kind/asked_by/state/task validation,
  deterministic ordering and front-matter task matching (no body substring);
  malformed asks become failed attempts with repairs; the prompt names the
  per-task artifact. Tests updated; merge test fixtures use prompt-named asks.
