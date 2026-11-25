# 03: Every harness step is told about the request's attachments

**Status:** ready-for-agent
**Category:** enhancement
**Blocked by:** None
**Branch:** agent/03-every-harness-step-is-told-about-the-requests

## What to build

The engine side of the decision: a harness session is handed the request's
attachments as declared inputs, not left to discover them. `Run::prompt`
already composes the skill document and the step's inputs into one text
(ADR-0008); this adds the attachment list to that text, so the analyze, code,
review, conflict, gate-fix and summary sessions all read it — they share this
one function.

In `crates/warp-flow-core/src/run.rs`, `fn prompt` (`:2717`): after the header's
"The issue folder is …" line (the `let mut prompt = format!(...)` at
`:2718`–`:2726`), before the `if let Some(skill)` block at `:2727`, insert:

- `let attachments = crate::artifact::attachments(&self.issue);` (the reader on
  `main`: the folder's files in name order);
- when it is not empty, one sentence built from
  `self.issue.join(crate::artifact::ATTACHMENTS_DIR).display()` and the file
  names in backticks, comma-separated:

  ```
  The request's attachments are in `<issue>/attachments`: `a.png`, `b.txt`. Read them as inputs for this step.
  ```

- nothing at all when the issue has no attachments, so a run created before
  this feature reads exactly as it does today.

The list comes from the folder, not from `spec.md`'s `## Attachments` section:
analyze rewrites `spec.md`, and a file a person drops into `attachments/` by
hand is named too.

Do not touch `artifact.rs` (the reader and the folder name are already there),
any skill document, or the door: the files stay in the issue folder and the
prompt names them.

Tests, in `run.rs`'s `mod tests` (`:3445`), using the module's existing helpers
— `issue(&dir)` (`:3462`), `workflow(...)` (`:3456`),
`FakeHarness::new().script("analyze", Scripted::Done { .. })`,
`RunnerConfig::new(&issue, workflow, harness)` and `runner.harness().calls()`,
following `the_prompt_carries_the_step_skill_document` (`:3621`–`:3656`):

- `the_prompt_names_the_requests_attachments`: write `attachments/notes.txt` and
  `attachments/shot.png` under the issue folder, run a one-step `analyze`
  workflow, and assert the first call's prompt contains
  `issue.join("attachments").display().to_string()`, `notes.txt`, `shot.png`
  and "Read them as inputs for this step";
- `a_prompt_without_attachments_names_none`: the same run with no
  `attachments/` folder — the prompt does not contain
  "The request's attachments".

## Where it lives

- `crates/warp-flow-core/src/run.rs` — `prompt` `:2717`–`:2881` (the header at
  `:2718`–`:2726`, the skill document pushed at `:2727`–`:2740`); the tests
  module at `:3445`, its `workflow` helper `:3456`, its `issue` helper `:3462`,
  and the pattern `the_prompt_carries_the_step_skill_document` `:3621`–`:3656`.
- `crates/warp-flow-core/src/artifact.rs` — `ATTACHMENTS_DIR` `:510` and
  `attachments()` `:519` (read, not changed).
- `README.md` `:114`–`:118` (the paragraph on what a harness session is told):
  one sentence saying the prompt names the request's attachments when the issue
  folder has them.

## Done when

- `cargo test --locked -p warp-flow-core` passes, including
  `the_prompt_names_the_requests_attachments` and
  `a_prompt_without_attachments_names_none`, and the existing prompt tests
  (`the_prompt_carries_the_step_skill_document`, the task/findings ones) still
  pass unchanged.
- `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`
  and `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
  pass.
- No file outside `crates/warp-flow-core/src/run.rs` and `README.md` changes.
