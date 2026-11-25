# Summary: the request carries attachments

Run `implement` revision 3, three tasks, all three merged. Nobody stopped the
run; the two failures it hit were repaired on the branch that caused them.
The engine commits the issue folder at its record points as the run goes;
`main` is 19 commits ahead of `origin/main` and nothing was pushed (every step
has `push = false`). The run is now at this `summary` step; `approve-result` and
`cleanup` have not run yet.

## What landed

- **01 — The form attaches files and Create writes them** (`42d3c5d`, feature
  `377ec78`). A person can now attach files to a New run request: an **Attach
  files** picker on the Request row, a wrapping chip strip with a thumbnail (or
  file glyph), a truncated name and a per-file remove, and Create copies the
  bytes into `.scratch/<slug>/attachments/` and lists them in `spec.md` under
  `## Attachments`. The picker reads on the background executor, refuses a
  folder, a non-regular file, an unreadable path and anything over 10 MiB with
  a sentence naming the file on `flow-new-run-error`, and de-duplicates names
  (`shot.png`, `shot-2.png`). Probes:
  `new_run_attaches_files_to_the_request` (`tests/new_run_probe.rs`) and a
  Unix-socket refusal test in `src/ui/new_run.rs`.
- **03 — Every harness step is told about the request's attachments**
  (`9b9f362`, feature `54c7db0`). Every harness prompt now carries
  ``The request's attachments are in `<issue>/attachments`: `a.png`, `b.txt`. Read them as inputs for this step.``,
  derived from the folder rather than from `spec.md`, so analyze rewriting the
  spec and a file dropped in by hand are both covered; a run with none carries
  the sentence nowhere. Tests `the_prompt_names_the_requests_attachments` and
  `a_prompt_without_attachments_names_none` in `crates/warp-flow-core/src/run.rs`.
  The same merge also carries the repair that unred `main`'s suite (`467848e`,
  plus `48262dd` restoring `.flow/workflow.toml` byte-for-byte and `b952b1b`
  fixing `README.md`'s lane order).
- **02 — Dropping or pasting a file attaches it too** (`f32e92b`, feature
  `c25d901`). A file dragged from the file manager onto the form card attaches
  through the same `attach_new_run_paths`, with the card's border turning
  accent while hovering; a clipboard image pasted into the request area becomes
  `paste-<n>.png` and inserts no text, while text still falls through. Probe:
  `new_run_pastes_an_image_into_the_request`.

Gates: `fmt`, `clippy` and `test` passed for all three tasks; three review
verdicts, all `ready`; final version `0.1.90`.

## What did not land, and why

Nothing is blocked and no task was abandoned. Two attempts failed and were
repaired, both recorded:

- **repair 01** — `test` on task 01, exit 101. `main`'s template had moved to
  revision 3 (`3763042`) while its two readers (`src/ui/graph.rs`, and later
  `tests/template_probe.rs`) still measured revision 2. Task 01's second
  attempt widened its branch with the reader repair (`281ab23`) — the same fix
  task 03 carries — and the gates went green.
- **repair 02** — `merge` on task 03 conflicted in `Cargo.lock`, `Cargo.toml`,
  `crates/warp-flow-core/Cargo.toml` and `version.toml`. All four were the
  version counter; `resolve-conflict` took `main`'s `0.1.89` and the merge
  succeeded on the retry.

**Still ahead in this run:** `approve-result` (the question has not been asked
yet) and `cleanup` (the merged task worktrees and `agent/01`…, `agent/02`…,
`agent/03`… branches are still there). `approve-result` is what unblocks the
cleanup.

## What needs a person

- **Approve the result.** That is the `approve-result` question this run stops
  at next; nothing else gates the cleanup.
- **Decide whether the two paste observations are acceptable as shipped.**
  `review-02.md` records that a pasted clipboard image bypasses
  `MAX_ATTACHMENT_BYTES` (a picked file of the same size is refused), and that
  every paste is named and labelled `.png` / `image/png` regardless of the
  clipboard's actual format (Wayland can hand over JPEG/WebP/GIF). Both match
  the approved plan's explicit shape, so neither step widened the task.
- **Decide whether `new_graph()` gets repaired separately.** `review-01.md`
  and `review-task-01` flag that `new_graph()`
  (`src/ui/screens/workflow.rs:3050`) still builds revision 2's editor menu
  while its doc claims it mirrors `.flow/workflow.toml`; its probe asserts 13
  steps, so the gates never see it. It came from `main`'s `3763042`, before
  this run.
- **Already decided on their behalf, by the person who answered
  `questions/ask-code-task-03.md`:** task 03's branch was widened past its
  "no file outside `run.rs` and `README.md`" line to repair `main`'s red
  revision-3 suite (answer `1`, "widen this branch"). Task 01 relied on the
  same precedent; both branches carry byte-identical repairs, so the two
  merges could not disagree.
- **Push.** `main` is 19 commits ahead of `origin/main` and the workflow
  disables pushing at every step; someone must push when satisfied.

## What to look at first

1. `src/ui/new_run.rs` — the attach surface (picker, background read, chip
   strip, remove), the re-seated request area that gives paste its hook, and
   the drop handlers; `tests/new_run_probe.rs` is its proof. The one place
   typing behaviour changed.
2. `crates/warp-flow-core/src/run.rs:2727` — the appended attachment sentence
   and its two tests; check the exact wording and that an issue without the
   folder gains nothing.
3. `review-02.md` — the two paste observations, with the concrete fix each
   would need, and `review-01.md`'s note on `new_graph()`.

## What was left undone

- **The drop gesture has no headless probe.** The task states an external drop
  cannot be simulated; its proof is the compiler plus the picker probe covering
  `attach_new_run_paths`. Nobody has dragged a real file onto the form.
- **Pasted images are uncapped and always `.png` / `image/png`** (see above);
  the paste probe covers a PNG well under the cap only.
- **No paste probe for non-image clipboard contents** — that text falls through
  is reasoned from the handler, not asserted.
- **No per-run total size and no file-count cap** — out of scope in `spec.md`
  and unchanged.
- **No attaching to an existing run** and **no attachment preview outside the
  form** — both out of scope by the spec; `spec.md`'s `## Attachments` section
  is the run screen's view.
- **`new_graph()`'s revision-2 editor menu** is still on `main`; the repair is
  named but not scheduled.
- **`approve-result` and `cleanup`** have not run, so the task worktrees and
  branches recorded on the three task files still exist.
