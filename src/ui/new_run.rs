//! The New run form: a request becomes the issue folder the board scans.
//!
//! The issue folder is the protocol (ADR-0009), so creating a run is creating
//! `.scratch/<slug>/spec.md`. The run column's one filled primary asks only for
//! the request; its first line names the run, that file is written atomically,
//! and the window is handed the run's key; the next scan lands the run in
//! Triage and the window opens it, with Start run one click away.
//!
//! The request may carry files: every one attached in the form is copied into
//! the folder beside `spec.md`, under `attachments/`, so a step session reads
//! the screenshot or the log where the request lives.
//!
//! The slug is derived, not typed: the request's first line becomes the run's
//! heading and an ASCII folder name, and a name the checkout already uses gets
//! `-2`, `-3`, … so a second run never overwrites the first. The folder is
//! shown in the form before it is made.
//!
//! The pure creation layer — slug, title, attachments, sources and the atomic
//! issue-folder write — lives in [`crate::run_create`]; this view only calls it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, KeyDownEvent, MouseButton, SharedString,
    Window, div, px, relative,
};
use gpui_kit::component::input::{InputEvent, TextareaState};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{controls, field, icon};

use crate::run_create::{
    Attachment, MAX_ATTACHMENT_BYTES, create_issue, folder_for, read_attachment, scratch_folder,
    unique_attachment_name,
};
use crate::store;
use crate::theme;
use crate::ui::window::{FlowApp, repo_label};

/// The form a New run is filled in: the repository it lands in, the request —
/// the only field — the files attached to it, and the folder the request
/// currently resolves to.
pub(crate) struct NewRunForm {
    /// Which open form this is; an attachment read started for a closed form
    /// must not land in a later one.
    pub(crate) id: u64,
    /// The configured repository the run is filed under: its spelling is the
    /// run's identity and what the board's pending-run lookup matches.
    pub(crate) repo: PathBuf,
    /// The `.scratch/` folder the issue folder lands in: the configured
    /// repository's git root, resolved once when the form opens or the pick
    /// changes.
    pub(crate) scratch: PathBuf,
    /// The request itself: its first line becomes `spec.md`'s heading and the
    /// rest of the document its body.
    pub(crate) request: Entity<TextareaState>,
    /// The files attached to the request, in attach order. Each holds copies of
    /// its bytes, so the source may move or vanish before Create writes them.
    pub(crate) attachments: Vec<Attachment>,
    /// The folder name the request resolves to right now, unique in the checkout.
    pub(crate) slug: String,
    /// Why the last attach or create did not land, in the filesystem's words.
    pub(crate) error: Option<String>,
    /// How many images have been pasted, so removing one does not reuse its
    /// name on the next paste.
    pub(crate) paste_count: u32,
}

fn next_form_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl FlowApp {
    /// The repository a New run opens on: the one the runs list is scoped to,
    /// else the first configured one. Over every repository the form itself
    /// offers the pick, so the list's one primary is never parked.
    pub(crate) fn new_run_target(&self) -> Option<PathBuf> {
        self.selected_repo
            .clone()
            .or_else(|| self.settings.repos.first().cloned())
    }

    /// Move the open form to `repo`: the folder it will write, and the slug it
    /// shows, follow.
    fn pick_new_run_repository(&mut self, repo: PathBuf, cx: &mut Context<Self>) {
        let scratch = scratch_folder(&repo);
        if let Some(form) = self.new_run.as_mut() {
            form.repo = repo;
            form.scratch = scratch;
        }
        self.refresh_new_run_slug(cx);
        cx.notify();
    }

    /// The repository line of the form: one chip per configured repository with
    /// the picked one filled, or the one repository's path when there is only
    /// it to name.
    fn new_run_repositories(&self, picked: &Path, cx: &mut Context<Self>) -> AnyElement {
        if self.settings.repos.len() < 2 {
            return div()
                .debug_selector(|| "flow-new-run-repo".into())
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_dim())
                .child(store::display_path(picked))
                .into_any_element();
        }
        let mut row = div()
            .debug_selector(|| "flow-new-run-repos".into())
            .flex()
            .flex_wrap()
            .gap(px(6.));
        for repo in &self.settings.repos {
            let is_picked = repo.as_path() == picked;
            let path = repo.clone();
            let name = repo_label(repo);
            row = row.child(
                div()
                    .debug_selector({
                        let selector = format!("flow-new-run-repo-{name}");
                        move || selector.clone()
                    })
                    .child(controls::button(
                        SharedString::from(format!("flow-new-run-repo-pick-{name}")),
                        name,
                        if is_picked {
                            controls::BtnKind::Primary(theme::on_accent())
                        } else {
                            controls::BtnKind::Chip
                        },
                        theme::accent(),
                        theme::font_control(),
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.pick_new_run_repository(path.clone(), cx)
                        }),
                    )),
            );
        }
        row.into_any_element()
    }

    /// Open the New run form for `repo`, on the request.
    pub(crate) fn open_new_run(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.new_run.is_some() {
            return;
        }
        let request =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("What should the run do?"));
        // a keystroke changes the derived folder and arms Create
        cx.subscribe(&request, |this, _, _: &InputEvent, cx| {
            this.refresh_new_run_slug(cx);
            cx.notify();
        })
        .detach();
        let scratch = scratch_folder(&repo);
        let slug = folder_for(&scratch, "");
        let id = next_form_id();
        self.new_run = Some(NewRunForm {
            id,
            repo,
            scratch,
            request: request.clone(),
            attachments: Vec::new(),
            slug,
            error: None,
            paste_count: 0,
        });
        let handle = request.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Close the form without writing anything.
    pub(crate) fn close_new_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_run.take().is_some() {
            window.focus(&self.board_focus, cx);
            cx.notify();
        }
    }

    /// Keep the shown folder in step with the request's first line.
    fn refresh_new_run_slug(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let request = form.request.read(cx).value().to_string();
        let slug = folder_for(&form.scratch, &request);
        if let Some(form) = self.new_run.as_mut() {
            form.slug = slug;
        }
    }

    /// Attach `paths` to the open request, reading each one off the UI thread.
    ///
    /// The names already on the form go into the read, so two files with the
    /// same base name land as `shot.png` and `shot-2.png` in the order they
    /// were attached. A 10 MiB file must not stall a frame, so the reads run on
    /// the background executor and only the outcomes come back to the form; the
    /// form may have closed by then, and then nothing is adopted.
    pub(crate) fn attach_new_run_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let form_id = form.id;
        let mut taken: Vec<String> = form
            .attachments
            .iter()
            .map(|attachment| attachment.name.clone())
            .collect();
        cx.spawn(async move |this, cx| {
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    let mut outcomes = Vec::with_capacity(paths.len());
                    for path in paths {
                        let outcome = read_attachment(&path, &taken);
                        if let Ok(attachment) = &outcome {
                            taken.push(attachment.name.clone());
                        }
                        outcomes.push(outcome);
                    }
                    outcomes
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.adopt_new_run_attachments(form_id, outcomes, cx)
            });
        })
        .detach();
    }

    /// Take the reads [`attach_new_run_paths`] finished: the files that landed
    /// join the strip in order, and the refusals become the form's message.
    ///
    /// A closed form adopts nothing — the reads were started for a request that
    /// no longer exists, and Create is what writes a folder.
    fn adopt_new_run_attachments(
        &mut self,
        form_id: u64,
        outcomes: Vec<Result<Attachment, String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        if form.id != form_id {
            // The read belonged to a form that has since closed or been
            // replaced; a new request must not receive another one's files.
            return;
        }
        let mut refusals = Vec::new();
        let mut taken: Vec<String> = form
            .attachments
            .iter()
            .map(|existing| existing.name.clone())
            .collect();
        for outcome in outcomes {
            match outcome {
                Ok(mut attachment) => {
                    attachment.name = unique_attachment_name(&taken, &attachment.name);
                    taken.push(attachment.name.clone());
                    form.attachments.push(attachment);
                }
                Err(refusal) => refusals.push(refusal),
            }
        }
        form.error = (!refusals.is_empty()).then(|| refusals.join(" "));
        cx.notify();
    }

    /// Open the platform's file picker and attach what it returns.
    pub(crate) fn pick_new_run_attachments(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = task.await {
                let _ = this.update(cx, |this, cx| this.attach_new_run_paths(paths, cx));
            }
        })
        .detach();
    }

    /// Attach an image pasted into the request.
    ///
    /// The bytes are kept as they arrived — a pasted PNG is written into the
    /// issue folder exactly as the clipboard held it — and the name counts the
    /// strip, so a second paste lands as `paste-2.png` even after one was
    /// removed. A closed form adopts nothing: the paste was for a request that
    /// no longer exists.
    fn attach_new_run_image(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.len() > MAX_ATTACHMENT_BYTES as usize {
            if let Some(form) = self.new_run.as_mut() {
                form.error =
                    Some("The pasted image is over 10 MB, so it was not attached.".to_owned());
                cx.notify();
            }
            return;
        }
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        let taken: Vec<String> = form
            .attachments
            .iter()
            .map(|attachment| attachment.name.clone())
            .collect();
        form.paste_count = form.paste_count.saturating_add(1);
        let name = unique_attachment_name(&taken, &format!("paste-{}.png", form.paste_count));
        let image = warpui_kit_core::decode_png_render(&bytes);
        form.attachments.push(Attachment {
            name,
            mime: "image/png",
            bytes: Arc::new(bytes),
            image,
        });
        form.error = None;
        cx.notify();
    }

    /// Take one file back out of the request.
    fn remove_new_run_attachment(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        form.attachments
            .retain(|attachment| attachment.name != name);
        cx.notify();
    }

    /// The strip's file names in order, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_attachments_for_probe(&self) -> Vec<String> {
        self.new_run
            .as_ref()
            .map(|form| {
                form.attachments
                    .iter()
                    .map(|attachment| attachment.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The request's text, for the paste probe: a pasted image must not land in
    /// the field as text.
    #[doc(hidden)]
    pub fn new_run_request_for_probe(&self, cx: &gpui::App) -> Option<String> {
        self.new_run
            .as_ref()
            .map(|form| form.request.read(cx).value().to_string())
    }

    /// Write the issue folder, then ask for the scan that lands it on the
    /// board. The window opens the new run when that scan adopts it, so the
    /// person sees the row and its Start run rather than a form that vanished.
    pub(crate) fn create_new_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let repo = form.repo.clone();
        let request = form.request.read(cx).value().to_string();
        match create_issue(&repo, &request, &form.attachments) {
            Ok(key) => {
                self.pending_run = Some(key);
                self.new_run = None;
                // a new run is always in Triage; a filter that hides it would
                // hide the thing the person just asked for
                self.filter = crate::store::RunFilter::All;
                self.refresh_now(cx);
                window.focus(&self.board_focus, cx);
                cx.notify();
            }
            Err(error) => {
                if let Some(form) = self.new_run.as_mut() {
                    form.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// The form itself: the family's scrim card over the window.
    pub(crate) fn render_new_run(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.new_run.as_ref() else {
            return div().into_any_element();
        };
        let request = form.request.clone();
        let slug = form.slug.clone();
        let error = form.error.clone();
        let repo = form.repo.clone();
        let request_value = request.read(cx).value().to_string();
        let armed = !request_value.trim().is_empty();
        let folder = if request_value.trim().is_empty() {
            ".scratch/…".to_owned()
        } else {
            format!(".scratch/{slug}")
        };

        let mut body = div()
            .id("flow-new-run-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(16.))
            .py(px(14.))
            .child(label("Repository"))
            .child(self.new_run_repositories(&repo, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(label("Request"))
                    .child(div().flex_1())
                    .child(div().debug_selector(|| "flow-new-run-attach".into()).child(
                        controls::button(
                            "flow-new-run-attach-btn",
                            "Attach files",
                            controls::BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, window, cx| {
                                this.pick_new_run_attachments(window, cx)
                            }),
                        ),
                    )),
            )
            .child(
                // `field::area` seats its Textarea internally and exposes no
                // paste hook, so the request is built from the same public
                // pieces: `field::boxed` for the design's box and `bare_area`
                // for the chrome-less editor. The 9/10 padding mirrors
                // `field::area`; the paste hook is the one thing that function
                // cannot give.
                {
                    let focus = request.read(cx).focus_handle(cx);
                    let flow = cx.entity();
                    field::boxed(
                        "flow-new-run-request",
                        &focus,
                        window,
                        px(theme::scaled(140.)),
                    )
                    .min_h(px(0.))
                    .flex_col()
                    .pt(px(theme::scaled(9.)))
                    .pb(px(theme::scaled(9.)))
                    .px(px(theme::scaled(6.)))
                    .child(field::bare_area(&request).h_full().on_paste(
                        move |item: &gpui::ClipboardItem, _, cx| {
                            for entry in item.entries() {
                                match entry {
                                    gpui::ClipboardEntry::Image(image) => {
                                        let bytes = image.bytes.clone();
                                        flow.update(cx, |this, cx| {
                                            this.attach_new_run_image(bytes, cx)
                                        });
                                        return true;
                                    }
                                    gpui::ClipboardEntry::ExternalPaths(paths) => {
                                        let paths = paths.paths().to_vec();
                                        flow.update(cx, |this, cx| {
                                            this.attach_new_run_paths(paths, cx)
                                        });
                                        return true;
                                    }
                                    gpui::ClipboardEntry::String(_) => {}
                                }
                            }
                            false
                        },
                    ))
                },
            );
        if !form.attachments.is_empty() {
            let mut strip = div()
                .debug_selector(|| "flow-new-run-attachments".into())
                .flex()
                .flex_wrap()
                .gap(px(6.));
            for attachment in &form.attachments {
                strip = strip.child(self.new_run_attachment_chip(attachment, cx));
            }
            body = body.child(strip);
        }
        let body = body.child(
            div()
                .debug_selector(|| "flow-new-run-folder".into())
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .text_color(theme::text_muted())
                .child(folder),
        );
        let body = match error {
            Some(error) => body.child(
                div()
                    .debug_selector(|| "flow-new-run-error".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::DANGER)
                    .child(error),
            ),
            None => body,
        };

        div()
            .id("flow-new-run")
            .debug_selector(|| "flow-new-run".into())
            .role(gpui::Role::Dialog)
            .aria_label("New run")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::SCRIM)
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_new_run(window, cx)),
            )
            .child(
                div()
                    .id("flow-new-run-card")
                    .debug_selector(|| "flow-new-run-card".into())
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // the card is the drop target, so the field, the strip and
                    // the folder line all accept a file dragged from the file
                    // manager; the scrim outside still closes the form
                    .drag_over::<gpui::ExternalPaths>(|style, _, _, _| {
                        style.border_color(theme::accent())
                    })
                    .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                        this.attach_new_run_paths(paths.paths().to_vec(), cx)
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.close_new_run(window, cx);
                            cx.stop_propagation();
                        } else if event.keystroke.key == "enter"
                            && event.keystroke.modifiers.control
                        {
                            this.create_new_run(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .w(px(theme::scaled(560.)))
                    .max_w(relative(1.))
                    .max_h(relative(0.92))
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .bg(theme::popup())
                    .shadow_lg()
                    .child(
                        div()
                            .flex_shrink_0()
                            .h(px(theme::scaled(44.)))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .border_b_1()
                            .border_color(theme::hairline())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(theme::font_brand()))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child("New run"),
                            )
                            .child(div().debug_selector(|| "flow-new-run-cancel".into()).child(
                                controls::button(
                                    "flow-new-run-cancel-btn",
                                    "Cancel",
                                    controls::BtnKind::Chip,
                                    theme::accent(),
                                    theme::font_control(),
                                    true,
                                    cx.listener(|this, _, window, cx| {
                                        this.close_new_run(window, cx)
                                    }),
                                ),
                            )),
                    )
                    .child(body)
                    .child(
                        div()
                            .flex_shrink_0()
                            .h(px(theme::scaled(44.)))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .border_t_1()
                            .border_color(theme::hairline())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(theme::font_sub()))
                                    .text_color(theme::text_muted())
                                    .child("The first line names the run; Start run drives it."),
                            )
                            .child(field::kbd("Esc"))
                            .child(div().debug_selector(|| "flow-new-run-create".into()).child(
                                controls::button(
                                    "flow-new-run-create-btn",
                                    "Create run",
                                    controls::BtnKind::Primary(theme::on_accent()),
                                    theme::accent(),
                                    theme::font_control(),
                                    armed,
                                    cx.listener(|this, _, window, cx| {
                                        this.create_new_run(window, cx)
                                    }),
                                ),
                            )),
                    ),
            )
            .into_any_element()
    }

    /// One file in the request's strip: the thumbnail when the bytes decode as
    /// an image, a document glyph otherwise, the name cut to 200 px with the
    /// whole of it as a tooltip, and the X that takes the file back out.
    fn new_run_attachment_chip(
        &self,
        attachment: &Attachment,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = attachment.name.clone();
        let selector = format!("flow-new-run-attachment-{name}");
        let remove = format!("flow-new-run-attachment-remove-{name}");
        let glyph = match &attachment.image {
            Some(image) => gpui::img(image.clone())
                .size(px(20.))
                .rounded(px(3.))
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element(),
            None => icon(
                "icons/icon-file.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            )
            .into_any_element(),
        };
        let remove_name = name.clone();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(6.))
            .rounded(px(6.))
            .bg(theme::well())
            .border_1()
            .border_color(theme::hairline())
            .child(glyph)
            .child(
                div()
                    .id(SharedString::from(format!(
                        "flow-new-run-attachment-name-{name}"
                    )))
                    .max_w(px(200.))
                    .truncate()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .tooltip(tooltip_text(name.clone()))
                    .child(name.clone()),
            )
            .child(
                div()
                    .id(SharedString::from(remove.clone()))
                    .debug_selector(move || remove.clone())
                    .role(gpui::Role::Button)
                    .aria_label(format!("Remove attachment {name}"))
                    .cursor_pointer()
                    .p(px(2.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_new_run_attachment(&remove_name, cx)
                    }))
                    .child(icon(
                        "icons/icon-close.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    )),
            )
            .into_any_element()
    }
}

/// A field's label: the family's plain-text label, never markdown.
fn label(text: &'static str) -> AnyElement {
    div()
        .text_size(px(theme::font_label()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_dim())
        .child(text)
        .into_any_element()
}

/// The New run button in the runs list's head: the Runs section's one filled
/// primary, the family's shared button. It is live whenever a repository is
/// configured — over every repository the form offers the pick.
pub(crate) fn button(app: &FlowApp, cx: &mut Context<FlowApp>) -> AnyElement {
    let target = app.new_run_target();
    let (enabled, tip) = if target.is_some() {
        (true, "Create a run from a request")
    } else {
        (false, "Add a repository first.")
    };
    div()
        .id("flow-runs-new")
        .debug_selector(|| "flow-runs-new".into())
        .tooltip(tooltip_text(tip))
        .child(controls::button(
            "flow-runs-new-button",
            "New run",
            controls::BtnKind::Primary(theme::on_accent()),
            theme::accent(),
            theme::font_control(),
            enabled,
            cx.listener(move |this, _, window, cx| {
                if let Some(target) = target.clone() {
                    this.open_new_run(target, window, cx);
                }
            }),
        ))
        .into_any_element()
}
