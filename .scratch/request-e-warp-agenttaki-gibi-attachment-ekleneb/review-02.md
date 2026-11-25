---
verdict: ready
---

# Review

Task 02 — dropping or pasting a file attaches it too. Branch
`agent/02-dropping-or-pasting-a-file-attaches-it-too`, reviewed at `d7dd04d`
in its worktree against `main`'s `675d248` (one commit, clean tree), the task
file, `spec.md` (acceptance criteria 5, 6 and the gate half of 9) and the
repository's `AGENTS.md`.

## What I checked

**Spec.** Every bullet of the task's `What to build` is present:

- **Drop.** The card (`#flow-new-run-card`, `src/ui/new_run.rs:847`–`:848`)
  takes `.drag_over::<gpui::ExternalPaths>` with `theme::accent()` as the
  affordance (`:854`–`:856`) and `.on_drop(cx.listener(...))` calling
  `attach_new_run_paths(paths.paths().to_vec(), cx)` (`:857`–`:859`). The
  target is the card, not the field, so the field, the strip and the folder
  line all accept the drop; the scrim's own `on_mouse_down` close is untouched.
  The card already carries `.border_1()` / `theme::line_strong()` (`:877`–`:878`),
  so the drag-over accent actually paints rather than styling a border that
  does not exist. `on_drop` on a parent does fire for a drop over its children:
  gpui-pre's hit test keeps every hitbox under the cursor in
  `mouse_hit_test.ids` (`window.rs:1166`–`:1186`), and `HitboxId::is_hovered`
  checks membership in that list (`:808`–`:816`), so the card's drop listener
  is hovered even when the request area is under the pointer — the same shape
  warp-agent's composer uses.
- **Paste.** The request is re-seated from `field::boxed` +
  `field::bare_area` (`:752`–`:792`) because `field::area` seats its
  `Textarea` internally and exposes no hook. The comment names the shape being
  mirrored, why the paste hook is the one thing it cannot give, and mirrors
  the kit's 9/10 padding in that one place; the height call is the old
  `field::area(...).h(140).min_h(0)` in `boxed`'s height argument. The
  `flow-new-run-request` selector is unchanged (the `boxed` id is its debug
  selector), and the probe proves clicking and typing still reach it. The
  handler (`:775`–`:790`) is built with `let flow = cx.entity()` (`:760`) and
  returns `true` after `attach_new_run_image(image.bytes.clone(), cx)` for an
  `Image`, `true` after `attach_new_run_paths(paths.paths().to_vec(), cx)` for
  `ExternalPaths`, and falls through (`false`) for a `String`, so ordinary
  text paste still reaches the textarea.
- **`attach_new_run_image`** (`:617`–`:637`): returns when the form is closed;
  names the file `paste-<len + 1>.png` and passes it through
  `unique_attachment_name` against the strip's names; `mime = "image/png"`;
  decodes once with `warpui_kit_core::decode_png_render`; pushes, clears
  `error`, notifies.
- **`new_run_request_for_probe`** (`:666`–`:672`) returns the request's text
  through `TextareaState::value()`, the same way `tests/board_probe.rs:596`
  reads a field for its probe, and `None` once the form is closed.
- **Probe.** `tests/new_run_probe.rs:321`–`:399` is the task's scenario: its
  own `hold_home()`/`scratch_home("paste")`, seed repo, `click(cx,
  "flow-runs-new")`, `write_to_clipboard(ClipboardItem::new_image(...))` with
  the file's `TINY_PNG`, `window.dispatch_action(input::Paste)`, then the
  three assertions and Create. It checks the strip is exactly
  `["paste-1.png"]` (`:362`), the chip has bounds (`:367`), the request is
  `Some(String::new())` (`:372`), `attachments/paste-1.png` holds `TINY_PNG`
  byte for byte (`:386`), and `spec.md` names the file (`:393`). Each fails on
  a distinct regression: dropping the hook, inserting text instead, losing the
  write, skipping the chip, or losing the document line.

**Correctness.** The handler terminates on the first image or file list and
otherwise falls through, so `Paste` still inserts text; the image branch is
checked before the string branch, so a mixed payload never pastes its text.
Both gesture paths call the same `attach_new_run_paths` the picker uses, so
the async read, the closed-form guard and the refusal strip are shared rather
than re-implemented. The paste path is synchronous by design (name, decode,
push, notify) and needs no background hop; a closed form attaches nothing.
Naming stays collision-free against the strip, including the extension rule
`unique_attachment_name` already pins, and `create_issue`'s duplicate guard
remains the backstop. The kit hook is the documented one: `Textarea::on_paste`
consumes on `true` and falls through on `false`
(`gpui-component-0.9.0/src/input/textarea.rs:158`–`:171`), wired through the
input's capture handler (`input.rs:853`–`:860`); the handler only sees a paste
the editable input itself would accept.

**Standards.** Theme tokens throughout (`theme::accent`,
`theme::scaled`, `theme::line_strong`), no colour or size literal where a token
exists; the box keeps the family's shape and the one commented exception is
the `field::area` re-seat; no engine or kit file is touched; the new
`gpui::ClipboardItem`/`ClipboardEntry`/`ExternalPaths` spells follow the
module's existing import style; no `#[allow]` or dead code is added.

**Scope.** One commit, `src/ui/new_run.rs` + `tests/new_run_probe.rs`, no
`Cargo.toml`/`Cargo.lock`, version, `.flow/workflow.toml` or `.scratch` change.
Nothing outside the task is widened.

**Verification** on the tip `d7dd04d` with a clean worktree:

- `cargo fmt --all --check` and
  `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check` —
  clean
- `cargo clippy --locked --all-targets -- -D warnings` and
  `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings` —
  clean
- `cargo test --locked --test new_run_probe` — 4 passed, including
  `new_run_pastes_an_image_into_the_request` and both task 01 scenarios
- `cargo test --locked` — app suite passes
- `cargo test --locked -p warp-flow-core` — engine suite passes

## What I fixed

Nothing. The branch implements the task as written; I found no small fix worth
a commit, so the worktree is left at `d7dd04d`.

## What remains

No findings for task 02. The drop gesture has no headless probe — the task
states why (an external drop cannot be simulated), and its proof is the
compiler plus the `attach_new_run_paths` the picker probe already covers.

Two observations outside this task's approved shape, deliberately not changed
here:

1. `attach_new_run_image` (`src/ui/new_run.rs:617`) does not apply
   `MAX_ATTACHMENT_BYTES` (`:71`), so a clipboard image over 10 MiB is attached
   and then committed, while a picked file of the same size is refused with a
   sentence. If the cap is meant to cover every request file, add a
   `bytes.len() as u64 > MAX_ATTACHMENT_BYTES` guard there that sets
   `form.error` with the existing "is over 10 MB, so it was not attached."
   wording, and extend the paste probe; the plan pins the paste steps without
   it, which is why this is a note rather than a fix.
2. The paste path always names the file `paste-<n>.png` and labels it
   `image/png` whatever `gpui::Image.format` says; Wayland's clipboard reader
   can hand over `Jpeg`, `Webp`, `Gif` or `Svg` too
   (`gpui-pre-linux-0.3.11/src/linux/wayland/clipboard.rs:120`–`:132`).
   `decode_png_render` still builds the thumbnail because it guesses the format
   from the bytes, so the gesture works, but the file on disk and its `spec.md`
   line would mislabel a non-PNG paste. The plan explicitly pins
   `mime = "image/png"`; if that changes, derive the name and mime from the
   entry's format.
