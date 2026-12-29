//! The Needs triage band: one continuous band for a run that has not started.
//!
//! A Needs triage run has no record yet, so there is nothing to inspect below
//! a focus card. The band carries the state, the brief that the first step
//! reads (the person-owned `spec.md`, editable in place), and the Start
//! footer, in one downward flow. It is quiet: the state carries no attention
//! hue, and the one filled action is the action plan's own primary.
//!
//! Editing follows the Documents screen's contract: the editor holds the
//! file's whole text (front matter included) so saving never drops a line the
//! person did not touch, the draft is never written behind a person's back,
//! Save goes through the one atomic writer [`write_artifact`] with its edit
//! permission guard, and a draft survives a scan that did not come from this
//! editor. Start is refused while the draft differs from disk. The background
//! read is keyed by the scan stamp, so a frame never reads the folder.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Role,
    SharedString, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use warpui_kit_core::controls::{self, BtnKind};
use warpui_kit_core::motion;
use warpui_kit_core::shell;
use warpui_kit_core::{A11y as _, icon};
use warpui_kit_markdown::{Format, LiveEditorState};

use crate::store::{Run, RunKey, RunState, StepView};
use crate::theme;
use crate::ui::actions;
use crate::ui::document;
use crate::ui::review_modal;
use crate::ui::screens::{edit_permission, write_artifact};
use crate::ui::window::FlowApp;

/// The last save's outcome, shown in the status row.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
enum TriageSave {
    #[default]
    Idle,
    Saving,
    Saved,
    Failed(String),
}

/// The action that a dirty triage draft interrupted and that should run once
/// the draft is saved or discarded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TriagePendingAction {
    /// Only drop the draft and stay on the triage band (the band's Discard).
    DiscardOnly,
    /// Close the run screen back to the list/board (`close_run_screen`).
    CloseScreen,
    /// Close the open run detail (`close_detail`).
    CloseDetail,
    /// Pop one view from history (`go_back`).
    GoBack,
    /// Open another run after the draft is resolved.
    SwitchRun(RunKey),
}

/// What a dirty triage draft is waiting for the person to choose: save the
/// edits, drop them, or keep editing. One confirmation guards every way a
/// draft could otherwise disappear silently — the band's Discard button,
/// Escape out of the run, Back, run switches and pane close — and remembers
/// the interrupted action so confirming carries it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TriageConfirm {
    /// Dirty draft awaiting choice: Save, Discard or Cancel for `pending`.
    Discard(TriagePendingAction),
    /// A Save started from the confirmation is in flight; `pending` runs when
    /// it lands successfully, while the dialog stays open (controls held).
    Saving(TriagePendingAction),
}

/// The Needs triage band's editable spec: the editor entity, the baseline the
/// draft is compared against, the background read that feeds it and the last
/// save's outcome. It lives on the Run screen state and resets with the pane.
#[derive(Default)]
pub(crate) struct TriageEdit {
    /// The run the editor belongs to.
    key: Option<RunKey>,
    /// `spec.md` in that run's issue folder.
    path: Option<PathBuf>,
    /// The scan stamp the latest read was requested for.
    read_stamp: Option<u64>,
    /// The raw file text the editor was last loaded from or saved as.
    baseline: String,
    /// Whether a raw `spec.md` has been read for this run.
    loaded: bool,
    /// A read result waiting for the next prepare, held while the draft is
    /// dirty so an external change cannot overwrite unsaved work.
    incoming: Option<String>,
    /// Why the last read failed, if it did.
    read_error: Option<String>,
    /// The newest read's token; an older read that lands late is ignored.
    read_token: u64,
    editor: Option<Entity<LiveEditorState>>,
    save: TriageSave,
    /// The open confirmation for a dirty draft, if any.
    pub(crate) confirm: Option<TriageConfirm>,
    /// Focus target for the confirmation card, created on first open.
    confirm_focus: Option<FocusHandle>,
    /// Whether the current confirmation has already taken focus once.
    confirm_focus_given: bool,
    /// Set when a confirmation closes via Cancel/Escape so the next frame
    /// returns keyboard focus to the run pane.
    confirm_restore_focus: bool,
}

impl TriageEdit {
    /// The triage spec editor, for probes.
    pub(crate) fn editor_for_probe(&self) -> Option<Entity<LiveEditorState>> {
        self.editor.clone()
    }
}

/// One word for the save state, read by the step row's badge and the status
/// row under the editor alike so the two cannot disagree. `Saved` is the
/// honest word for a clean buffer whether or not this session wrote it.
fn triage_save_word(dirty: bool, save: &TriageSave) -> &'static str {
    if matches!(save, TriageSave::Failed(_)) {
        "Save failed"
    } else if dirty {
        "Unsaved"
    } else if *save == TriageSave::Saving {
        "Saving…"
    } else {
        "Saved"
    }
}

/// The step Start will run first: the first enabled step in the run's pinned
/// order. A graph-less record falls back to the first step it lists.
pub(super) fn entry_step(run: &Run) -> Option<&StepView> {
    let enabled = |id: &str| {
        run.graph.as_ref().is_none_or(|graph| {
            graph
                .steps
                .iter()
                .find(|step| step.id == id)
                .is_none_or(|step| step.enabled)
        })
    };
    run.steps.iter().find(|step| enabled(&step.id))
}

/// The pinned workflow revision a run names, like the question card's.
fn revision(run: &Run) -> Option<String> {
    run.graph
        .as_ref()
        .map(|graph| graph.revision.to_string())
        .or_else(|| {
            run.workflow
                .rsplit_once('@')
                .map(|(_, revision)| revision.trim().to_owned())
        })
        .filter(|revision| !revision.is_empty() && revision != "—")
}

impl FlowApp {
    // ---- preparation -------------------------------------------------------

    /// Prepare the Needs triage band for `key`: reset outside triage, read the
    /// raw `spec.md` once per scan on the background executor, adopt the text
    /// only when the editor is clean, and create the editor before the frame
    /// draws it.
    pub(super) fn prepare_triage(
        &mut self,
        key: &RunKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let info = self
            .snapshot
            .find(key)
            .map(|run| (run.status, run.scan_stamp, run.key.clone(), run.dir.clone()));
        let Some((status, stamp, run_key, dir)) = info else {
            self.run_ui.triage = TriageEdit::default();
            return;
        };
        if status != RunState::NeedsTriage {
            if self.run_ui.triage.key.is_some() || self.run_ui.triage.editor.is_some() {
                self.run_ui.triage = TriageEdit::default();
            }
            return;
        }
        let path = dir.join("spec.md");
        if self.run_ui.triage.key.as_ref() != Some(&run_key) {
            self.run_ui.triage = TriageEdit::default();
            self.run_ui.triage.key = Some(run_key.clone());
            self.run_ui.triage.path = Some(path.clone());
        }

        let triage = &mut self.run_ui.triage;

        // Adopt a landed read only when the draft is clean; a dirty draft
        // keeps the incoming text for Discard to restore to.
        if let Some(text) = triage.incoming.clone() {
            let clean = triage
                .editor
                .as_ref()
                .is_none_or(|editor| editor.read(cx).value().as_ref() == triage.baseline.as_str());
            if clean {
                triage.incoming = None;
                if triage.loaded
                    && triage.baseline != text
                    && let Some(editor) = triage.editor.as_ref()
                {
                    editor.update(cx, |state, cx| {
                        state.set_value(SharedString::from(text.clone()), window, cx);
                    });
                }
                triage.baseline = text;
                triage.loaded = true;
                triage.read_error = None;
            }
        }

        // One read per scan stamp; a frame never touches the folder.
        if triage.read_stamp != Some(stamp) {
            triage.read_stamp = Some(stamp);
            triage.read_token = triage.read_token.wrapping_add(1);
            let token = triage.read_token;
            let read_key = run_key.clone();
            let read_path = path.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { document::read_text(&read_path) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let triage = &mut this.run_ui.triage;
                    if triage.key.as_ref() != Some(&read_key) || triage.read_token != token {
                        return;
                    }
                    match result {
                        Ok(Some(text)) => triage.incoming = Some(text),
                        Ok(None) => {
                            triage.read_error =
                                Some("spec.md is missing from this issue folder.".to_owned());
                        }
                        Err(error) => triage.read_error = Some(error),
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        if triage.loaded && triage.editor.is_none() {
            let editor = document::editable_document(
                SharedString::from(triage.baseline.clone()),
                Some(dir.clone()),
                window,
                cx,
            );
            triage.editor = Some(editor);
        }
    }

    /// Whether the triage draft differs from the text last read or saved.
    pub(super) fn triage_dirty(&self, cx: &App) -> bool {
        let triage = &self.run_ui.triage;
        triage
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).value().as_ref() != triage.baseline.as_str())
    }

    /// Whether Start must wait: the band holds an unsaved or saving draft.
    pub(crate) fn triage_blocks_start(&self, cx: &App) -> bool {
        self.run_ui.triage.editor.is_some()
            && (self.run_ui.triage.save == TriageSave::Saving || self.triage_dirty(cx))
    }

    /// Whether the keyboard is in the triage editor.
    pub(crate) fn triage_editor_focused(&self, window: &Window, cx: &App) -> bool {
        let Some(editor) = self.run_ui.triage.editor.as_ref() else {
            return false;
        };
        let handle = editor.read(cx).focus_handle();
        window.focused(cx).is_some_and(|focused| &focused == handle)
    }

    /// A dirty triage draft's guard for a specific navigation `action`: if
    /// the draft differs from disk, open the one confirmation remembering
    /// `action` and report that the caller must wait; once the draft is saved
    /// or discarded through that confirmation, `action` runs. A clean buffer
    /// is left free to discard or leave at once.
    pub(crate) fn triage_guard_dirty_for(
        &mut self,
        action: TriagePendingAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.run_ui.triage.confirm.is_some() {
            return true;
        }
        if !self.triage_dirty(cx) {
            return false;
        }
        self.run_ui.triage.confirm = Some(TriageConfirm::Discard(action));
        self.run_ui.triage.confirm_focus_given = false;
        self.run_ui.triage.confirm_restore_focus = false;
        cx.notify();
        true
    }

    /// Close the confirmation without touching the draft or running its
    /// pending action. A Save already in flight is left to finish.
    pub(super) fn cancel_triage_confirm(&mut self, cx: &mut Context<Self>) {
        if self.run_ui.triage.confirm.is_none()
            || matches!(self.run_ui.triage.confirm, Some(TriageConfirm::Saving(_)))
        {
            return;
        }
        self.run_ui.triage.confirm = None;
        self.run_ui.triage.confirm_focus_given = false;
        self.run_ui.triage.confirm_restore_focus = true;
        cx.notify();
    }

    /// Save the draft and, when the write lands, run the confirmation's
    /// pending action. Start stays held until the write lands, as it does for
    /// any other Save.
    fn confirm_save_triage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(TriageConfirm::Discard(action)) = self.run_ui.triage.confirm.take() else {
            return;
        };
        self.run_ui.triage.confirm = Some(TriageConfirm::Saving(action));
        self.save_triage(window, cx);
    }

    // ---- actions -----------------------------------------------------------

    /// Write the whole triage buffer to `spec.md` through the one atomic
    /// writer and its edit-permission guard.
    fn save_triage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_ui.triage.save == TriageSave::Saving {
            return;
        }
        let (Some(editor), Some(key), Some(path)) = (
            self.run_ui.triage.editor.clone(),
            self.run_ui.triage.key.clone(),
            self.run_ui.triage.path.clone(),
        ) else {
            self.revert_saving_confirm();
            return;
        };
        let Some(run) = self.snapshot.find(&key).cloned() else {
            self.revert_saving_confirm();
            return;
        };
        if let Err(error) = edit_permission(&self.host, &run) {
            self.run_ui.triage.save = TriageSave::Failed(error);
            self.revert_saving_confirm();
            cx.notify();
            return;
        }
        let text = editor.read(cx).value().to_string();
        let host = Arc::clone(&self.host);
        self.run_ui.triage.save = TriageSave::Saving;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let written = cx
                .background_executor()
                .spawn(async move { write_artifact(&host, &run, &path, &text).map(|()| text) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let pending = {
                    let triage = &mut this.run_ui.triage;
                    if triage.key.as_ref() != Some(&key) {
                        return;
                    }
                    match &written {
                        Ok(text) => {
                            triage.baseline = text.clone();
                            triage.loaded = true;
                            triage.incoming = None;
                            triage.read_error = None;
                            triage.save = TriageSave::Saved;
                            // A read launched before this save could land with
                            // the old text; retire it and let the next prepare
                            // read the file we just wrote.
                            triage.read_token = triage.read_token.wrapping_add(1);
                            triage.read_stamp = None;
                            triage.confirm.take().and_then(|confirm| match confirm {
                                TriageConfirm::Saving(action) => Some(action),
                                other => {
                                    triage.confirm = Some(other);
                                    None
                                }
                            })
                        }
                        Err(error) => {
                            triage.save = TriageSave::Failed(error.clone());
                            if let Some(TriageConfirm::Saving(action)) = triage.confirm.take() {
                                triage.confirm = Some(TriageConfirm::Discard(action));
                            }
                            None
                        }
                    }
                };
                if let Some(action) = pending {
                    this.run_triage_pending_action(action, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Put a `Saving` confirmation back into its actionable `Discard` state
    /// after a save could not start or failed, so Cancel and retry work.
    fn revert_saving_confirm(&mut self) {
        if let Some(TriageConfirm::Saving(action)) = self.run_ui.triage.confirm.take() {
            self.run_ui.triage.confirm = Some(TriageConfirm::Discard(action));
        }
    }

    /// Run the navigation/action a resolved confirmation was guarding. Only
    /// runs once the draft is clean and no save is in flight; every callee's
    /// own triage guard therefore passes without opening a second dialog.
    fn run_triage_pending_action(
        &mut self,
        action: TriagePendingAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.triage_dirty(cx) || self.run_ui.triage.save == TriageSave::Saving {
            return;
        }
        self.run_ui.triage.confirm = None;
        self.run_ui.triage.confirm_focus_given = false;
        self.run_ui.triage.confirm_restore_focus = false;
        match action {
            TriagePendingAction::DiscardOnly => window.focus(&self.run_focus, cx),
            TriagePendingAction::CloseScreen => self.close_run_screen(window, cx),
            TriagePendingAction::CloseDetail => self.close_detail(cx),
            TriagePendingAction::GoBack => self.go_back(window, cx),
            TriagePendingAction::SwitchRun(key) => self.open_run(key, window, cx),
        }
        cx.notify();
    }

    /// Drop the draft and return the editor to the file's text (or to a newer
    /// read held back while the draft was dirty). A dirty draft asks first;
    /// a clean buffer is discarded at once.
    fn discard_triage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.triage_guard_dirty_for(TriagePendingAction::DiscardOnly, cx) {
            return;
        }
        self.discard_triage_now(window, cx);
    }

    /// Drop the draft without asking; the caller has already confirmed.
    fn discard_triage_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_ui.triage.save == TriageSave::Saving {
            return;
        }
        let action = match self.run_ui.triage.confirm.take() {
            Some(TriageConfirm::Discard(action)) | Some(TriageConfirm::Saving(action)) => action,
            None => TriagePendingAction::DiscardOnly,
        };
        let triage = &mut self.run_ui.triage;
        let Some(editor) = triage.editor.clone() else {
            return;
        };
        let text = triage
            .incoming
            .take()
            .unwrap_or_else(|| triage.baseline.clone());
        triage.baseline = text.clone();
        triage.loaded = true;
        triage.save = TriageSave::Idle;
        triage.confirm = None;
        triage.confirm_focus_given = false;
        editor.update(cx, |state, cx| {
            state.set_value(SharedString::from(text), window, cx);
        });
        self.run_triage_pending_action(action, window, cx);
    }

    // ---- rendering ---------------------------------------------------------

    /// The Needs triage area: the state and the brief in one band, ending in
    /// the plan line, Open in Documents and the action plan's primary.
    pub(super) fn render_triage_workspace(
        &self,
        run: &Run,
        plan: actions::Plan,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = entry_step(run);
        let revision = revision(run);
        let editor = self.run_ui.triage.editor.as_ref();
        let dirty = editor.is_some() && self.triage_dirty(cx);
        let saving = self.run_ui.triage.save == TriageSave::Saving;
        let read_error = self.run_ui.triage.read_error.clone();
        let read_failed = read_error.is_some();
        let save_error = match &self.run_ui.triage.save {
            TriageSave::Failed(error) => Some(error.clone()),
            _ => None,
        };
        // One word source for the save state: the badge in the step row and
        // the status row under the editor read the same outcome word.
        let save_word = triage_save_word(dirty, &self.run_ui.triage.save);
        let badge_word = editor.map(|_| save_word);
        let badge_color = match save_word {
            "Unsaved" => theme::text(),
            "Save failed" => theme::DANGER,
            _ => theme::text_dim(),
        };
        let badge_dot = save_word == "Unsaved";

        let state_word = run.status.as_str().replace('-', " ").to_uppercase();
        let started_word = if run.has_run {
            "STARTED"
        } else {
            "NOT STARTED"
        };
        let body = match entry {
            Some(step) if run.has_run => format!(
                "Edit the brief below — it is what {} reads — and start when it is ready.",
                step.id
            ),
            Some(step) => format!(
                "Nothing has run yet. Edit the brief below — it is what {} reads — and start when it is ready.",
                step.id
            ),
            None if run.has_run => "Edit the brief below and start when it is ready.".to_owned(),
            None => {
                "Nothing has run yet. Edit the brief below and start when it is ready.".to_owned()
            }
        };

        let mut root = div()
            .id("flow-run-triage")
            .debug_selector(|| "flow-run-triage".into())
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .border_b_1()
            .border_color(theme::hairline());

        // ---- state head ----------------------------------------------------
        root = root.child(
            div()
                .debug_selector(|| "flow-triage-head".into())
                .flex()
                .flex_col()
                .w_full()
                .px(px(theme::scaled(20.)))
                .pt(px(theme::scaled(14.)))
                .pb(px(theme::scaled(12.)))
                .child(
                    div()
                        .id("flow-triage-kicker")
                        .debug_selector(|| "flow-triage-kicker".into())
                        .role(Role::Status)
                        .aria_label("Needs triage")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(px(theme::scaled(7.)))
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(
                            "icons/icon-help.svg",
                            px(theme::icon_small()),
                            theme::text_muted(),
                        ))
                        .child(div().text_color(theme::text()).child(state_word))
                        .child(div().text_color(theme::text_muted()).child("·"))
                        .child(div().text_color(theme::text_muted()).child(started_word)),
                )
                .child(
                    div()
                        .id("flow-triage-title")
                        .debug_selector(|| "flow-triage-title".into())
                        .role(Role::Heading)
                        .aria_label("Review the brief, then start")
                        .test_support()
                        .mt(px(theme::scaled(3.)))
                        .text_size(px(theme::font_heading()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(relative(1.3))
                        .text_color(theme::text())
                        .child("Review the brief, then start"),
                )
                .child(
                    div()
                        .id("flow-triage-body")
                        .debug_selector(|| "flow-triage-body".into())
                        .role(Role::Status)
                        .aria_label(body.clone())
                        .test_support()
                        .mt(px(theme::scaled(6.)))
                        .text_size(px(theme::font_sub()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_dim())
                        .child(body),
                ),
        );

        // ---- the entry step -------------------------------------------------
        if let Some(step) = entry {
            let outcome = super::run_rail::outcome_text(run, step, step.state, None);
            let mut meta = super::kind_word(step.kind).to_owned();
            if let Some(revision) = &revision {
                meta.push_str(&format!(" · revision {revision}"));
            }
            let mut row = div()
                .debug_selector(|| "flow-triage-step".into())
                .flex()
                .items_center()
                .gap(px(theme::scaled(12.)))
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(11.)))
                .bg(theme::window_chrome())
                .border_t_1()
                .border_b_1()
                .border_color(theme::hairline())
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(theme::scaled(40.)))
                        .rounded(px(theme::scaled(8.)))
                        .bg(theme::raised())
                        .child(icon(
                            "icons/icon-clock.svg",
                            px(theme::icon_small()),
                            theme::text_muted(),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .id("flow-triage-step-id")
                                .debug_selector(|| "flow-triage-step-id".into())
                                .role(Role::Heading)
                                .aria_label(step.id.clone())
                                .test_support()
                                .text_size(px(theme::font_heading()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_height(relative(1.3))
                                .text_color(theme::text())
                                .child(step.id.clone()),
                        )
                        .child(
                            div()
                                .id("flow-triage-step-state")
                                .debug_selector(|| "flow-triage-step-state".into())
                                .role(Role::Status)
                                .aria_label(outcome.clone())
                                .test_support()
                                .mt(px(theme::scaled(2.)))
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text_muted())
                                .child(outcome),
                        )
                        .child(
                            div()
                                .id("flow-triage-step-meta")
                                .debug_selector(|| "flow-triage-step-meta".into())
                                .role(Role::Status)
                                .aria_label(meta.clone())
                                .test_support()
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_mono_meta()))
                                .text_color(theme::text_muted())
                                .child(meta),
                        ),
                );
            if let Some(state_word) = badge_word {
                let mut badge = div()
                    .id("flow-triage-edit-badge")
                    .debug_selector(|| "flow-triage-edit-badge".into())
                    .role(Role::Status)
                    .aria_label(state_word.to_owned())
                    .test_support()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(5.)))
                    .h(px(theme::scaled(22.)))
                    .px(px(theme::scaled(8.)))
                    .rounded_full()
                    .bg(theme::raised())
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(badge_color);
                if badge_dot {
                    badge = badge.child(
                        div()
                            .size(px(theme::scaled(6.)))
                            .rounded_full()
                            .bg(badge_color),
                    );
                }
                row = row.child(badge.child(state_word));
            }
            root = root.child(row);
        }

        // ---- document header, editor, status ---------------------------------
        if let Some(editor) = editor {
            root = root.child(
                div()
                    .debug_selector(|| "flow-triage-doc-head".into())
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(8.)))
                    .w_full()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(8.)))
                    .bg(theme::window_chrome())
                    .border_b_1()
                    .border_color(theme::border_light())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_muted())
                    .child("SPECIFICATION · SPEC.MD")
                    .child(div().flex_1())
                    .child("markdown"),
            );
            root = root.child(
                div()
                    .debug_selector(|| "flow-triage-editor-wrap".into())
                    .flex()
                    .flex_col()
                    .w_full()
                    .bg(theme::window_chrome())
                    .px(px(theme::scaled(20.)))
                    .pt(px(theme::scaled(8.)))
                    .pb(px(theme::scaled(12.)))
                    .child(self.render_triage_toolbar(editor, cx))
                    .child(
                        div()
                            .id("flow-triage-editor")
                            .debug_selector(|| "flow-triage-editor".into())
                            .test_support()
                            .w_full()
                            .min_w_0()
                            .child(document::render_flush_editor(
                                editor,
                                theme::font_body(),
                                theme::window_chrome(),
                                "Specification spec.md contents",
                                cx,
                            )),
                    ),
            );
            root = root.child(self.render_triage_status(dirty, saving, save_error, read_error, cx));
        } else {
            // The raw read is one frame behind the open: say so, or name why
            // the brief could not be read.
            let mut reading = div()
                .debug_selector(|| "flow-triage-reading".into())
                .flex()
                .items_center()
                .gap(px(theme::scaled(7.)))
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(14.)))
                .bg(theme::window_chrome())
                .border_t_1()
                .border_color(theme::hairline());
            if let Some(error) = &read_error {
                reading = reading.child(
                    div()
                        .id("flow-triage-error")
                        .debug_selector(|| "flow-triage-error".into())
                        .role(Role::Status)
                        .aria_label(error.clone())
                        .test_support()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::DANGER)
                        .child(error.clone()),
                );
            } else {
                reading = reading
                    .child(motion::spinner(
                        "flow-triage-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::accent_ink(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child("Reading spec.md…"),
                    );
            }
            root = root.child(reading);
        }

        // ---- footer: plan, Open in Documents, Start -------------------------
        let mut footer = div()
            .debug_selector(|| "flow-triage-start-bar".into())
            .flex()
            .items_center()
            .gap(px(theme::scaled(10.)))
            .w_full()
            .px(px(theme::scaled(20.)))
            .py(px(theme::scaled(11.)))
            .bg(theme::surface())
            .border_t_1()
            .border_color(theme::hairline());
        let plan_line = match entry {
            Some(step) => format!(
                "{} planned · starts at {}",
                crate::ui::plural(run.steps.len(), "step"),
                step.id
            ),
            None => format!("{} planned", crate::ui::plural(run.steps.len(), "step")),
        };
        footer = footer.child(
            div()
                .id("flow-triage-plan-line")
                .debug_selector(|| "flow-triage-plan-line".into())
                .role(Role::Status)
                .aria_label(plan_line.clone())
                .test_support()
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(plan_line),
        );
        footer = footer.child(div().flex_1());
        // The reason the primary is disabled sits beside it, whatever holds
        // it: the spec read that has not landed, or an unsaved draft.
        let hint = if editor.is_none() {
            Some(if read_failed {
                "spec.md could not be read"
            } else {
                "Reading spec.md…"
            })
        } else if saving {
            Some("Saving your changes…")
        } else if dirty {
            Some("Save or discard the brief to start")
        } else {
            None
        };
        if let Some(hint) = hint {
            footer = footer.child(
                div()
                    .id("flow-triage-start-hint")
                    .debug_selector(|| "flow-triage-start-hint".into())
                    .role(Role::Status)
                    .aria_label(hint)
                    .test_support()
                    .flex_shrink_0()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(hint),
            );
        }
        let spec_path = run.dir.join("spec.md");
        let click_spec_path = spec_path.clone();
        footer = footer.child(
            div()
                .id("flow-triage-open-documents")
                .debug_selector(|| "flow-triage-open-documents".into())
                .role(Role::Button)
                .a11y_button("Open spec.md in Documents")
                .test_support()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(theme::scaled(5.)))
                .h(px(theme::scaled(28.)))
                .px(px(theme::scaled(8.)))
                .rounded(px(theme::scaled(6.)))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|style| style.bg(theme::raised()))
                .hover(|style| style.bg(theme::raised()))
                .text_size(px(theme::font_sub()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::accent_ink())
                .child(icon(
                    "icons/icon-file.svg",
                    px(theme::icon_tiny()),
                    theme::accent_ink(),
                ))
                .child("Open in Documents")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_artifact(click_spec_path.clone(), window, cx);
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        cx.stop_propagation();
                        this.open_artifact(spec_path.clone(), window, cx);
                    }
                })),
        );
        let blocked = if editor.is_none() {
            // The primary is on every triage frame; while the background read
            // is still in flight it is disabled for the explicit reason, not
            // hidden until the editor exists.
            Some(if read_failed {
                "spec.md could not be read"
            } else {
                "Reading spec.md…"
            })
        } else if dirty {
            Some("Save or discard the spec.md changes before starting the run.")
        } else if saving {
            Some("Saving spec.md; wait for the save to finish.")
        } else {
            None
        };
        if let Some(action) = self.focus_action_element_gated(run, plan, cx, blocked) {
            footer = footer.child(action);
        }
        root = root.child(footer);

        root.into_any_element()
    }

    /// The one confirmation that guards an unsaved `spec.md` draft, over the
    /// whole window when mounted from `window.rs`'s root overlay chain: Save
    /// keeps the work and runs the pending action, Discard drops it and runs
    /// the pending action, Cancel keeps the draft and stays. It reuses the
    /// shared dialog chrome the review modal draws.
    pub(crate) fn render_triage_confirm_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.run_ui.triage.confirm.is_none() {
            if self.run_ui.triage.confirm_restore_focus {
                self.run_ui.triage.confirm_restore_focus = false;
                window.focus(&self.run_focus, cx);
            }
            return None;
        }
        let focus = self
            .run_ui
            .triage
            .confirm_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        if !self.run_ui.triage.confirm_focus_given {
            self.run_ui.triage.confirm_focus_given = true;
            window.focus(&focus, cx);
        }
        let saving = self.run_ui.triage.save == TriageSave::Saving
            || matches!(self.run_ui.triage.confirm, Some(TriageConfirm::Saving(_)));
        let save_error = match &self.run_ui.triage.save {
            TriageSave::Failed(error) => Some(error.clone()),
            _ => None,
        };
        let run_id = self
            .run_ui
            .triage
            .key
            .as_ref()
            .map(|key| key.id.clone())
            .unwrap_or_else(|| "this run".to_owned());
        let title = "Discard the spec.md edits?";
        let escape = cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.cancel_triage_confirm(cx);
            }
        });
        let close_button_click = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.cancel_triage_confirm(cx);
        });
        let scrim_click = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.cancel_triage_confirm(cx);
        });
        let weak = cx.entity().downgrade();
        let cancel_activate = {
            let weak = weak.clone();
            move |_: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                let _ = weak.update(cx, |this, cx| this.cancel_triage_confirm(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let discard_activate = move |window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            let _ = weak.update(cx, |this, cx| this.discard_triage_now(window, cx));
        };
        let weak = cx.entity().downgrade();
        let save_activate = move |window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            let _ = weak.update(cx, |this, cx| this.confirm_save_triage(window, cx));
        };
        let mut body = div()
            .id("flow-triage-confirm-body")
            .debug_selector(|| "flow-triage-confirm-body".into())
            .px(px(theme::scaled(16.)))
            .py(px(theme::scaled(14.)))
            .flex()
            .flex_col()
            .gap(px(theme::scaled(8.)))
            .text_size(px(theme::font_sub()))
            .line_height(relative(1.45))
            .text_color(theme::text_dim())
            .child(format!(
                "spec.md in {run_id} has edits that are not written yet."
            ));
        if saving {
            body = body.child(
                div()
                    .debug_selector(|| "flow-triage-confirm-saving".into())
                    .text_color(theme::text_muted())
                    .child("Saving spec.md…"),
            );
        }
        if let Some(error) = save_error {
            body = body.child(
                div()
                    .debug_selector(|| "flow-triage-confirm-error".into())
                    .text_color(theme::DANGER)
                    .child(error),
            );
        }
        let card = shell::dialog_card()
            .id("flow-triage-confirm-card")
            .debug_selector(|| "flow-triage-confirm-card".into())
            .track_focus(&focus)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(theme::scaled(460.)))
            .max_w(relative(1.))
            .child(shell::dialog_header_element(
                div()
                    .id("flow-triage-confirm-title")
                    .debug_selector(|| "flow-triage-confirm-title".into())
                    .role(Role::Heading)
                    .aria_label(title)
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(theme::font_brand()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
                controls::quiet_close("flow-triage-confirm-x-button", "Close the confirmation")
                    .debug_selector(|| "flow-triage-confirm-x".into())
                    .on_click(close_button_click),
            ))
            .child(body)
            .child(shell::dialog_footer(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::scaled(8.)))
                    .child(review_modal::review_button_action(
                        "flow-triage-confirm-cancel",
                        "Cancel",
                        None,
                        !saving,
                        cancel_activate,
                    ))
                    .child(review_modal::review_button_action(
                        "flow-triage-confirm-discard",
                        "Discard",
                        None,
                        !saving,
                        discard_activate,
                    ))
                    .child(review_modal::review_button_action(
                        "flow-triage-confirm-save",
                        "Save",
                        Some(theme::accent()),
                        !saving,
                        save_activate,
                    )),
            ));
        Some(
            shell::dialog_scrim()
                .id("flow-triage-confirm")
                .debug_selector(|| "flow-triage-confirm".into())
                .role(Role::Dialog)
                .aria_label(title)
                .on_key_down(escape)
                .on_click(scrim_click)
                .child(card)
                .into_any_element(),
        )
    }

    /// The editor's format commands: the kit's own [`Format`] vocabulary, so
    /// the buttons do exactly what the same shortcut in the text does.
    fn render_triage_toolbar(
        &self,
        editor: &Entity<LiveEditorState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bar = div()
            .debug_selector(|| "flow-triage-toolbar".into())
            .flex()
            .items_center()
            .gap(px(theme::scaled(2.)))
            .pb(px(theme::scaled(5.)));
        for (id, label, name, format) in [
            ("flow-triage-bold", "B", "Bold", Format::Bold),
            ("flow-triage-italic", "I", "Italic", Format::Italic),
            ("flow-triage-link", "Link", "Insert link", Format::Link),
            ("flow-triage-h1", "H1", "Heading 1", Format::H1),
            ("flow-triage-h2", "H2", "Heading 2", Format::H2),
            ("flow-triage-list", "List", "Bullet list", Format::Bullet),
            ("flow-triage-code", "Code", "Inline code", Format::Code),
        ] {
            let click_editor = editor.clone();
            let key_editor = editor.clone();
            bar = bar.child(
                div()
                    .id(id)
                    .debug_selector(move || id.to_owned())
                    .role(Role::Button)
                    .a11y_button(name)
                    .test_support()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(theme::scaled(24.)))
                    .min_w(px(theme::scaled(24.)))
                    .px(px(theme::scaled(6.)))
                    .rounded(px(theme::scaled(5.)))
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .hover(|style| style.bg(theme::raised()))
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_muted())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        click_editor.update(cx, |state, cx| {
                            state.apply_format(format, cx);
                            state.focus(window, cx);
                        });
                    }))
                    .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                        if !matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            return;
                        }
                        cx.stop_propagation();
                        key_editor.update(cx, |state, cx| {
                            state.apply_format(format, cx);
                            state.focus(window, cx);
                        });
                    }))
                    .child(label),
            );
        }
        bar.into_any_element()
    }

    /// The row under the editor: save state, save/discard while the draft is
    /// dirty, and any read or write error in the engine's or filesystem's own
    /// words.
    fn render_triage_status(
        &self,
        dirty: bool,
        saving: bool,
        save_error: Option<String>,
        read_error: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div()
            .debug_selector(|| "flow-triage-status-bar".into())
            .flex()
            .items_center()
            .gap(px(theme::scaled(8.)))
            .w_full()
            .px(px(theme::scaled(20.)))
            .py(px(theme::scaled(7.)))
            .bg(theme::surface())
            .border_t_1()
            .border_color(theme::hairline());
        // The save state is the step row's badge: the row keeps only the file
        // this draft belongs to, the real error and the Save/Discard verbs.
        let left = div()
            .id("flow-triage-status")
            .debug_selector(|| "flow-triage-status".into())
            .test_support()
            .flex()
            .items_center()
            .gap(px(theme::scaled(6.)))
            .min_w_0()
            .text_size(px(theme::font_sub()))
            .text_color(if dirty {
                theme::text()
            } else {
                theme::text_muted()
            })
            .when(dirty, |left| {
                left.child(
                    div()
                        .id("flow-triage-dirty")
                        .debug_selector(|| "flow-triage-dirty".into())
                        .size(px(theme::scaled(6.)))
                        .rounded_full()
                        .bg(theme::text()),
                )
            })
            .when(!dirty, |left| {
                left.child(icon(
                    "icons/icon-check.svg",
                    px(theme::icon_tiny()),
                    if save_error.is_some() {
                        theme::DANGER
                    } else {
                        theme::text_muted()
                    },
                ))
            })
            .child(
                div()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child("spec.md"),
            );
        row = row.child(left);
        if let Some(error) = save_error.or(read_error) {
            row = row.child(
                div()
                    .id("flow-triage-error")
                    .debug_selector(|| "flow-triage-error".into())
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::DANGER)
                    .child(error),
            );
        }
        row = row.child(div().flex_1());
        if dirty && !saving {
            row = row.child(div().debug_selector(|| "flow-triage-discard".into()).child(
                controls::button(
                    "flow-triage-discard-button",
                    "Discard",
                    BtnKind::Chip,
                    theme::accent(),
                    theme::font_control(),
                    true,
                    cx.listener(|this, _, window, cx| this.discard_triage(window, cx)),
                ),
            ));
            row = row.child(div().debug_selector(|| "flow-triage-save".into()).child(
                controls::button(
                    "flow-triage-save-button",
                    "Save",
                    BtnKind::Primary(theme::on_accent()),
                    theme::accent(),
                    theme::font_control(),
                    true,
                    cx.listener(|this, _, window, cx| this.save_triage(window, cx)),
                ),
            ));
        }
        row.into_any_element()
    }
}
