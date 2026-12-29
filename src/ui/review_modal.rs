//! The shared review confirmation modal.
//!
//! One centred confirmation table is used by the Changes review bar and by the
//! Run tab's held-result card. The rows are built by the pure
//! [`crate::ui::changes_model::confirmation`] from the pinned graph, the run
//! record, the host's eligibility verdict and the real task branches; this
//! module owns the dialog chrome, the Request changes note, the single host
//! call on confirm, the in-flight/error states and the history seam.
//!
//! Opening pushes exactly one history step. ×, Esc, the scrim, Cancel and Back
//! close it without sending anything; a successful confirm closes it, consumes
//! its history step and waits for the next engine scan instead of mutating the
//! run, diff or task state in memory. An open result gate writes `yes` through
//! [`Host::answer`] — the same question and action the Run card uses — and a
//! held result uses [`Host::approve_held_result`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Window, div,
    px, relative,
};
use gpui_kit::TestSupportExt as _;
use warpui_kit_core::controls;
use warpui_kit_core::shell;

use crate::host::{
    ApproveHeldResultEligibility, Host, RerunFromStepEligibility, ReviewEligibility,
};
use crate::store::RunKey;
use crate::theme;
use crate::ui::changes_model::{
    self, ConfirmContent, ConfirmContext, ConfirmRow, ReviewAction, TaskBranch, TaskStats,
};
use crate::ui::task_read;
use crate::ui::window::FlowApp;

/// What a surface asks the shared confirmation to show.
///
/// The rows are rebuilt from the latest scanned run. `eligibility` is the
/// host's task-scoped verdict the surface already queried; `held_eligibility`
/// is the run-scoped held-result verdict; `stats`/`branches` are the real task
/// facts the Changes desk loaded. The Run held-result action may leave the
/// task facts empty: the modal reads them off the thread for the result scope.
#[derive(Clone, Debug)]
pub(crate) struct ReviewModalRequest {
    pub(crate) key: RunKey,
    pub(crate) action: ReviewAction,
    pub(crate) eligibility: Option<ReviewEligibility>,
    pub(crate) held_eligibility: Option<ApproveHeldResultEligibility>,
    pub(crate) rerun_eligibility: Option<RerunFromStepEligibility>,
    pub(crate) stats: BTreeMap<u32, TaskStats>,
    pub(crate) branches: BTreeMap<u32, TaskBranch>,
}

impl ReviewModalRequest {
    /// The Run held-result card's request: the run-scoped held approval, with
    /// the task facts the modal reads for the real result/cleanup scope.
    pub(crate) fn approve_held(
        key: RunKey,
        held_eligibility: Option<ApproveHeldResultEligibility>,
    ) -> Self {
        Self {
            key,
            action: ReviewAction::ApproveResultHeld,
            eligibility: None,
            held_eligibility,
            rerun_eligibility: None,
            stats: BTreeMap::new(),
            branches: BTreeMap::new(),
        }
    }

    /// The Run selected-step request: rerun from one step, with the engine's
    /// eligibility for the confirmation table. The task facts are not needed.
    pub(crate) fn rerun_from_step(
        key: RunKey,
        step: String,
        rerun_eligibility: Option<RerunFromStepEligibility>,
    ) -> Self {
        Self {
            key,
            action: ReviewAction::RerunFromStep { step },
            eligibility: None,
            held_eligibility: None,
            rerun_eligibility,
            stats: BTreeMap::new(),
            branches: BTreeMap::new(),
        }
    }
}

/// One open confirmation: its action, the real eligibility/facts it was built
/// from, the current rows, and the in-flight/error state.
pub(crate) struct ReviewModalState {
    run_key: RunKey,
    issue: PathBuf,
    action: ReviewAction,
    /// Identifies this exact opening of the confirmation so a background
    /// result from an earlier dialog never lands on a newer one.
    request_id: u64,
    eligibility: Option<ReviewEligibility>,
    held_eligibility: Option<ApproveHeldResultEligibility>,
    rerun_eligibility: Option<RerunFromStepEligibility>,
    stats: BTreeMap<u32, TaskStats>,
    branches: BTreeMap<u32, TaskBranch>,
    content: ConfirmContent,
    error: Option<String>,
    pending: bool,
    /// Whether opening added the history entry this dialog owns. A duplicate
    /// view collapses inside the stack; closing must then consume nothing.
    created_step: bool,
}

static NEXT_REVIEW_MODAL_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

fn next_review_modal_request_id() -> u64 {
    NEXT_REVIEW_MODAL_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

impl ReviewModalState {
    pub(crate) fn content_for_probe(&self) -> ConfirmContent {
        self.content.clone()
    }

    pub(crate) fn error_for_probe(&self) -> Option<String> {
        self.error.clone()
    }

    pub(crate) fn pending_for_probe(&self) -> bool {
        self.pending
    }
}

impl FlowApp {
    /// Open the shared confirmation for `request`, pushing one history step.
    ///
    /// Nothing is opened when a confirmation is already up or the run left the
    /// scan. The real rows are rebuilt here from the latest scanned run; for an
    /// approval the result's task files and recorded branches are read off the
    /// UI thread when the caller could not supply them.
    pub(crate) fn open_review_modal(
        &mut self,
        request: ReviewModalRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.run_ui.review_modal.is_some() {
            return;
        }
        let Some(run) = self.snapshot.find(&request.key).cloned() else {
            return;
        };
        let content = changes_model::confirmation(ConfirmContext {
            run: &run,
            action: &request.action,
            eligibility: request.eligibility.as_ref(),
            held_eligibility: request.held_eligibility.as_ref(),
            rerun_eligibility: request.rerun_eligibility.as_ref(),
            stats: &request.stats,
            branches: &request.branches,
        });
        let before = self.history.len();
        self.push_history();
        let created_step = self.history.len() > before;
        self.review_note.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        let token = self.review_reads.begin();
        let read_tasks = request.action.is_approve()
            && !run.task_rows.is_empty()
            && (request.stats.len() < run.task_rows.len()
                || request.branches.len()
                    < run
                        .task_rows
                        .iter()
                        .filter(|row| row.status.is_resolved())
                        .count());
        let key = request.key.clone();
        self.run_ui.review_modal = Some(ReviewModalState {
            run_key: request.key.clone(),
            issue: run.dir.clone(),
            action: request.action.clone(),
            request_id: next_review_modal_request_id(),
            eligibility: request.eligibility,
            held_eligibility: request.held_eligibility,
            rerun_eligibility: request.rerun_eligibility,
            stats: request.stats,
            branches: request.branches,
            content,
            error: None,
            pending: false,
            created_step,
        });
        window.focus(&self.review_modal_focus, cx);
        cx.notify();
        if !read_tasks {
            return;
        }
        let repo = key.repo.clone();
        let issue = run.dir.clone();
        let read_run = run.clone();
        let numbers: Vec<u32> = run.task_rows.iter().map(|task| task.number).collect();
        let action = request.action;
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let mut stats = BTreeMap::new();
                    let mut branches = BTreeMap::new();
                    for number in numbers {
                        if let Ok(read) = task_read::read_task(&repo, &issue, number, &read_run) {
                            stats.insert(number, TaskStats::from_diff(&read.diff));
                            if read.diff.exists && !read.diff.branch.is_empty() {
                                branches.insert(
                                    number,
                                    TaskBranch {
                                        branch: read.diff.branch.clone(),
                                        worktree: read.diff.worktree.clone(),
                                    },
                                );
                            }
                        }
                    }
                    (stats, branches)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.review_reads.is_current(token) {
                    return;
                }
                let Some(modal) = this.run_ui.review_modal.as_ref() else {
                    return;
                };
                if modal.run_key != key || modal.action != action {
                    return;
                }
                let Some(run) = this.snapshot.find(&key).cloned() else {
                    return;
                };
                let Some(modal) = this.run_ui.review_modal.as_mut() else {
                    return;
                };
                modal.stats.extend(loaded.0);
                modal.branches.extend(loaded.1);
                modal.content = changes_model::confirmation(ConfirmContext {
                    run: &run,
                    action: &modal.action,
                    eligibility: modal.eligibility.as_ref(),
                    held_eligibility: modal.held_eligibility.as_ref(),
                    rerun_eligibility: modal.rerun_eligibility.as_ref(),
                    stats: &modal.stats,
                    branches: &modal.branches,
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the held-result confirmation immediately and read the host's
    /// run-scoped eligibility on the background executor, so the click never
    /// runs git or branch queries on the UI thread. Until the verdict lands
    /// the dialog shows its real scope with `held_eligibility: None`; confirm
    /// remains authoritative on the host regardless of the cached verdict.
    pub(crate) fn request_held_result_modal(
        &mut self,
        key: RunKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_held_result_modal(key.clone(), None, window, cx);
        let Some((request_id, issue)) = self
            .run_ui
            .review_modal
            .as_ref()
            .filter(|modal| modal.run_key == key && modal.action == ReviewAction::ApproveResultHeld)
            .map(|modal| (modal.request_id, modal.issue.clone()))
        else {
            return;
        };
        let host = Arc::clone(&self.host);
        cx.spawn(async move |this, cx| {
            let held = cx
                .background_executor()
                .spawn(async move { host.held_result_eligibility(&issue).ok() })
                .await;
            let _ = this.update(cx, move |this, cx| {
                let Some(current) = this.run_ui.review_modal.as_ref() else {
                    return;
                };
                if current.request_id != request_id || current.pending {
                    return;
                }
                let Some(run) = this.snapshot.find(&key).cloned() else {
                    return;
                };
                let Some(modal) = this.run_ui.review_modal.as_mut() else {
                    return;
                };
                modal.held_eligibility = held;
                modal.content = changes_model::confirmation(ConfirmContext {
                    run: &run,
                    action: &modal.action,
                    eligibility: modal.eligibility.as_ref(),
                    held_eligibility: modal.held_eligibility.as_ref(),
                    rerun_eligibility: modal.rerun_eligibility.as_ref(),
                    stats: &modal.stats,
                    branches: &modal.branches,
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the shared held-result confirmation for the Run tab (Task 24).
    ///
    /// The Run state focus passes the host's run-scoped held verdict; the same
    /// modal, confirm path, error handling and scan wait serve Changes and Run.
    pub(crate) fn open_held_result_modal(
        &mut self,
        key: RunKey,
        held_eligibility: Option<ApproveHeldResultEligibility>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_review_modal(
            ReviewModalRequest::approve_held(key, held_eligibility),
            window,
            cx,
        );
    }

    /// Open the confirmation for rerunning the run from one selected step.
    pub(crate) fn open_rerun_modal(
        &mut self,
        key: RunKey,
        step: String,
        rerun_eligibility: Option<RerunFromStepEligibility>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_review_modal(
            ReviewModalRequest::rerun_from_step(key, step, rerun_eligibility),
            window,
            cx,
        );
    }

    /// Close the confirmation without sending anything, consuming its one
    /// history step. ×, Esc, the scrim, Cancel and Back all land here.
    pub(crate) fn close_review_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .run_ui
            .review_modal
            .as_ref()
            .is_none_or(|modal| modal.pending)
        {
            return;
        }
        let Some(created_step) = self
            .run_ui
            .review_modal
            .take()
            .map(|modal| modal.created_step)
        else {
            return;
        };
        self.review_note.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        if created_step {
            let before = self.history.len();
            self.go_back(window, cx);
            if self.history.len() == before {
                self.focus_screen(window, cx);
            }
        } else {
            self.focus_screen(window, cx);
        }
        cx.notify();
    }

    /// Confirm the open action: validate the note, make exactly one host call,
    /// keep the dialog open with the engine's error on failure, and close and
    /// wait for the scan on success.
    pub(crate) fn confirm_review_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.run_ui.review_modal.as_ref() else {
            return;
        };
        if modal.pending {
            return;
        }
        let action = modal.action.clone();
        let issue = modal.issue.clone();
        let run_key = modal.run_key.clone();
        let note = self.review_note.read(cx).value().trim().to_owned();
        if action.note_required() && note.is_empty() {
            let message = match action {
                ReviewAction::SkipTask { .. } => {
                    "Write why the task is being skipped before skipping it."
                }
                _ => "Write what should change before sending it back.",
            };
            if let Some(modal) = self.run_ui.review_modal.as_mut() {
                modal.error = Some(message.to_owned());
            }
            cx.notify();
            return;
        }
        let request_id = next_review_modal_request_id();
        if let Some(modal) = self.run_ui.review_modal.as_mut() {
            modal.pending = true;
            modal.error = None;
            modal.request_id = request_id;
        }
        cx.notify();

        // Paint the pending state now and run the blocking host verb off the
        // UI thread; the modal only closes or shows the engine's error once
        // the worker reports back to the foreground.
        let host = Arc::clone(&self.host);
        cx.spawn_in(window, async move |this, cx| {
            let verb_action = action.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { run_review_modal_verb(&host, &issue, &verb_action, &note) })
                .await;
            let _ = this.update_in(cx, move |this, window, cx| {
                this.finish_review_modal_confirm(
                    request_id, &run_key, &action, outcome, window, cx,
                );
            });
        })
        .detach();
    }

    fn finish_review_modal_confirm(
        &mut self,
        request_id: u64,
        run_key: &RunKey,
        action: &ReviewAction,
        outcome: std::result::Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.run_ui.review_modal.as_ref() else {
            return;
        };
        if current.request_id != request_id
            || current.run_key != *run_key
            || current.action != *action
        {
            return;
        }
        let modal_created_step = current.created_step;
        match outcome {
            Ok(()) => {
                match action {
                    ReviewAction::ApproveResultOpen { question }
                    | ReviewAction::HoldResultOpen { question } => {
                        self.run_ui.answer_pending = Some(question.clone());
                        self.run_ui.answer_error = None;
                        self.screens.note_gate_answered(question.clone(), cx);
                    }
                    ReviewAction::ApproveResultHeld => {
                        self.run_ui.held_approval_pending = true;
                        self.screens.note_held_approved(cx);
                    }
                    ReviewAction::RequestChanges { .. }
                    | ReviewAction::RestartFromCode { .. }
                    | ReviewAction::RestoreLastGood { .. }
                    | ReviewAction::SkipTask { .. }
                    | ReviewAction::RerunFromStep { .. } => {}
                }
                self.run_ui.review_modal = None;
                self.review_note.update(cx, |state, cx| {
                    state.set_value("", window, cx);
                });
                // The overlay is over the same view: consume the one step
                // opening pushed without re-applying the view, so the engine's
                // next scan is what paints the result.
                if modal_created_step {
                    let _ = self.history.back();
                }
                self.focus_screen(window, cx);
                cx.notify();
            }
            Err(error) => {
                if let Some(modal) = self.run_ui.review_modal.as_mut() {
                    modal.pending = false;
                    modal.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// The shared confirmation dialog: a centred card over the window with the
    /// real table rows, the required Request changes note, the engine error,
    /// and Cancel/Confirm.
    pub(crate) fn render_review_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(modal) = self.run_ui.review_modal.as_ref() else {
            return div().into_any_element();
        };
        let content = modal.content.clone();
        let error = modal.error.clone();
        let pending = modal.pending;
        let note_empty = self.review_note.read(cx).value().trim().is_empty();
        let can_confirm = !pending && (!content.note_required || !note_empty);
        let title = content.title.to_owned();

        let close_x = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.close_review_modal(window, cx);
        });
        let close_scrim = cx.listener(|this, _, window, cx| {
            this.close_review_modal(window, cx);
        });
        let close_cancel = cx.listener(|this, _: &(), window, cx| {
            cx.stop_propagation();
            this.close_review_modal(window, cx);
        });
        let confirm_click = cx.listener(|this, _: &(), window, cx| {
            cx.stop_propagation();
            this.confirm_review_modal(window, cx);
        });
        let escape = cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_review_modal(window, cx);
            }
        });

        let title_el = div().flex_1().min_w_0().flex().flex_col().child(
            div()
                .id("flow-review-title")
                .debug_selector(|| "flow-review-title".into())
                .role(Role::Heading)
                .aria_label(format!("{title} confirmation"))
                .test_support()
                .text_size(px(theme::font_brand()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title.clone()),
        );
        let header = shell::dialog_header_element(
            title_el,
            controls::quiet_close("flow-review-x-button", "Close the confirmation")
                .debug_selector(|| "flow-review-x".into())
                .on_click(close_x),
        );

        let mut body = div()
            .id("flow-review-body")
            .debug_selector(|| "flow-review-body".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(12.)))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(theme::scaled(16.)))
            .py(px(theme::scaled(14.)));
        if let Some(helper) = content.helper.clone() {
            body = body.child(
                div()
                    .id("flow-review-modal-helper")
                    .role(Role::Status)
                    .aria_label(helper.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(helper),
            );
        }

        let mut table = div()
            .id("flow-review-table")
            .debug_selector(|| "flow-review-table".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .w_full();
        for row in &content.rows {
            table = table.child(confirm_row(row));
        }
        body = body.child(table);

        if content.note_required {
            let note_label = match modal.action {
                ReviewAction::SkipTask { .. } => {
                    "Why is this task being skipped? This reason is saved on the task file and \
                     in the run record."
                }
                _ => "What should change? This note goes back to code.",
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("flow-review-note-label")
                            .debug_selector(|| "flow-review-note-label".into())
                            .role(Role::Status)
                            .aria_label(note_label)
                            .test_support()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(note_label),
                    )
                    .child(warpui_kit_core::field::text(
                        "flow-review-note",
                        &self.review_note,
                        window,
                        cx,
                    )),
            );
        }
        if let Some(error) = &error {
            body = body.child(
                div()
                    .id("flow-review-error")
                    .debug_selector(|| "flow-review-error".into())
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        if pending {
            body = body.child(
                div()
                    .id("flow-review-pending")
                    .debug_selector(|| "flow-review-pending".into())
                    .role(Role::Status)
                    .aria_label("Sending to the engine; waiting for the scan.")
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("Sending to the engine; waiting for the scan."),
            );
        }

        let cancel = review_button_action(
            "flow-review-cancel",
            "Cancel",
            None,
            !pending,
            move |window, cx| {
                close_cancel(&(), window, cx);
            },
        );
        let confirm_button = review_button_action(
            "flow-review-confirm",
            content.confirm_label,
            Some(if content.destructive {
                theme::DANGER
            } else {
                theme::accent()
            }),
            can_confirm,
            move |window, cx| {
                confirm_click(&(), window, cx);
            },
        );
        let mut confirm = div().child(confirm_button);
        if content.destructive {
            confirm = confirm.debug_selector(|| "flow-review-destructive".into());
        }
        let footer = shell::dialog_footer(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("flow-review-confirm-notice")
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .role(Role::Status)
                        .aria_label("Nothing is sent until you confirm.")
                        .test_support()
                        .child("Nothing is sent until you confirm."),
                )
                .child(cancel)
                .child(confirm),
        );

        shell::dialog_scrim()
            .id("flow-review-modal")
            .debug_selector(|| "flow-review-modal".into())
            .role(Role::Dialog)
            .aria_label(title)
            .on_key_down(escape)
            .on_click(close_scrim)
            .child(
                shell::dialog_card()
                    .id("flow-review-card")
                    .debug_selector(|| "flow-review-card".into())
                    .track_focus(&self.review_modal_focus)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(theme::scaled(640.)))
                    .max_w(relative(1.))
                    .max_h(relative(0.92))
                    .child(header)
                    .child(body)
                    .child(footer),
            )
            .into_any_element()
    }
}

/// One table row: the quiet label on the left, the real fact on the right.
fn confirm_row(row: &ConfirmRow) -> AnyElement {
    let slug = row.label.to_ascii_lowercase().replace(' ', "-");
    let selector = format!("flow-review-row-{slug}");
    let label_id = format!("flow-review-label-{slug}");
    let value_id = format!("flow-review-value-{slug}");
    let value = row.value.clone();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .items_start()
        .gap(px(12.))
        .w_full()
        .child(
            div()
                .id(SharedString::from(label_id))
                .role(Role::Status)
                .aria_label(row.label)
                .test_support()
                .flex_shrink_0()
                .w(px(102.))
                .text_size(px(theme::font_meta()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(row.label),
        )
        .child(
            div()
                .id(SharedString::from(value_id))
                .role(Role::Status)
                .aria_label(value.clone())
                .test_support()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(theme::font_meta()))
                .line_height(relative(1.45))
                .text_color(theme::text())
                .child(value),
        )
        .into_any_element()
}

/// Run one confirmed review verb against the engine host. Blocking: callers
/// run this on the background executor, never on the UI thread.
fn run_review_modal_verb(
    host: &Host,
    issue: &Path,
    action: &ReviewAction,
    note: &str,
) -> std::result::Result<(), String> {
    match action {
        ReviewAction::ApproveResultOpen { question }
        | ReviewAction::HoldResultOpen { question } => host
            .answer(issue, question, action.result_answer().unwrap_or("yes"))
            .map(|_| ())
            .map_err(|error| error.to_string()),
        ReviewAction::ApproveResultHeld => host
            .approve_held_result(issue)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        ReviewAction::RequestChanges { task } => host
            .request_changes(issue, *task, note)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        ReviewAction::RestartFromCode { task } => host
            .restart_from_code(issue, *task)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        ReviewAction::RestoreLastGood { task } => host
            .restore_last_good(issue, *task)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        ReviewAction::SkipTask { task } => host
            .skip_task(issue, *task, note)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        ReviewAction::RerunFromStep { step } => host
            .rerun_from_step(issue, step)
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

/// Keys that activate a button from its keyboard handler.
pub(crate) fn is_activation_key(key: &str) -> bool {
    matches!(key, "enter" | "space" | " ")
}

/// The label ink for a filled button: `DANGER` carries `ON_DANGER`, other
/// fills carry the palette's `on_accent`.
fn filled_text_color(fill: gpui::Rgba) -> gpui::Rgba {
    if fill == theme::DANGER {
        warpui_kit_core::palette::ON_DANGER
    } else {
        theme::on_accent()
    }
}

/// The keyboard-operable review control used by the shared confirmation and
/// the Changes review bar: a real tab stop that activates on Enter or Space,
/// with its accessible name and a visible focus treatment. A disabled one
/// stays visible at half opacity, announces itself as unavailable, and its
/// handlers guard the activation.
type Activate = Rc<dyn Fn(&mut Window, &mut gpui::App)>;

pub(crate) fn review_button_action(
    id: impl Into<SharedString>,
    label: &str,
    accent: Option<gpui::Rgba>,
    enabled: bool,
    on_activate: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let selector: SharedString = id.into();
    let debug = selector.clone();
    let activate: Activate = Rc::new(on_activate);
    let click_activate = Rc::clone(&activate);
    let key_activate = activate;
    let accessible = if enabled {
        label.to_owned()
    } else {
        format!("{label}, unavailable")
    };
    let mut button = div()
        .id(selector)
        .debug_selector(move || debug.to_string())
        .role(Role::Button)
        .aria_label(accessible)
        .test_support()
        .tab_index(0)
        .focus_visible(|style| style.bg(theme::raised()))
        .flex_shrink_0()
        .h(shell::control_height())
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            if enabled {
                click_activate(window, cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if is_activation_key(event.keystroke.key.as_str()) {
                window.prevent_default();
                cx.stop_propagation();
                if enabled {
                    key_activate(window, cx);
                }
            }
        })
        .child(label.to_owned());
    button = match accent {
        Some(fill) => button
            .bg(fill)
            .text_color(filled_text_color(fill))
            .when(enabled, |button| button.hover(|style| style.opacity(0.9))),
        None => button
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::panel())
            .text_color(theme::text())
            .when(enabled, |button| {
                button.hover(|style| style.bg(theme::raised()))
            }),
    };
    if !enabled {
        button = button.opacity(0.5);
    }
    button.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{filled_text_color, is_activation_key};
    use crate::theme;

    #[test]
    fn activation_keys_are_enter_and_space_only() {
        assert!(is_activation_key("enter"));
        assert!(is_activation_key("space"));
        assert!(is_activation_key(" "));
        for key in ["escape", "tab", "up", "down", "a", ""] {
            assert!(!is_activation_key(key), "{key} must not activate a button");
        }
    }

    #[test]
    fn danger_fill_uses_on_danger_and_other_fills_use_on_accent() {
        assert_eq!(
            filled_text_color(theme::DANGER),
            warpui_kit_core::palette::ON_DANGER
        );
        assert_eq!(filled_text_color(theme::accent()), theme::on_accent());
    }
}
