# The request carries attachments

**Risk:** medium — the form's surface is additive, but the paste hook re-seats
the request area from `field::boxed` + `field::bare_area`, so a mistake there
breaks typing into the form (the existing probes catch it), and the prompt
sentence changes what every harness step reads. The protocol half — the
`attachments/` folder and `spec.md`'s `## Attachments` section — already landed
on `main` (`83cffd6`, `920d223`) and this run does not re-open it.

## Problem

The issue asks, in Turkish: *"request'e warp-agenttaki gibi attachment
eklenebilsin"* — the New run form should let a person attach files to the
request the way warp-agent's composer does. Today the request becomes
`.scratch/<slug>/spec.md` and nothing else: a screenshot, a log or a document
that explains the ask can only be described in prose, and no step receives it.

## Today

The protocol half is on `main`, merged as task 01 of the previous run
(`.scratch/new-run-icin-request-e-warp-agenttaki-gibi-attac`): `Attachment`
(`src/ui/new_run.rs:47`), `read_attachment` (`:218`), `unique_attachment_name`
(`:188`), `create_issue` (`:267`, writing each file under
`<issue>/attachments/` and `spec.md` last), `spec_document` (`:360`, appending
`## Attachments`), and `artifact::ATTACHMENTS_DIR` / `artifact::attachments`
(`crates/warp-flow-core/src/artifact.rs:510`, `:519`).

What is missing: `NewRunForm` (`:33`) has no `attachments` field and
`create_new_run` (`:525`) passes `&[]` at `:531`, so the reader, the cap and the
decoded image carry `#[allow(dead_code)]` (`:57`, `:68`, `:187`, `:217`).
`render_new_run` (`:552`) draws the Request label and `field::area` (`:582`)
with no attach button, chip strip, drop target or paste hook; nothing in `src/`
mentions `prompt_for_paths`, `ExternalPaths` or `on_paste`. And `Run::prompt`
(`crates/warp-flow-core/src/run.rs:2717`) composes the header, the skill
document, the `produces` line, the task line, the question protocol, the
findings and the repairs, but never names the issue's attachments — nothing in
the engine calls `artifact::attachments`.

## Change

**Decision: the form is the one attach surface, and every harness step is told
what the request carries.** Three gestures — picker, drop, paste — land in one
strip and one list; Create copies the bytes into the issue folder; the engine
names the folder's files in every step's prompt.

**The form** (`src/ui/new_run.rs`): `NewRunForm` gains
`attachments: Vec<Attachment>`, empty in `open_new_run`, and `error` becomes
"why the last attach or create did not land". `attach_new_run_paths` reads every
path on `cx.background_executor()` — a 10 MiB file must not stall a frame —
growing the taken names in order, and `adopt_new_run_attachments` pushes the
`Ok` ones, sets `error` to the refusals joined by a space, and notifies; both do
nothing once the form is closed. `pick_new_run_attachments` opens
`cx.prompt_for_paths` (files, no folders, multiple) and hands the result to
`attach_new_run_paths`; `remove_new_run_attachment(name)` drops one.
`read_attachment` gains a `!metadata.is_file()` refusal after the folder one,
with its own sentence: the picker can now hand a FIFO, and `fs::read` on one
blocks instead of failing. `create_new_run` passes `&form.attachments` to
`create_issue`. `render_new_run` gains an **Attach files** chip button on the
Request label row (`flow-new-run-attach`) and, under the area, a wrapping strip
(`flow-new-run-attachments`) with one chip per file
(`flow-new-run-attachment-<name>`) — thumbnail or `icons/icon-file.svg`, the
name truncated with its tooltip, and a remove button
(`flow-new-run-attachment-remove-<name>`). The four `#[allow(dead_code)]`
markers go. A `new_run_attachments_for_probe()` accessor returns the strip's
names in order, so the probe reads the form's state the way
`run_screen_for_probe` does.

**Drop and paste** (`src/ui/new_run.rs`): the card (`#flow-new-run-card`) takes
`.drag_over::<ExternalPaths>` for the affordance and `.on_drop` calling
`attach_new_run_paths` — the card, not the area, so the strip and the folder
line accept a drop too, and the scrim outside still closes the form. The
request area is re-seated from `field::boxed` + `field::bare_area` so it can
take `Textarea::on_paste`, mirroring `field::area`'s 9/10 padding in one
commented place: `field::area` builds its textarea internally and exposes no
hook, and warp-agent's composer does exactly this
(`../warp-suite/apps/warp-agent/src/ui/tile.rs:5502`). The alternative —
intercepting `input::Paste` on the card — would fire for every paste in the card
and re-implement the textarea's own handling. A clipboard image becomes
`paste-<n>.png` through `attach_new_run_image`; copied files go through
`attach_new_run_paths`; text falls through to the field.

**The prompt** (`crates/warp-flow-core/src/run.rs`): after the header's "The
issue folder is …" line, `Run::prompt` names the folder's files when
`artifact::attachments(&self.issue)` is not empty:

```
The request's attachments are in `<issue>/attachments`: `a.png`, `b.txt`. Read them as inputs for this step.
```

The list comes from the folder, not from `spec.md`'s section: analyze rewrites
`spec.md`, and a file a person drops into `attachments/` by hand is named too.
A run without attachments reads exactly as it does today.

**Docs**: `AGENTS.md`'s `new_run.rs` bullet, `README.md`'s "New run" paragraph
and the `new_run` field comment in `src/ui/window.rs` describe the attachments;
`README.md`'s prompt paragraph says a step is told about them.

## Acceptance criteria

1. The form has `flow-new-run-attach`; a picked file appears in the strip as
   `flow-new-run-attachment-<name>`, and
   `flow-new-run-attachment-remove-<name>` takes it back out.
2. Create writes every attached file to `.scratch/<slug>/attachments/<name>`
   byte for byte, and `spec.md` ends with the `## Attachments` section in attach
   order; two files with the same base name land as `shot.png` and `shot-2.png`.
3. A folder, an unreadable path, a file over 10 MiB and a non-regular file are
   refused with a sentence naming the file; the strip is unchanged and
   `flow-new-run-error` carries the sentence.
4. `tests/new_run_probe.rs::new_run_attaches_files_to_the_request` drives the
   real picker (`did_prompt_for_paths`, `simulate_path_prompt_response`) with a
   text file, a PNG and a folder, removes one chip, re-attaches it, then Create:
   both files are under `attachments/` byte for byte, the folder was skipped,
   and `spec.md` carries the section in attach order.
5. Files dropped on the card attach through the same `attach_new_run_paths`
   (`.on_drop::<ExternalPaths>` on `#flow-new-run-card`).
6. Pasting a clipboard image into the request area attaches `paste-1.png` and
   inserts no text; `tests/new_run_probe.rs::new_run_pastes_an_image_into_the_request`
   proves it and the bytes reach the folder after Create.
7. A harness step's prompt names the attachment files and their folder when the
   issue has them, and a run without attachments carries no such sentence
   (`the_prompt_names_the_requests_attachments`,
   `a_prompt_without_attachments_names_none`).
8. `AGENTS.md`, `README.md` and the `new_run` field comment describe the
   attachments.
9. `cargo fmt --all --check`, both `cargo clippy --locked --all-targets … -D
   warnings` runs, `cargo test --locked` and `cargo test --locked -p
   warp-flow-core` pass.

## Tasks

| # | Task | Size | Blocked by | Done when |
| --- | --- | --- | --- | --- |
| 01 | The form attaches files and Create writes them | M | — | `cargo test --locked --test new_run_probe` passes `new_run_attaches_files_to_the_request` |
| 02 | Dropping or pasting a file attaches it too | M | 01 | `cargo test --locked --test new_run_probe` passes `new_run_pastes_an_image_into_the_request` |
| 03 | Every harness step is told about the request's attachments | S | — | `cargo test --locked -p warp-flow-core` passes `the_prompt_names_the_requests_attachments` |

## Out of scope

- Attaching to an existing run: the form is the one attach surface. A file
  dropped into `attachments/` by hand is still named to the next step.
- Sending attachment bytes through the door: a step reads them from the issue
  folder with whatever file tools its harness has.
- Attachment previews outside the form: the Artifacts rail lists markdown and
  toml, so `spec.md`'s section is the run screen's view of them.
- A per-run total size, a file count, and force-adding files a repository's
  `.gitignore` excludes.
- The protocol half (`Attachment`, `read_attachment`, `create_issue`,
  `spec_document`, `artifact::attachments`): on `main` since `83cffd6` and
  `920d223`; this run only adds the non-regular-file refusal.
- `crates/warp-flow-core/skills/analyze.md`: a step's inputs are the engine's
  prompt to compose (ADR-0008), so the skill document gains no paragraph.

## Open questions

None. The judgements this plan makes — the card as the drop target, the
`field::boxed` + `field::bare_area` re-seat for the paste hook, and the prompt
sentence derived from the folder rather than from `spec.md` — are stated above.
