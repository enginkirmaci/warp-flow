---
verdict: ready
---

# Review

Task 01 — the form attaches files and Create writes them. Branch
`agent/01-the-form-attaches-files-and-create-writes-the`, reviewed at
`570b74e` in its worktree against the task file, `spec.md` (acceptance
criteria 1–4 and 8) and the repository's `AGENTS.md`/ADRs.

## What I checked

**Spec.** Every bullet of the task's `What to build` is present:

- `NewRunForm.attachments` (`src/ui/new_run.rs:46`), empty in `open_new_run`
  (`:501`), and the struct/`error` doc comments say the form owns the request's
  files and that `error` covers both attach and create (`:35`–`:49`). The
  window's field comment matches (`src/ui/window.rs:287`–`:288`).
- `read_attachment` refuses a non-regular file after the folder refusal
  (`src/ui/new_run.rs:235`–`:239`) with exactly the sentence the task names;
  the folder sentence is unchanged (`:232`–`:234`).
- `attach_new_run_paths` (`:537`–`:564`) snapshots the form's names as `taken`,
  reads every path on `cx.background_executor()`, grows `taken` with each
  success in order, and detaches; it returns early when `new_run` is `None`.
  `adopt_new_run_attachments` (`:571`–`:588`) does nothing once the form
  closed, pushes the `Ok` outcomes in order, sets `error` to the refusals
  joined by a space or `None`, and notifies.
  `pick_new_run_attachments` (`:591`–`:608`) opens
  `cx.prompt_for_paths { files: true, directories: false, multiple: true,
  prompt: Some("Attach files") }`; `remove_new_run_attachment`
  (`:611`–`:618`) retains by name; `new_run_attachments_for_probe`
  (`:620`–`:632`) returns the strip's names in order.
- `create_new_run` takes one borrow of the form and passes
  `&form.attachments` (`:637`, `:643`); the `Err` arm still sets
  `form.error` (`:654`–`:658`).
- `render_new_run` puts the Attach files chip on the Request label row
  (`flow-new-run-attach`, `:699`–`:711`), the wrapping strip after the request
  area (`flow-new-run-attachments`, `:718`–`:728`), and one chip per file with
  the decoded image or `icons/icon-file.svg`, the name truncated at 200 px with
  its tooltip, and the remove control
  (`flow-new-run-attachment-remove-<name>`, role Button, aria label,
  `:865`–`:929`). The folder line and message line keep their places
  (`:729`–`:746`).
- The four `#[allow(dead_code)]` markers and the two comments that existed only
  because nothing called the reader, the cap and the decoded image are gone;
  no `#[allow(dead_code)]` is left in `new_run.rs`.
- The module doc gained its sentence about the files landing beside `spec.md`
  (`:9`–`:12`), `AGENTS.md:82`–`:85` and `README.md:61`–`:62` describe the
  copy, and `src/ui/window.rs:287`–`:288` the form.

**Correctness.** The metadata checks run before `fs::read` in the order the
task asked for — folder, then non-regular, then the 10 MiB cap read from
`metadata.len()` — so a FIFO or a device node cannot block a frame and an
oversized file is refused without touching its bytes. `Attachment` owns its
bytes (`Arc<Vec<u8>>`), so the source may move or vanish before Create. The
`taken` list is the form's current names plus each success in the same batch,
so two picked `shot.png` become `shot.png` and `shot-2.png` in attach order;
`create_issue`'s duplicate-name guard stays as the backstop for two batches
whose reads overlap. A batch with no refusals clears the message line; a Create error is
still shown on the same line. A form closed while a read is in flight adopts
nothing and spawns no second write.

**Tests.** `new_run_attaches_files_to_the_request`
(`tests/new_run_probe.rs:192`–`:317`) drives the real picker
(`flow-new-run-attach` → `did_prompt_for_paths` →
`simulate_path_prompt_response`), with a text file, a 1×1 RGBA PNG and a
folder; asserts the probe's list order, the strip and both chip bounds, the
folder's refusal on `flow-new-run-error`; removes `notes.txt`, asserts the
chip and its bounds are gone, re-attaches it after `shot.png`, asserts the
order is `["shot.png", "notes.txt"]` and the message line cleared; then Create
and asserts both files under `<issue>/attachments/` byte for byte (the PNG
included), the folder absent, and `spec.md` exactly in attach order. A
regression in the button, the strip, the remove path, the dedupe order or the
write fails a named assertion. The module's `a_non_regular_file_is_refused`
(`src/ui/new_run.rs:1256`) binds a `UnixListener` and asserts the non-regular
sentence, which no other refusal test could cover: a socket is a non-regular
file `fs::metadata` reports without blocking.

**Scope.** Commit `be6901d` widens the branch to `main`'s revision-3 readers
(`src/ui/graph.rs`, `crates/warp-flow-core/tests/template_probe.rs`) and the
docs that describe the close (`AGENTS.md`, `README.md`, `docs/adr/0021`,
`docs/plans/warp-flow.md`). The `test` gate was red on `main`'s `3763042`
before this branch's own diff, and it carries the same repair as task 03's
`f411713`: I diffed `agent/03-every-harness-step-is-told-about-the-requests`
against this branch and `graph.rs`, `template_probe.rs`, ADR-0021 and the plan
have no difference at all, so the merge cannot find the two repairs
disagreeing.
`.flow/workflow.toml` itself is untouched. The version moves
(`0.1.86` → `0.1.89`) are `.githooks/pre-commit`, not hand edits.

**Verification on the final tree `570b74e`.**

- `cargo fmt --all --check` and `cargo fmt --all --manifest-path
  crates/warp-flow-core/Cargo.toml --check` — clean
- `cargo clippy --locked --all-targets -- -D warnings` and the same for
  `-p warp-flow-core` — clean
- `cargo test --locked --test new_run_probe` — 3 passed, including the new
  scenario and both existing ones
- `cargo test --locked` — 110 lib tests plus every app probe pass
- `cargo test --locked -p warp-flow-core` — 234 lib tests plus every core
  probe pass, including both revision-3 template tests

## What I fixed

`README.md:5` still opened the pipeline as "write each task in its own
worktree, review it, run the repository's gates", revision 2's order, while
`be6901d` had brought the rest of README (the close) and the plan to revision
3 — so the branch's own docs disagreed about the one pipeline a reader meets
first. Swapped to "run the repository's gates, review it" in `570b74e`, the
same text task 03's branch carries as `b67752e`, so the two branches agree on
that line instead of conflicting.

## What remains

No findings for task 01.

One observation, outside this branch and deliberately not changed here:
`new_graph()` (`src/ui/screens/workflow.rs:3050`) still builds revision 2's
menu — `review` at `:3090` before the gates, `fmt`/`clippy` depending on
`["review"]` at `:3094`/`:3098`, no `approve-result` — while its own doc says
"The shape is this repository's own `.flow/workflow.toml`"
(`:3041`–`:3049`), which revision 3 ships as 14 steps in code → fmt → clippy →
test → review order with the result approval before the cleanup. The probe
that pins it (`tests/workflow_probe.rs:444`) asserts 13 steps, so it passes
and the gates never see the disagreement. It came in with `main`'s `3763042`,
before any task of this run, and repairing it is a separate change
(`new_graph()`'s step list and order, plus that probe) — not this task's
branch.
