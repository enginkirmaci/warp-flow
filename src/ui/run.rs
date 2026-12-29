//! The Run tab's workspace: a main column and the sticky Steps rail, split
//! 60/40 by default and remembered in the session's [`ViewState`]. The main
//! column carries the state focus (a unified triage band for Needs triage from
//! [`run_triage`], or the persistent Waiting on you card and its Open brief
//! from [`run_question`]) and the selected step's complete real record from
//! [`run_record`]. The rail itself lives in [`run_rail`]; its split, selection
//! and group state all come from the foundation state rather than a copy.

#[path = "run_question.rs"]
mod run_question;
#[path = "run_rail.rs"]
pub(crate) mod run_rail;
#[path = "run_record.rs"]
mod run_record;
#[path = "run_triage.rs"]
pub(crate) mod run_triage;

pub(crate) use crate::ui::copy::count_word;
pub(crate) use run_question::BriefState;
pub(crate) use run_record::RecordState;
pub(crate) use run_triage::TriageEdit;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, ClipboardItem, Context, FontWeight, KeyDownEvent, MouseButton,
    SharedString, Window, anchored, deferred, div, point, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use warp_flow_core::graph::StepKind;
use warpui_kit_core::controls::{self, BtnKind};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y, icon, motion, shell};

use crate::explain;
use crate::host::{AnswerOutcome, Phase, RunSnapshot};
use crate::store::{
    self, LogGroup, Question, Run, RunKey, RunRow, RunState, StepState, StepView, outcome_state,
};
use crate::theme;
use crate::ui::actions::{self, Primary};
use crate::ui::run_timing::{LiveProgress, running_evidence};
use crate::ui::view_state::{RAIL_RATIO_MAX, RAIL_RATIO_MIN};
use crate::ui::window::{FlowApp, ensure_document};

/// The per-run state the Run tab prepares before it draws: the folder the
/// host's verbs take, the key the document slot compares, and the open
/// question. It is copied from the scan (cheap fields, plus the question only
/// while one is open) so the frame can borrow the run from the snapshot and
/// still mutate this window's state, instead of cloning a whole `Run` every
/// frame.
pub(crate) struct RunPrep {
    pub dir: PathBuf,
    pub key: crate::store::RunKey,
    pub question: Option<Question>,
}

impl FlowApp {
    // ---- entry points ------------------------------------------------------

    /// Close the run pane: the same thing `Escape` does, in the one place a
    /// probe can also call. A dirty triage draft is not dropped by leaving:
    /// the one confirmation opens first and keeps the pane until the person
    /// chooses.
    pub(crate) fn close_run_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.triage_guard_dirty_for(run_triage::TriagePendingAction::CloseScreen, cx) {
            return;
        }
        // Delegate to the shared close seam so Escape and Back both push
        // history, clear the detail and persist `last_view`.
        self.close_detail(cx);
        if self.screen.is_none() && self.selected_run.is_none() {
            self.answer_field
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.answer_area
                .update(cx, |state, cx| state.set_value("", window, cx));
            window.focus(&self.board_focus, cx);
        }
        cx.notify();
    }

    /// The run pane's own keys. Escape goes back; nothing here is a
    /// window-level handler.
    fn handle_run_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The triage brief is a live editor inside the Run column: its keys
        // belong to the text, and Escape leaves the editor instead of closing
        // the run.
        if self.triage_editor_focused(window, cx) {
            if event.keystroke.key == "escape" {
                window.focus(&self.run_focus, cx);
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.key == "escape" && self.run_ui.triage.confirm.is_some() {
            self.cancel_triage_confirm(cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && self.run_ui.run_menu_open {
            self.close_run_menu(cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" {
            self.close_run_screen(window, cx);
            cx.stop_propagation();
            return;
        }
        // Tab/arrow pane navigation belongs to the pane itself. A focused
        // control inside the Run screen (a radio, the prompt field, a button)
        // keeps Tab for the next control in the card; only the pane root hands
        // Tab to the Runs list beside it.
        let pane_focused = window
            .focused(cx)
            .is_some_and(|focused| focused == self.run_focus);
        if !pane_focused {
            // Inside the pane, Tab walks the card's own controls; only the
            // pane root hands Tab to the Runs list beside it.
            if event.keystroke.key == "tab" {
                if event.keystroke.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.key == "tab" && !event.keystroke.modifiers.shift {
            // From the pane root, Tab enters the pane's controls; Shift+Tab
            // still hands the keyboard to the Runs list on the left.
            window.focus_next(cx);
            cx.stop_propagation();
            return;
        }
        if let Some(direction) = warpui_kit_core::pane_nav::direction(event)
            && self
                .pane_nav
                .move_from(&self.run_focus, direction, window, cx)
        {
            cx.stop_propagation();
        }
    }

    /// Write one answer through the host's single writer, then let the next
    /// scan move the run. The engine owns every other transition.
    fn submit_answer(
        &mut self,
        question: Question,
        answer: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One answer is in flight per question: until the next scan closes
        // the card, a second press must not write the file again.
        if self.run_ui.answer_pending.as_ref() == Some(&question.path) {
            return;
        }
        let answer = answer.trim().to_owned();
        if answer.is_empty() {
            self.run_ui.answer_error = Some("Pick an option or write an answer.".to_owned());
            cx.notify();
            return;
        }
        let Some(issue) = self.run_ui.issue.clone() else {
            self.run_ui.answer_error =
                Some("The run screen lost its issue folder; reopen the run.".to_owned());
            cx.notify();
            return;
        };
        // The host owns the one file the app writes, so the run screen and the
        // door share a writer and the engine owns every other transition. A
        // run this window was driving to its question continues on the same
        // click: the answer is what the engine waited for. The pick stays in
        // `run_multi` until the scan closes the card, so the picked option
        // keeps its fill for the frame in between.
        self.run_ui.answer_pending = Some(question.path.clone());
        match self.host.answer(&issue, &question.path, &answer) {
            Ok(AnswerOutcome::Resumed | AnswerOutcome::Recorded) => {
                self.run_ui.answer_error = None;
                self.answer_field
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.answer_area
                    .update(cx, |state, cx| state.set_value("", window, cx));
                cx.notify();
            }
            Err(error) => {
                self.run_ui.answer_pending = None;
                self.run_ui.answer_error = Some(error);
                cx.notify();
            }
        }
    }

    // ---- driving the run ---------------------------------------------------

    /// Start a fresh run for the open screen's issue.
    pub(crate) fn start_run(&mut self, issue: PathBuf, cx: &mut Context<Self>) {
        match self.host.start(&issue) {
            Ok(()) => self.run_ui.action_error = None,
            Err(error) => {
                self.run_ui.action_error =
                    Some(crate::ui::preflight::error_with_fixes(&issue, error));
            }
        }
        cx.notify();
    }

    /// Ask the host to pause the open run at its next step boundary.
    pub(crate) fn pause_run(&mut self, issue: PathBuf, cx: &mut Context<Self>) {
        match self.host.pause(&issue) {
            Ok(()) => self.run_ui.action_error = None,
            Err(error) => self.run_ui.action_error = Some(error),
        }
        cx.notify();
    }

    /// Continue the open run from its record, or take over a run another
    /// process is driving: the same takeover `warp-flow-cli run` does.
    pub(crate) fn resume_run(&mut self, issue: PathBuf, cx: &mut Context<Self>) {
        match self.host.resume(&issue) {
            Ok(()) => self.run_ui.action_error = None,
            Err(error) => {
                self.run_ui.action_error =
                    Some(crate::ui::preflight::error_with_fixes(&issue, error));
            }
        }
        cx.notify();
    }

    /// Retry the step a blocked run stopped on.
    ///
    /// The host's retry verb is the one resume that says *why*: the engine opens
    /// a new attempt window for the blocked step and records it in `run.md`. A
    /// plain resume would continue the record with the budgets it already spent,
    /// which is what every other continuation (a pause, an answer, a takeover)
    /// wants and what a Retry must not have.
    pub(crate) fn retry_run(&mut self, issue: PathBuf, cx: &mut Context<Self>) {
        match self.host.retry(&issue) {
            Ok(()) => self.run_ui.action_error = None,
            Err(error) => {
                self.run_ui.action_error =
                    Some(crate::ui::preflight::error_with_fixes(&issue, error));
            }
        }
        cx.notify();
    }

    /// Abandon the open run at its next step boundary, after the confirmation.
    pub(crate) fn abandon_run(&mut self, issue: PathBuf, cx: &mut Context<Self>) {
        self.run_ui.abandon_confirm = None;
        match self.host.abandon(&issue) {
            Ok(()) => self.run_ui.action_error = None,
            Err(error) => self.run_ui.action_error = Some(error),
        }
        cx.notify();
    }

    /// Delete an abandoned run for good after its confirmation. The store is
    /// re-read at once so the folder leaves the board and the open detail in
    /// the same breath as the delete.
    pub(crate) fn delete_run(&mut self, key: crate::store::RunKey, cx: &mut Context<Self>) {
        self.run_ui.delete_confirm = None;
        let Some(run) = self.snapshot.find(&key).cloned() else {
            return;
        };
        match crate::run_delete::RunDelete::from_run(&run).delete() {
            Ok(_) => {
                self.run_ui.action_error = None;
                self.refresh_now(cx);
            }
            Err(error) => self.run_ui.action_error = Some(error),
        }
        cx.notify();
    }

    /// Archive or restore the open run. The marker is in the issue folder, so
    /// the effect travels with the record; a fresh scan updates the board and
    /// leaves the open detail where it is, now showing the other verb.
    pub(crate) fn archive_run(&mut self, issue: PathBuf, archived: bool, cx: &mut Context<Self>) {
        match crate::run_archive::set_archived(&issue, archived) {
            Ok(()) => {
                self.run_ui.action_error = None;
                self.refresh_now(cx);
            }
            Err(error) => self.run_ui.action_error = Some(error),
        }
        cx.notify();
    }

    // ---- rendering ---------------------------------------------------------

    /// Prepare the Run tab for `prep`: the host's key, the pick reset and the
    /// question's rendered document. Everything here mutates this window's
    /// state, so it runs before the frame borrows the run to draw it.
    pub(crate) fn prepare_run_body(
        &mut self,
        prep: RunPrep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The host keys its runs by the issue folder; every action below uses
        // this one, which the scan resolved before the frame.
        // The window owns one answer field for every run and every question,
        // so its text is scoped to the question it was typed for. The card
        // closed, the pane moved to another run, or the first open question
        // changed: the draft, the ticks and the rejection detail from the last
        // card have no meaning on the next one. A frame on the same open
        // question keeps all three.
        let question_path = prep.question.as_ref().map(|question| question.path.clone());
        let had_question = self.run_ui.answer_for.is_some();
        let switched_run = self.run_ui.issue.as_deref() != Some(prep.dir.as_path());
        let switched_question = self.run_ui.answer_for != question_path;
        let stale_draft = question_path.is_none()
            && (!self.answer_field.read(cx).value().is_empty()
                || !self.answer_area.read(cx).value().is_empty());
        if switched_run || switched_question || stale_draft {
            self.run_ui.multi.clear();
            self.run_ui.answer_pending = None;
            self.run_ui.answer_error = None;
            self.answer_field
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.answer_area
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        if switched_run {
            self.run_ui.record = RecordState::default();
            self.run_ui.held_approval_pending = false;
            self.run_ui.explain = crate::ui::run_explain::ExplainState::default();
            self.refresh_explain_availability(cx);
        }
        // The question title takes focus once when a question arrives, so a
        // screen reader announces what the run is waiting for; its handles are
        // created lazily and survive later frames of the same card.
        let question_title = if prep.question.is_some() {
            let title = self
                .run_ui
                .question_title
                .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone();
            if self.run_ui.question_yes.is_none() {
                self.run_ui.question_yes = Some(cx.focus_handle().tab_stop(true));
            }
            if self.run_ui.question_no.is_none() {
                self.run_ui.question_no = Some(cx.focus_handle().tab_stop(true));
            }
            Some(title)
        } else {
            None
        };
        if switched_question {
            if let Some(title) = question_title {
                window.focus(&title, cx);
            } else if had_question {
                window.focus(&self.run_focus, cx);
            }
        }
        // The held approval's pending flag lasts only until the scan shows the
        // marker gone (or the record no longer held); it must never track a
        // later run, gate or question.
        let still_held = self.snapshot.find(&prep.key).is_some_and(is_held);
        if !still_held {
            self.run_ui.held_approval_pending = false;
        }
        // A plan's field is a prompt for analyze unless the person chose to
        // approve; the other approvals keep an optional note beside a side.
        let placeholder = match prep.question.as_ref() {
            Some(question) if question.kind == "approve" && question.asked_by == "approve-plan" => {
                if self.run_ui.multi.iter().any(|choice| choice == "yes") {
                    "Add a note to your approval (optional)"
                } else {
                    "Write a prompt for analyze (optional)"
                }
            }
            Some(question) if question.kind == "approve" => "Add a note (optional)",
            _ => "Or write the answer yourself",
        };
        if self
            .answer_field
            .read(cx)
            .presentation()
            .placeholder()
            .as_ref()
            != placeholder
        {
            self.answer_field.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx)
            });
        }
        // A brief belongs to the question it was opened for: if the scan moved
        // to another question (or closed it), the overlay goes with it.
        let brief_stale = self.run_ui.brief.as_ref().is_some_and(|brief| {
            switched_run || question_path.as_deref() != Some(brief.question_path.as_path())
        });
        if brief_stale {
            let had_brief = self.run_ui.brief.take().is_some();
            if had_brief {
                window.focus(&self.run_focus, cx);
            }
        }
        self.run_ui.answer_for = question_path;
        self.run_ui.issue = Some(prep.dir);
        self.ensure_run_menu_focus(cx);
        self.prepare_run_record(&prep.key, window, cx);
        self.prepare_triage(&prep.key, window, cx);
        // The first time a run opens, its rail groups start expanded so the
        // Steps are readable at once. The close group only opens when the run's
        // current step lives there, matching the design's default; after that
        // the expanded set is the session's view state and a folded group stays
        // folded.
        if self.view_state.run(&prep.key).is_none()
            && let Some(run) = self.snapshot.find(&prep.key)
        {
            let current = run.current_step_and_task().0;
            for group in run_rail::groups(run) {
                let contains_current = group.step_ids.contains(&current);
                let open = match group.name.as_str() {
                    "Close" => contains_current,
                    "Plan" => contains_current || current == "—" || current.is_empty(),
                    _ => true,
                };
                self.view_state
                    .set_group_expanded(&prep.key, group.name, open);
            }
        }
        if let Some(question) = &prep.question {
            // The editor slot holds the single brief (or question body) the
            // question card renders inline; its path is not content.
            let source = self
                .snapshot
                .find(&prep.key)
                .map(|run| run_question::question_doc_source(run, question))
                .unwrap_or_else(|| run_question::question_markdown(&question.body));
            ensure_document(
                &mut self.run_ui.question,
                &prep.key,
                source,
                self.run_ui.issue.clone(),
                window,
                cx,
            );
        } else {
            self.run_ui.question = None;
        }
    }

    /// Whether this window's host is actually driving `run`. A record that
    /// says running while no worker here drives it is a takeover: nothing in
    /// the window may claim motion over it, and the band says why Resume is
    /// the one verb.
    pub(crate) fn run_driven(&self, run: &Run) -> bool {
        self.host_snapshot
            .run(&run.dir)
            .is_some_and(|host| host.phase.is_driving())
    }

    /// The owner line of another warp-flow process driving a run in this
    /// run's repository, when this window's host is not driving it: the
    /// repository's run lock is held elsewhere (the CLI, another window), so
    /// the record's `running` is live and the work is continuing there.
    pub(crate) fn run_elsewhere(&self, run: &Run) -> Option<&str> {
        if self.run_driven(run) {
            return None;
        }
        self.snapshot
            .repos
            .iter()
            .find(|repo| repo.path == run.key.repo)
            .and_then(|repo| repo.driver.as_deref())
    }

    /// Another run holding `run`'s repository's run lock right now, named for
    /// the reason a Start/Resume/Retry is disabled before the click.
    ///
    /// - This window's host driving another run in the repository names that
    ///   run by issue id, by the same root-or-under-root rule `Host::begin`
    ///   refuses with.
    /// - Another warp-flow process holding the repository's run lock names the
    ///   running record when the scan has one, else the lock's owner line.
    /// - The run's own record being driven is not "busy": that is the
    ///   `run_elsewhere` path, which keeps the takeover/gone verbs honest.
    pub(crate) fn repo_busy_for(&self, run: &Run) -> Option<actions::RepoBusy> {
        let repo = self
            .snapshot
            .repos
            .iter()
            .find(|repo| repo.path == run.key.repo);
        let root = repo
            .and_then(|repo| repo.root.as_deref())
            .unwrap_or(run.key.repo.as_path());
        if let Some(active) = self.host_snapshot.driving_in_repo(root) {
            if active.issue != run.dir {
                let id = active
                    .issue
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| active.issue.display().to_string());
                return Some(actions::RepoBusy::Run(id));
            }
            return None;
        }
        if self.run_driven(run) {
            return None;
        }
        let driver = repo.and_then(|repo| repo.driver.as_deref())?;
        // The repository's run lock is held by another process (or by this
        // window's host before its snapshot named the run). Name the running
        // record when the scan has one; otherwise the lock owner is the only
        // honest name.
        let other = repo.and_then(|repo| {
            repo.runs
                .iter()
                .find(|other| other.dir != run.dir && other.status.is_running() && !other.archived)
                .map(|other| other.key.id.clone())
        });
        if other.is_none() && run.status.is_running() {
            // This run's own running record is the lock holder: the
            // `run_elsewhere` path already describes it as driven elsewhere.
            return None;
        }
        Some(actions::RepoBusy::Process {
            owner: driver.to_owned(),
            run: other,
        })
    }

    /// Whether the run is being driven at all — by this window's host or by
    /// another warp-flow process holding the repository's run lock: the one
    /// input that lets a spinner turn and a step's motion read true.
    pub(crate) fn run_active(&self, run: &Run) -> bool {
        self.run_driven(run) || self.run_elsewhere(run).is_some()
    }

    /// The Run tab's workspace body, borrowed from the snapshot: the main
    /// column (state focus or waiting question, then the selected step's real
    /// record) beside the sticky Steps rail.
    pub(crate) fn render_run_body(
        &self,
        run: &Run,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = self.host_snapshot.run(&run.dir).cloned();
        let phase = host.as_ref().map(|host_run| host_run.phase);
        let question = run.question.as_ref();
        let current = run.current_step_and_task().0;
        let selected = self.view_state.resolve_step(
            &run.key,
            run.steps.iter().map(|step| step.id.clone()),
            Some(current.as_str()),
        );
        let mut column = div().flex().flex_col().w_full();

        for error in run_error_lines(self.run_ui.action_error.as_deref(), host.as_ref()) {
            column = column.child(
                div()
                    .w_full()
                    .px(px(theme::scaled(20.)))
                    .pt(px(theme::scaled(8.)))
                    .child(action_error_line(&error)),
            );
        }
        if phase == Some(Phase::Failed)
            && !is_blocked(run, phase)
            && explain::state_eligible(run, host.as_ref()).is_ok()
        {
            column = column.child(
                div()
                    .w_full()
                    .px(px(theme::scaled(20.)))
                    .pb(px(theme::scaled(8.)))
                    .child(self.render_explain_blocked_button(run, host.as_ref(), cx)),
            );
        }
        let paused = is_paused(run, phase);
        let workflow_band = || {
            run.workflow_note.as_ref().map(|note| {
                div()
                    .w_full()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(12.)))
                    .child(workflow_note_row(note))
                    .into_any_element()
            })
        };

        // Concept A center: an open question on its own step renders the full
        // brief once above a pinned answer bar (no second copy of the spec
        // below). Inspecting another step shows that record with a quiet way
        // back to the question.
        let question_on_step = question.filter(|q| {
            !run.status.is_terminal() && selected.as_deref() == Some(q.asked_by.as_str())
        });
        let mut pinned_answer: Option<AnyElement> = None;
        if let Some(q) = question_on_step {
            if paused {
                column = column.child(self.render_paused_focus(run, host.as_ref(), cx));
            }
            if let Some(band) = agent_fallback_band(run) {
                column = column.child(band);
            }
            column = column.child(self.render_question_context(run, q, cx));
            column = column.children(workflow_band());
            pinned_answer = Some(self.render_question_answer_bar(run, q, phase, window, cx));
        } else if let Some(q) = question.filter(|_| !run.status.is_terminal()) {
            let q_step = q.asked_by.clone();
            let q_task = q
                .task
                .as_deref()
                .and_then(|task| task.trim().parse::<u32>().ok());
            column = column.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(10.)))
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(8.)))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(format!("Decision waiting on you: {}", q.asked_by)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("flow-return-to-question")
                            .debug_selector(|| "flow-return-to-question".into())
                            .role(gpui::Role::Button)
                            .aria_label(format!("Return to {q_step} question"))
                            .test_support()
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(|style| style.bg(theme::raised()))
                            .rounded(px(5.))
                            .px(px(theme::scaled(8.)))
                            .py(px(theme::scaled(3.)))
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::accent_ink())
                            .hover(|style| style.bg(theme::raised()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.select_rail_step(q_step.clone(), q_task, window, cx);
                            }))
                            .child("Return to answer"),
                    ),
            );
            if let Some(band) = agent_fallback_band(run) {
                column = column.child(band);
            }
            if let Some(record) = self.render_selected_step_record(run, window, cx) {
                column = column.child(record);
            }
            column = column.children(workflow_band());
        } else {
            if let Some(focus) = self.render_state_focus(run, host.as_ref(), cx) {
                column = column.child(focus);
            }
            if let Some(band) = self.render_run_preflight(run, phase, cx) {
                column = column.child(band);
            }
            if let Some(band) = agent_fallback_band(run) {
                column = column.child(band);
            }
            // A Needs triage band already carries the entry step and its brief;
            // the separate record only returns when another step is selected.
            let triage_owns_entry = run.status == RunState::NeedsTriage
                && question.is_none()
                && run_triage::entry_step(run)
                    .is_some_and(|step| selected.as_deref() == Some(step.id.as_str()));
            if !triage_owns_entry
                && let Some(record) = self.render_selected_step_record(run, window, cx)
            {
                column = column.child(record);
            }
            column = column.children(workflow_band());
        }

        let scroll = div()
            .id("flow-run-scroll")
            .debug_selector(|| "flow-run-scroll".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.run_scroll)
            .track_focus(&self.run_focus)
            .bg(theme::well())
            .child(column);

        let mut center = div()
            .id("flow-run-center")
            .debug_selector(|| "flow-run-center".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(theme::well())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_run_key(event, window, cx);
            }))
            .child(scroll);
        if let Some(bar) = pinned_answer {
            center = center.child(div().flex_shrink_0().w_full().child(bar));
        }

        let detail_width = self.detail_width(window);
        let rail_width = detail_width * self.view_state.rail_ratio();

        let mut body = div()
            .id("flow-run")
            .debug_selector(|| "flow-run".into())
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            .h_full()
            .bg(theme::well())
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                    if !this.rail_resizing {
                        return;
                    }
                    let window_width = f32::from(window.bounds().size.width);
                    let rail = theme::scaled(shell::RAIL_WIDTH);
                    let list = if this.list_effectively_hidden(window) {
                        0.
                    } else {
                        shell::clamp_list_width(this.list_width)
                    };
                    let detail = (window_width - rail - list).max(1.);
                    let ratio = (window_width - f32::from(event.position.x)) / detail;
                    this.view_state.set_rail_ratio(ratio);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.rail_resizing {
                        this.rail_resizing = false;
                        cx.notify();
                    }
                }),
            )
            .child(center);

        let ratio = self.view_state.rail_ratio();
        let separator = div()
            .id("flow-rail-separator")
            .debug_selector(|| "flow-rail-separator".into())
            .role(gpui::Role::Splitter)
            .aria_label("Resize the Steps rail")
            .aria_orientation(gpui::Orientation::Vertical)
            .aria_numeric_value(f64::from(ratio * 100.0))
            .aria_min_numeric_value(f64::from(RAIL_RATIO_MIN * 100.0))
            .aria_max_numeric_value(f64::from(RAIL_RATIO_MAX * 100.0))
            .aria_value(format!("{}%", (ratio * 100.0).round() as i32))
            .test_support()
            .track_focus(&self.rail_focus)
            .cursor_col_resize()
            .flex()
            .flex_row()
            .justify_center()
            .flex_shrink_0()
            .w(px(theme::scaled(6.)))
            .h_full()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.rail_resizing = true;
                    window.focus(&this.rail_focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let mut ratio = this.view_state.rail_ratio();
                match event.keystroke.key.as_str() {
                    "left" => ratio += 0.02,
                    "right" => ratio -= 0.02,
                    "home" => ratio = RAIL_RATIO_MAX,
                    "end" => ratio = RAIL_RATIO_MIN,
                    _ => return,
                }
                this.view_state.set_rail_ratio(ratio);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(div().w(px(1.)).h_full().bg(theme::hairline()));
        body = body.child(separator);

        body.child(self.render_run_rail(run, selected.as_deref(), rail_width, window, cx))
            .into_any_element()
    }

    /// The Run tab's actual width: the window less the section rail and the
    /// list pane, as the shell lays it out.
    fn detail_width(&self, window: &Window) -> f32 {
        let window_width = f32::from(window.bounds().size.width);
        let rail = theme::scaled(shell::RAIL_WIDTH);
        let list = if self.list_effectively_hidden(window) {
            0.
        } else {
            shell::clamp_list_width(self.list_width)
        };
        (window_width - rail - list).max(1.)
    }

    /// The read-only preflight report for the open run, computed on the
    /// background executor because `doctor` shells out to git. Render never
    /// blocks on it: a matching completed report is returned from cache, and
    /// while a moved key is still computing `None` keeps any stale band off
    /// screen. The completion only lands when its key is still the in-flight
    /// one (a run switch resets `run_ui` and drops it).
    fn run_preflight(
        &self,
        run: &Run,
        phase: Option<Phase>,
        cx: &mut Context<Self>,
    ) -> Option<warp_flow_core::doctor::DoctorReport> {
        let repo = self.snapshot.repo(&run.key.repo);
        let key = crate::ui::preflight::run_preflight_key(
            run,
            phase,
            repo.is_some_and(|view| view.dirty),
            repo.and_then(|view| view.driver.clone()),
        );
        {
            let cache = self.run_ui.preflight_cache.borrow();
            if let Some((cached_key, report)) = &cache.1
                && cached_key == &key
            {
                return Some(report.clone());
            }
            if cache.0.as_ref() == Some(&key) {
                // Already computing this exact key; avoid duplicate git runs.
                return None;
            }
        }
        self.run_ui.preflight_cache.borrow_mut().0 = Some(key.clone());
        cx.spawn(async move |this, cx| {
            let issue = key.issue.clone();
            let report = cx
                .background_executor()
                .spawn(async move {
                    let mut report = warp_flow_core::doctor::doctor(&issue);
                    if let Some(fallback) =
                        warp_flow_core::isolation::pre_session_fallback_for_issue(&issue)
                    {
                        let steps = fallback.steps.join(", ");
                        report.findings.push(warp_flow_core::Diagnostic::warning(
                            "agent-fallback",
                            steps.clone(),
                            format!("step(s) {steps}: {}", fallback.reason),
                            fallback.fix,
                        ));
                    }
                    report
                })
                .await;
            let _ = this.update(cx, move |this, cx| {
                let mut cache = this.run_ui.preflight_cache.borrow_mut();
                if cache.0.as_ref() != Some(&key) {
                    return;
                }
                cache.0 = None;
                cache.1 = Some((key, report));
                drop(cache);
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// The preflight band above the state focus, shown only when the run's
    /// state offers Start, Resume or Retry: the verbs a preflight can help a
    /// person decide about. A running, waiting, held or finished run has no
    /// such verb, so it draws no band.
    fn render_run_preflight(
        &self,
        run: &Run,
        phase: Option<Phase>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(run, phase, self.run_elsewhere(run), busy.as_ref());
        if !matches!(
            plan.primary,
            Some(Primary::Start | Primary::Resume | Primary::Retry { .. })
        ) {
            return None;
        }
        let report = self.run_preflight(run, phase, cx)?;
        let band =
            crate::ui::preflight::render_band(&report, "flow-run-preflight", "Preflight", &[])?;
        Some(
            div()
                .w_full()
                .px(px(theme::scaled(20.)))
                .pb(px(theme::scaled(8.)))
                .child(band)
                .into_any_element(),
        )
    }

    /// The state focus: what the run's real lane and record say is happening,
    /// with the existing action plan's primary. The waiting question is the
    /// focus for a question and is rendered separately.
    fn render_state_focus(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let phase = host.map(|host| host.phase);
        if run.status.is_terminal() {
            return match run.status {
                RunState::Done | RunState::Merged => None,
                _ => Some(self.render_closed_focus(run)),
            };
        }
        if is_blocked(run, phase) {
            if is_held(run) {
                return Some(self.render_held_focus(run, cx));
            }
            return Some(self.render_blocked_card(run, host, cx));
        }
        if is_paused(run, phase) {
            return Some(self.render_paused_focus(run, host, cx));
        }
        if run.waiting_for_door && !phase.is_some_and(phase_moves) {
            return Some(self.render_warning_focus(run, host, cx));
        }
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(run, phase, self.run_elsewhere(run), busy.as_ref());
        if run.status.is_running() {
            return Some(self.render_active_focus(run, host, plan, false, cx));
        }
        if run.status == RunState::Waiting {
            return Some(self.render_active_focus(run, host, plan, true, cx));
        }
        if matches!(
            run.status,
            RunState::NeedsTriage
                | RunState::NeedsInfo
                | RunState::Unknown
                | RunState::ReadyForAgent
                | RunState::ReadyForHuman
        ) || !run.has_run
        {
            if run.status == RunState::NeedsTriage {
                return Some(self.render_triage_workspace(run, plan, cx));
            }
            return Some(self.render_ready_focus(run, plan, cx));
        }
        Some(self.render_active_focus(run, host, plan, false, cx))
    }

    /// Triage/Ready: the real spec summary and the existing Start action.
    fn render_ready_focus(
        &self,
        run: &Run,
        plan: actions::Plan,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let triage = matches!(
            run.status,
            RunState::NeedsTriage | RunState::NeedsInfo | RunState::Unknown
        );
        let selector = if triage {
            "flow-run-focus-triage"
        } else {
            "flow-run-focus-ready"
        };
        let title = match run.status {
            RunState::NeedsTriage => "Needs triage",
            RunState::NeedsInfo => "Needs info",
            RunState::ReadyForAgent => "Ready for the agent",
            RunState::ReadyForHuman => "Ready for a person",
            RunState::Unknown => "Triage",
            other => other.label(),
        };
        let mut band = focus_band(selector).child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(
                    if triage {
                        "icons/icon-help.svg"
                    } else {
                        "icons/icon-box.svg"
                    },
                    px(theme::icon_small()),
                    if triage {
                        theme::text_muted()
                    } else {
                        theme::accent_ink()
                    },
                ))
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(title),
                )
                .child(quiet_pill("icons/icon-box.svg", run.status.as_str()))
                .child(div().flex_1())
                .child(head_mono(run.workflow.clone())),
        );
        if let Some(paragraph) = first_paragraph(&run.spec) {
            band = band.child(
                div()
                    .id("flow-run-focus-summary")
                    .debug_selector(|| "flow-run-focus-summary".into())
                    .role(gpui::Role::Status)
                    .aria_label(paragraph.clone())
                    .test_support()
                    .text_size(px(theme::font_body()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_dim())
                    .child(paragraph),
            );
        }
        if run.has_run {
            let (step, task) = run.current_step_and_task();
            if step != "—" && !step.is_empty() {
                let label = format!("Current step: {step}{}", task_suffix(task));
                band = band.child(
                    div()
                        .id("flow-run-focus-current")
                        .debug_selector(|| "flow-run-focus-current".into())
                        .role(gpui::Role::Status)
                        .aria_label(label.clone())
                        .test_support()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child(label),
                );
            }
        }
        self.with_focus_action(band, run, plan, cx)
            .into_any_element()
    }

    /// Running/Waiting/Cleanup: the real current step and task and what the
    /// pinned graph says runs next.
    fn render_active_focus(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        plan: actions::Plan,
        waiting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (current_step, task) = run.current_step_and_task();
        let cleanup = run
            .steps
            .iter()
            .any(|step| step.id == current_step && step.kind == Some(StepKind::Cleanup));
        let selector = if cleanup {
            "flow-run-focus-cleanup"
        } else if waiting {
            "flow-run-focus-waiting"
        } else {
            "flow-run-focus-running"
        };
        let phase = host.map(|host| host.phase);
        // A live driver can be this window's host or another warp-flow
        // process holding the repository's run lock (the CLI, another window):
        // both mean the work is continuing, so the band keeps its motion. No
        // driver at all is the takeover the note and Resume pair explains.
        let driven_here = phase.is_some_and(phase_moves);
        let elsewhere = if run.status.is_running() && !driven_here && !waiting && !cleanup {
            self.run_elsewhere(run)
        } else {
            None
        };
        let moving = driven_here || elsewhere.is_some();
        let title = if cleanup {
            "Cleaning up"
        } else if waiting {
            "Waiting on you"
        } else {
            phase.map(phase_word).unwrap_or("Running")
        };
        let color = if waiting {
            theme::CHANGES
        } else {
            theme::BEHIND
        };
        let mut band = focus_band(selector).child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(if moving {
                    // Only this window's own worker makes the band spin: a
                    // record that still says running with no worker behind it
                    // is a takeover, and motion would claim what we cannot see.
                    div()
                        .id("flow-run-focus-spinner")
                        .debug_selector(|| "flow-run-focus-spinner".into())
                        .test_support()
                        .child(motion::spinner(
                            "flow-run-focus-spin",
                            "icons/icon-spinner.svg",
                            px(theme::icon_small()),
                            color,
                        ))
                        .into_any_element()
                } else {
                    icon(
                        if waiting {
                            "icons/icon-shield.svg"
                        } else {
                            "icons/icon-arc.svg"
                        },
                        px(theme::icon_small()),
                        color,
                    )
                    .into_any_element()
                })
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(title),
                )
                .child(div().flex_1())
                .child(head_mono(run.workflow.clone())),
        );
        if current_step != "—" && !current_step.is_empty() {
            let label = format!("Current step: {current_step}{}", task_suffix(task));
            band = band.child(
                div()
                    .id("flow-run-focus-current")
                    .debug_selector(|| "flow-run-focus-current".into())
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .test_support()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text_dim())
                    .child(label),
            );
        }
        let live = running_evidence(run, &current_step, task).and_then(|evidence| {
            LiveProgress::read(run, evidence, self.run_active(run), SystemTime::now())
        });
        if let Some(progress) = &live {
            let words = progress.words();
            band = band.child(
                div()
                    .id("flow-run-live")
                    .debug_selector(|| "flow-run-live".into())
                    .role(gpui::Role::Status)
                    .aria_label(words.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(if progress.live {
                        theme::BEHIND
                    } else {
                        theme::text_dim()
                    })
                    .child(words),
            );
        }
        if cleanup {
            let (done, total) = run_rail::progress(run);
            let label = format!("{done}/{total} steps done");
            band = band.child(
                div()
                    .id("flow-run-focus-progress")
                    .debug_selector(|| "flow-run-focus-progress".into())
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(label),
            );
        } else if current_step != "—"
            && !current_step.is_empty()
            && let Some(next) = run_rail::next_step(run)
        {
            let label = format!("Next step {}", next.id);
            band = band.child(
                div()
                    .id("flow-run-focus-next")
                    .debug_selector(|| "flow-run-focus-next".into())
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(format!("Next step {}", next.id)),
            );
        }
        // A record that says running while this window drives nothing is a
        // takeover, not a contradiction: say why Resume is the one verb, so
        // the band never reads as "running" with an unexplained Resume.
        if run.status.is_running()
            && !moving
            && !waiting
            && !cleanup
            && let Some(reason) = plan.primary_reason
        {
            band = band.child(
                div()
                    .id("flow-run-focus-note")
                    .debug_selector(|| "flow-run-focus-note".into())
                    .role(gpui::Role::Status)
                    .aria_label(reason.to_owned())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(reason.to_owned()),
            );
        }
        // A run another process is driving is live, not a takeover: motion
        // stays, the Resume verb is gone, and the band names the driver.
        if let Some(owner) = elsewhere {
            let note = format!("Driven by another warp-flow process: {owner}");
            band = band.child(
                div()
                    .id("flow-run-focus-driver")
                    .debug_selector(|| "flow-run-focus-driver".into())
                    .role(gpui::Role::Status)
                    .aria_label(note.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(note),
            );
        }
        // A running record whose repository is held by another run this
        // window drives has no takeover verb; name the run it waits for.
        if plan.primary.is_none()
            && let Some(reason) = &plan.repo_busy
        {
            band = band.child(
                div()
                    .id("flow-run-focus-busy")
                    .debug_selector(|| "flow-run-focus-busy".into())
                    .role(gpui::Role::Status)
                    .aria_label(reason.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(reason.clone()),
            );
        }
        self.with_focus_action(band, run, plan, cx)
            .into_any_element()
    }

    /// Waiting for the headless Warp Agent runtime: the door was unavailable
    /// before a session existed, so the run waits on the environment rather
    /// than on a person or a failing step. This is a warning with the engine's
    /// own reason and the Resume action that starts the registered companion
    /// on demand and continues.
    fn render_warning_focus(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(
            run,
            host.map(|host| host.phase),
            self.run_elsewhere(run),
            busy.as_ref(),
        );
        let reason = run
            .stop_reason
            .clone()
            .filter(|reason| !reason.trim().is_empty())
            .unwrap_or_else(|| "waiting for the warp-agent door".to_owned());
        let guidance = "The run waits for the headless Warp Agent runtime. Resume starts the \
                        registered `warp-agent-cli` on demand; if the runtime is stopped, run \
                        `warp-agent-cli start`, or update/reinstall Warp Agent if the companion \
                        is missing or old, then Resume.";
        let mut card = div()
            .debug_selector(|| "flow-run-warning".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::WARN)
            .bg(theme::tint(theme::WARN))
            .px(px(14.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(
                        "icons/icon-info.svg",
                        px(theme::icon_small()),
                        theme::WARN,
                    ))
                    .child(
                        div()
                            .id("flow-run-warning-title")
                            .role(gpui::Role::Status)
                            .aria_label("Warp Agent headless runtime is unavailable".to_owned())
                            .test_support()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Warp Agent headless runtime is unavailable"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::WARN)
                            .child("warning"),
                    )
                    .child(div().flex_1())
                    .child(head_mono(run.workflow.clone())),
            )
            .child(
                div()
                    .id("flow-run-warning-reason")
                    .debug_selector(|| "flow-run-warning-reason".into())
                    .role(gpui::Role::Status)
                    .aria_label(reason.clone())
                    .test_support()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child(reason),
            )
            .child(
                div()
                    .id("flow-run-warning-guidance")
                    .role(gpui::Role::Status)
                    .aria_label(guidance.to_owned())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(guidance),
            );
        let (step, task) = run.current_step_and_task();
        if step != "—" && !step.is_empty() {
            let label = format!("Current step: {step}{}", task_suffix(task));
            card = card.child(
                div()
                    .id("flow-run-warning-step")
                    .debug_selector(|| "flow-run-warning-step".into())
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(label),
            );
        }
        self.with_focus_action(card, run, plan, cx)
            .into_any_element()
    }

    /// Paused: where the record stopped and Resume; no pause reason is
    /// invented when the record carries none.
    fn render_paused_focus(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(
            run,
            host.map(|host| host.phase),
            self.run_elsewhere(run),
            busy.as_ref(),
        );
        let clock = host
            .and_then(|host_run| host_run.finished.as_deref())
            .and_then(clock_word);
        let title = match clock {
            Some(clock) => format!("Paused {clock}"),
            None => "Paused".to_owned(),
        };
        let mut band = focus_band("flow-run-paused").child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(
                    "icons/icon-pause.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(title),
                )
                .child(div().flex_1())
                .child(head_mono(run.workflow.clone())),
        );
        let (step, task) = run.current_step_and_task();
        if step != "—" && !step.is_empty() {
            let label = format!("Paused at: {step}{}", task_suffix(task));
            band = band.child(
                div()
                    .id("flow-run-paused-where")
                    .debug_selector(|| "flow-run-paused-where".into())
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(label),
            );
        }
        if let Some(reason) = run
            .stop_reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            band = band.child(
                div()
                    .id("flow-run-paused-reason")
                    .debug_selector(|| "flow-run-paused-reason".into())
                    .role(gpui::Role::Status)
                    .aria_label(reason.to_owned())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(reason.to_owned()),
            );
        }
        self.with_focus_action(band, run, plan, cx)
            .into_any_element()
    }

    /// A closed run that did not land: the real status and its recorded facts.
    fn render_closed_focus(&self, run: &Run) -> AnyElement {
        let mut band = focus_band("flow-run-focus-closed").child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(
                    "icons/icon-minus.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .text_size(px(theme::font_body()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child("Closed"),
                )
                .child(
                    div()
                        .id("flow-run-focus-state")
                        .debug_selector(|| "flow-run-focus-state".into())
                        .role(gpui::Role::Status)
                        .aria_label(format!("Run state: {}", run.status.as_str()))
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child(run.status.as_str().to_owned()),
                ),
        );
        if !run.workflow.trim().is_empty() && run.workflow.trim() != "—" {
            band = band.child(focus_fact(format!("Flow: {}", run.workflow)));
        }
        if let Some(reason) = run
            .stop_reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            band = band.child(focus_fact(reason.to_owned()));
        }
        band.into_any_element()
    }

    /// Append the action plan's one primary to a focus band, through the same
    /// Host verbs as the head.
    fn focus_action_element(
        &self,
        run: &Run,
        plan: actions::Plan,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.focus_action_element_gated(run, plan, cx, None)
    }

    /// The action plan's primary, optionally held back by `blocked`: the
    /// button renders disabled with that reason and its click refuses while
    /// the triage brief has unsaved changes.
    fn focus_action_element_gated(
        &self,
        run: &Run,
        plan: actions::Plan,
        cx: &mut Context<Self>,
        blocked: Option<&'static str>,
    ) -> Option<AnyElement> {
        let primary = plan.primary?;
        let focus_selector = match primary {
            Primary::Start => "flow-run-focus-start",
            Primary::Resume => "flow-run-focus-resume",
            Primary::Retry { .. } => "flow-run-focus-retry",
        };
        let issue = run.dir.clone();
        let busy = plan.repo_busy.clone();
        let enabled = blocked.is_none() && busy.is_none();
        let reason = busy
            .clone()
            .or_else(|| blocked.map(str::to_owned))
            .or_else(|| plan.primary_reason.map(str::to_owned));
        let button = action_button(
            primary.id(),
            primary.word(),
            primary.filled(),
            Some(primary.icon()),
            enabled,
            reason.as_deref(),
            cx.listener(move |this, _, _, cx| match primary {
                _ if !enabled => {}
                Primary::Start if this.triage_blocks_start(cx) => {}
                Primary::Start => this.start_run(issue.clone(), cx),
                Primary::Resume => this.resume_run(issue.clone(), cx),
                Primary::Retry { .. } => this.retry_run(issue.clone(), cx),
            }),
        );
        let mut row = div()
            .debug_selector(move || focus_selector.into())
            .flex()
            .items_center()
            .gap(px(8.))
            .child(button);
        // The repository-busy reason is visible text beside the disabled
        // verb, not only a tooltip: the person sees why Start/Resume waits
        // and which run it waits for before any click.
        if let Some(reason) = &busy {
            row = row.child(
                div()
                    .id("flow-run-primary-hint")
                    .debug_selector(|| "flow-run-primary-hint".into())
                    .role(gpui::Role::Status)
                    .aria_label(reason.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(reason.clone()),
            );
        }
        Some(row.into_any_element())
    }

    fn with_focus_action(
        &self,
        mut band: gpui::Div,
        run: &Run,
        plan: actions::Plan,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        if let Some(action) = self.focus_action_element(run, plan, cx) {
            band = band.child(action);
        }
        band
    }

    /// The blocked card: the failing step, why it stopped, the last failing
    /// line and the budget the retry spends. Its controls are the head's
    /// primary (a gate's Retry gate, a harness step's Retry step) and Abandon.
    fn render_blocked_card(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let failed = actions::failed_step(run);
        let head_right = failed.map(step_label).unwrap_or_else(|| run.key.id.clone());
        let headline = match failed {
            Some(step) => format!("The {} failed and the run cannot advance", step_label(step)),
            None => "The run is blocked and cannot advance".to_owned(),
        };
        let why = match failed {
            Some(step) => {
                let mut why = format!(
                    "The run stopped at the {} step. The engine's last failing line is below; \
                     the repair file in the issue folder has the detail.",
                    step.id
                );
                if let Some(note) = &run.stop_reason {
                    why.push(' ');
                    why.push_str(note);
                }
                why
            }
            None => {
                let mut why = "The run stopped with no failing step in its record.".to_owned();
                if let Some(note) = &run.stop_reason {
                    why.push(' ');
                    why.push_str(note);
                }
                why
            }
        };
        let mut card = div()
            .id("flow-run-blocked-card")
            .debug_selector(|| "flow-run-blocked".into())
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::DANGER)
            .bg(theme::surface())
            .px(px(14.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(
                        "icons/icon-close.svg",
                        px(theme::icon_small()),
                        theme::DANGER,
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::DANGER)
                            .child("Blocked"),
                    )
                    .child(div().flex_1())
                    .child(head_mono(head_right)),
            )
            .child(
                div()
                    .mt(px(8.))
                    .text_size(px(theme::font_body()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.45))
                    .text_color(theme::text())
                    .child(headline),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child(why),
            );

        // A run that stopped without a failing step has no repair to quote:
        // its reason is the sentence the engine wrote into `run.md`, and it is
        // the only one that is still true after the window restarts. The live
        // log is the fallback, never the lead: its newest failure-shaped line
        // can be an old attempt's, not this stop's.
        let line = if failed.is_none() {
            run.stop_reason
                .clone()
                .or_else(|| host_failure_line(host))
                .or_else(|| failure_line(run, None))
        } else {
            host_failure_line(host).or_else(|| failure_line(run, failed))
        };
        if let Some(hint) = mcp_disable_blocked_hint(line.as_deref(), run.stop_reason.as_deref()) {
            card = card.child(
                div()
                    .id("flow-run-mcp-disable-hint")
                    .debug_selector(|| "flow-run-mcp-disable-hint".into())
                    .role(gpui::Role::Status)
                    .aria_label(hint)
                    .test_support()
                    .mt(px(8.))
                    .rounded(px(6.))
                    .bg(theme::tint(theme::WARN))
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text())
                    .child(hint),
            );
        }
        if let Some(line) = line {
            let label = line.clone();
            card = card.child(
                div()
                    .id("flow-run-blocked-line")
                    .debug_selector(|| "flow-run-blocked-line".into())
                    .role(gpui::Role::Status)
                    .aria_label(label)
                    .test_support()
                    .mt(px(10.))
                    .rounded(px(6.))
                    .bg(theme::well())
                    .px(px(16.))
                    .py(px(10.))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child(line),
            );
        }
        // The card promises the repair file has the detail; this is the way
        // there, so a failure's warning is read instead of taken on trust.
        if let Some(repair) = failure_repair(run, failed) {
            let path = repair.path.clone();
            let name = repair
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| repair.path.display().to_string());
            card = card.child(
                div()
                    .id("flow-run-blocked-repair")
                    .debug_selector(|| "flow-run-blocked-repair".into())
                    .mt(px(8.))
                    .cursor_pointer()
                    .a11y_button("Read the repair")
                    .text_size(px(theme::font_control()))
                    .text_color(theme::accent_ink())
                    .hover(|style| style.text_color(theme::text()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_artifact(path.clone(), window, cx);
                    }))
                    .child(format!("Read repairs/{name}")),
            );
        }
        card = card.child(self.render_explain_blocked_button(run, host, cx));

        // The footer names the same verb the head shows: a harness block must
        // not read "Retry gate", and a run with no failing step continues.
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(
            run,
            host.map(|host| host.phase),
            self.run_elsewhere(run),
            busy.as_ref(),
        );
        let retry_word = plan.primary.map_or("Resume", Primary::word);
        if let Some(action) = self.focus_action_element(run, plan, cx) {
            card = card.child(action);
        }
        let footer = match failed {
            Some(_) => mono_sentence(
                &format!("{retry_word} starts the step again from its record; Abandon writes "),
                "status: abandoned",
                " without running it.",
            ),
            None => mono_sentence(
                &format!("{retry_word} continues the run from its record; Abandon writes "),
                "status: abandoned",
                " without running it.",
            ),
        };
        card.child(div().mt(px(10.)).child(footer))
            .into_any_element()
    }

    /// A held result: the durable `approve-result` `no`, the engine's real
    /// reason and the one action that can move it on. Approve result opens the
    /// shared review confirmation; it is neither a new question nor an answer
    /// path. The pending line keeps a second approval off the card until the
    /// next scan clears the durable marker.
    fn render_held_focus(&self, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.repo_busy_for(run).map(|busy| busy.reason());
        let reason = run
            .stop_reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                "The engine recorded the result on hold; approving it continues to cleanup."
                    .to_owned()
            });
        let pending = self.run_ui.held_approval_pending;
        let mut card = div()
            .id("flow-run-held-card")
            .debug_selector(|| "flow-run-held".into())
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::CHANGES)
            .bg(theme::surface())
            .px(px(14.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(
                        "icons/icon-shield.svg",
                        px(theme::icon_small()),
                        theme::CHANGES,
                    ))
                    .child(
                        div()
                            .id("flow-run-held-title")
                            .role(gpui::Role::Status)
                            .aria_label("The result is on hold")
                            .test_support()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::CHANGES)
                            .child("The result is on hold"),
                    )
                    .child(div().flex_1())
                    .child(head_mono(run.step.clone())),
            )
            .child(
                div()
                    .id("flow-run-held-reason")
                    .debug_selector(|| "flow-run-held-reason".into())
                    .role(gpui::Role::Status)
                    .aria_label(reason.clone())
                    .test_support()
                    .mt(px(8.))
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_dim())
                    .child(reason),
            );
        if let Some(busy) = &busy {
            card = card.child(
                div()
                    .id("flow-run-held-busy")
                    .debug_selector(|| "flow-run-held-busy".into())
                    .role(gpui::Role::Status)
                    .aria_label(busy.clone())
                    .test_support()
                    .mt(px(8.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(busy.clone()),
            );
        }
        if pending {
            card = card.child(
                div()
                    .id("flow-run-held-pending")
                    .debug_selector(|| "flow-run-held-pending".into())
                    .role(gpui::Role::Status)
                    .aria_label("Approval sent; waiting for the next scan.")
                    .test_support()
                    .mt(px(10.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("Approval sent; waiting for the next scan."),
            );
        } else {
            let key = run.key.clone();
            let busy_reason = busy.clone();
            let approve_enabled = busy_reason.is_none();
            card = card.child(div().mt(px(10.)).flex().items_center().gap(px(8.)).child(
                action_button(
                    "flow-run-approve-result",
                    "Approve result",
                    true,
                    Some("icons/icon-check.svg"),
                    approve_enabled,
                    busy_reason.as_deref(),
                    cx.listener(move |this, _, window, cx| {
                        if !approve_enabled {
                            return;
                        }
                        // The engine's own verdict names the result gate and
                        // reports an in-flight worker; it is read off the UI
                        // thread and confirm stays the authority.
                        this.request_held_result_modal(key.clone(), window, cx);
                    }),
                ),
            ));
        }
        card.child(
            div()
                .id("flow-run-held-helper")
                .role(gpui::Role::Status)
                .aria_label("Approving starts cleanup; nothing has been removed yet.")
                .test_support()
                .mt(px(8.))
                .text_size(px(theme::font_meta()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child("Approving starts cleanup; nothing has been removed yet."),
        )
        .into_any_element()
    }

    // ---- the head's action menu --------------------------------------------

    /// The run head's overflow: one trigger and the menu beneath it. The menu
    /// carries the same action plan the state focus uses, so a finished run or
    /// a held result can never offer a verb the engine would refuse.
    /// Open the shared modal confirmation for Abandon, disarming any armed
    /// two-step row left over from the overflow menu.
    pub(crate) fn request_abandon_confirmation(
        &mut self,
        key: RunKey,
        issue: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_ui.abandon_confirm = None;
        self.open_palette_confirm(
            crate::ui::palette::PaletteConfirm::Abandon { key, issue },
            window,
            cx,
        );
    }

    /// Open the shared modal confirmation for Delete.
    pub(crate) fn request_delete_confirmation(
        &mut self,
        key: RunKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_ui.delete_confirm = None;
        self.open_palette_confirm(
            crate::ui::palette::PaletteConfirm::Delete { key },
            window,
            cx,
        );
    }

    /// Visible secondary verbs beside the run head's ⋯ trigger: Pause and
    /// Abandon while a run is live (except on a question card, which owns
    /// Abandon itself), and Delete for Abandoned or never-started records.
    fn render_run_head_buttons(
        &self,
        run: &Run,
        plan: &actions::Plan,
        phase: Option<Phase>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if let Some(pause) = plan.pause {
            let enabled = pause.enabled;
            let reason = pause.reason;
            let issue = run.dir.clone();
            buttons.push(action_button(
                "flow-run-head-pause",
                "Pause",
                false,
                Some("icons/icon-pause.svg"),
                enabled,
                reason,
                cx.listener(move |this, _, _, cx| {
                    if enabled {
                        this.pause_run(issue.clone(), cx);
                    }
                }),
            ));
        }
        if let Some(abandon) = actions::head_abandon(run, plan) {
            let enabled = abandon.enabled;
            let reason = abandon.reason;
            let key = run.key.clone();
            let issue = run.dir.clone();
            buttons.push(action_button(
                "flow-run-head-abandon",
                "Abandon",
                false,
                Some("icons/icon-close.svg"),
                enabled,
                reason,
                cx.listener(move |this, _, window, cx| {
                    if enabled {
                        this.request_abandon_confirmation(key.clone(), issue.clone(), window, cx);
                    }
                }),
            ));
        }
        if let Some(delete) = actions::delete_flag(run, phase) {
            let enabled = delete.enabled;
            let reason = delete.reason;
            let key = run.key.clone();
            buttons.push(action_button(
                "flow-run-head-delete",
                "Delete",
                false,
                Some("icons/icon-trash.svg"),
                enabled,
                reason,
                cx.listener(move |this, _, window, cx| {
                    if enabled {
                        this.request_delete_confirmation(key.clone(), window, cx);
                    }
                }),
            ));
        }
        buttons
    }

    pub(crate) fn render_run_actions(&self, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let host_run = self.host_snapshot.run(&run.dir);
        let busy = self.repo_busy_for(run);
        let phase = host_run.map(|host_run| host_run.phase);
        let plan = actions::plan_with_busy(run, phase, self.run_elsewhere(run), busy.as_ref());
        let open = self.run_ui.run_menu_open;
        let anchor = std::rc::Rc::clone(&self.run_ui.run_menu_anchor);
        let trigger_focus = self.run_ui.record.menu_trigger.clone();
        let mut slot = div()
            .debug_selector(|| "flow-run-actions".into())
            .relative()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(self.render_run_head_buttons(run, &plan, phase, cx))
            .child(
                div()
                    .id("flow-run-overflow")
                    .debug_selector(|| "flow-run-overflow".into())
                    .role(gpui::Role::Button)
                    .aria_label("Run actions")
                    .aria_expanded(open)
                    .test_support()
                    .cursor_pointer()
                    .tab_index(0)
                    .when_some(trigger_focus.as_ref(), |trigger, focus| {
                        trigger.track_focus(focus)
                    })
                    .focus_visible(|style| style.bg(theme::raised()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(theme::scaled(30.)))
                    .rounded(px(6.))
                    .hover(|style| style.bg(theme::raised()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if let Some(handle) = &this.run_ui.record.menu_trigger {
                                window.focus(handle, cx);
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .on_prepaint(move |bounds, _, _| {
                        *anchor.borrow_mut() = Some(bounds);
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if open {
                            this.close_run_menu(cx);
                        } else {
                            this.open_run_menu(cx);
                        }
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        // Enter/Space toggle the menu explicitly, the way a
                        // button does; ArrowDown/ArrowUp open it too, and the
                        // next Arrow key enters the first/last row once the
                        // menu has painted its focus stops.
                        match event.keystroke.key.as_str() {
                            "enter" | "space" | " " => {
                                if this.run_ui.run_menu_open {
                                    this.close_run_menu(cx);
                                } else {
                                    this.open_run_menu(cx);
                                }
                                cx.stop_propagation();
                            }
                            "escape" if this.run_ui.run_menu_open => {
                                this.close_run_menu(cx);
                                cx.stop_propagation();
                            }
                            "down" | "up" => {
                                if this.run_ui.run_menu_open {
                                    this.focus_run_menu_edge(
                                        event.keystroke.key == "down",
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.open_run_menu(cx);
                                }
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    }))
                    .child(icon(
                        "icons/icon-more.svg",
                        px(theme::scaled(18.)),
                        theme::text_dim(),
                    )),
            );
        if open && let Some(anchor) = *self.run_ui.run_menu_anchor.borrow() {
            slot = slot.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .position(point(
                            anchor.right(),
                            anchor.bottom() + px(theme::scaled(4.)),
                        ))
                        .snap_to_window_with_margin(px(theme::scaled(8.)))
                        .child(self.render_run_menu(run, plan, cx)),
                )
                .with_priority(1),
            );
        }
        slot.into_any_element()
    }

    /// Close the overflow menu and disarm any Abandon confirmation that was
    /// armed inside it. The waiting card's own Abandon is a separate control.
    pub(crate) fn close_run_menu(&mut self, cx: &mut Context<Self>) {
        self.run_ui.run_menu_open = false;
        self.run_ui.record.menu_cursor = None;
        self.run_ui.abandon_confirm = None;
        self.run_ui.delete_confirm = None;
        cx.notify();
    }

    /// Open the overflow menu: refresh the read-only Explain availability and
    /// make sure the row focus stops exist.
    fn open_run_menu(&mut self, cx: &mut Context<Self>) {
        self.refresh_explain_availability(cx);
        self.ensure_run_menu_focus(cx);
        self.run_ui.record.menu_cursor = None;
        self.run_ui.run_menu_open = true;
        cx.notify();
    }

    /// Allocate the overflow menu's focus stops once per open run: the trigger
    /// and the rows Arrow keys cycle through.
    fn ensure_run_menu_focus(&mut self, cx: &mut Context<Self>) {
        if self.run_ui.record.menu_trigger.is_none() {
            self.run_ui.record.menu_trigger = Some(cx.focus_handle());
        }
        while self.run_ui.record.menu_rows.len() < 12 {
            self.run_ui.record.menu_rows.push(cx.focus_handle());
        }
    }

    /// Close the overflow menu and return keyboard focus to the Run pane.
    fn close_run_menu_to(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_run_menu(cx);
        window.focus(&self.run_focus, cx);
    }

    /// Focus the first (`first`) or last rendered menu row from the trigger.
    fn focus_run_menu_edge(&mut self, first: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.run_ui.record.menu_row_count.get();
        if count == 0 {
            return;
        }
        let index = if first { 0 } else { count - 1 };
        self.focus_run_menu_row_at(index, window, cx);
    }

    /// Move focus to the next/previous rendered menu row, wrapping around the
    /// rows that are actually enabled and drawn.
    pub(crate) fn focus_run_menu_row(
        &mut self,
        index: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.run_ui.record.menu_row_count.get();
        if count == 0 {
            return;
        }
        let next = if forward {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        self.focus_run_menu_row_at(next, window, cx);
    }

    fn focus_run_menu_row_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.run_ui.record.menu_rows.get(index).cloned() {
            self.run_ui.record.menu_cursor = Some(index);
            window.focus(&handle, cx);
        }
    }

    /// The overflow menu itself: Pause or Resume by the action plan's own
    /// eligibility, then Copy run id, Open run folder and the two-step Abandon.
    fn render_run_menu(
        &self,
        run: &Run,
        plan: actions::Plan,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let anchor = std::rc::Rc::clone(&self.run_ui.run_menu_anchor);
        let host = self.host_snapshot.run(&run.dir);
        // Hand the keyboard row focus stops out in render order, only for the
        // rows that are enabled and drawn. Arrow keys wrap around the rendered
        // count, so a hidden Pause or a disabled Resume is never a dead stop.
        let menu_focus = self.run_ui.record.menu_rows.clone();
        let mut focus_index = 0usize;
        let mut slot_for = |enabled: bool| -> Option<(usize, gpui::FocusHandle)> {
            if !enabled {
                return None;
            }
            let index = focus_index;
            let handle = menu_focus.get(index).cloned();
            focus_index += 1;
            handle.map(|handle| (index, handle))
        };
        let mut menu = controls::popover_card()
            .id("flow-run-menu")
            .debug_selector(|| "flow-run-menu".into())
            .role(gpui::Role::Menu)
            .aria_label("Run actions")
            .min_w(px(theme::scaled(190.)))
            .occlude()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if anchor
                        .borrow()
                        .is_some_and(|anchor| anchor.contains(&event.position))
                    {
                        return;
                    }
                    this.close_run_menu(cx);
                }),
            );

        if let Some(pause) = plan.pause {
            let issue = run.dir.clone();
            let enabled = pause.enabled;
            let slot = slot_for(enabled);
            let row = run_menu_row(
                "flow-run-pause",
                "Pause run",
                "icons/icon-pause.svg",
                theme::text_dim(),
                false,
                enabled,
                slot,
                cx,
                move |this, window, cx| {
                    this.close_run_menu_to(window, cx);
                    this.pause_run(issue.clone(), cx);
                },
            );
            menu = menu.child(if pause.enabled {
                row
            } else {
                div()
                    .id("flow-run-pause-slot")
                    .opacity(0.55)
                    .tooltip(tooltip_text(
                        pause.reason.unwrap_or("The run cannot be paused yet."),
                    ))
                    .child(row)
                    .into_any_element()
            });
        }
        if matches!(plan.primary, Some(Primary::Resume)) {
            let issue = run.dir.clone();
            let enabled = plan.repo_busy.is_none();
            let slot = slot_for(enabled);
            let row = run_menu_row(
                "flow-run-menu-resume",
                "Resume run",
                "icons/icon-play.svg",
                theme::text_dim(),
                false,
                enabled,
                slot,
                cx,
                move |this, window, cx| {
                    this.close_run_menu_to(window, cx);
                    this.resume_run(issue.clone(), cx);
                },
            );
            if let Some(reason) = &plan.repo_busy {
                menu = menu.child(
                    div()
                        .id("flow-run-menu-resume-slot")
                        .opacity(0.55)
                        .tooltip(tooltip_text(reason.clone()))
                        .child(row)
                        .into_any_element(),
                );
            } else {
                menu = menu.child(row);
            }
        }
        // A held result's one verb besides Abandon is Approve result; the
        // held card owns the button and its confirmation, and the menu names
        // the same command so the overflow never offers Resume instead.
        if run.is_held() {
            let key = run.key.clone();
            let enabled = plan.repo_busy.is_none();
            let slot = slot_for(enabled);
            let row = run_menu_row(
                "flow-run-menu-approve-result",
                "Approve result",
                "icons/icon-check.svg",
                theme::text_dim(),
                false,
                enabled,
                slot,
                cx,
                move |this, window, cx| {
                    this.close_run_menu_to(window, cx);
                    this.request_held_result_modal(key.clone(), window, cx);
                },
            );
            if let Some(reason) = &plan.repo_busy {
                menu = menu.child(
                    div()
                        .id("flow-run-menu-approve-slot")
                        .opacity(0.55)
                        .tooltip(tooltip_text(reason.clone()))
                        .child(row)
                        .into_any_element(),
                );
            } else {
                menu = menu.child(row);
            }
        }

        let id = run.key.id.clone();
        let slot = slot_for(true);
        menu = menu.child(run_menu_row(
            "flow-run-copy-id",
            "Copy run id",
            "icons/icon-copy.svg",
            theme::text_dim(),
            false,
            true,
            slot,
            cx,
            move |this, window, cx| {
                this.close_run_menu_to(window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
                cx.notify();
            },
        ));

        let dir = run.dir.clone();
        let slot = slot_for(true);
        menu = menu.child(run_menu_row(
            "flow-run-open-folder",
            "Open run folder",
            "icons/icon-folder.svg",
            theme::text_dim(),
            false,
            true,
            slot,
            cx,
            move |this, window, cx| {
                this.close_run_menu_to(window, cx);
                this.open_run_folder(dir.clone(), cx);
            },
        ));
        if explain::state_eligible(run, host).is_ok() {
            if self.explain_trigger_state(run, host).is_ok() {
                // The enabled explanation row is the same keyboard-capable row
                // as the rest of this menu; a disabled or pending one keeps
                // the existing row that announces its reason.
                let key = run.key.clone();
                let slot = slot_for(true);
                let row = run_menu_row(
                    "flow-run-explain-menu-row",
                    "Explain this failure",
                    "icons/icon-send.svg",
                    theme::text_dim(),
                    false,
                    true,
                    slot,
                    cx,
                    move |this, window, cx| {
                        this.close_run_menu_to(window, cx);
                        this.start_explain(&key, window, cx);
                    },
                );
                menu = menu.child(
                    div()
                        .id("flow-run-explain-menu-slot")
                        .debug_selector(|| "flow-run-explain-menu".into())
                        .cursor_pointer()
                        .child(row)
                        .into_any_element(),
                );
            } else if let Some(row) = self.render_explain_menu_row(run, host, cx) {
                menu = menu.child(row);
            }
        }

        // Archiving is a reversible hide, so it sits above the destructive
        // rows. A running run stays on the board: only a stopped, waiting or
        // ignored record may be hidden, and Restore is always allowed.
        let moving = run.status == RunState::Running
            || host.is_some_and(|host| {
                matches!(
                    host.phase,
                    Phase::Starting | Phase::Running | Phase::Pausing | Phase::Finishing
                )
            });
        let can_archive = run.archived || !moving;
        let issue = run.dir.clone();
        let archived = run.archived;
        let slot = slot_for(can_archive);
        let row = run_menu_row(
            "flow-run-archive",
            if archived {
                "Restore run"
            } else {
                "Archive run"
            },
            "icons/icon-box.svg",
            theme::text_dim(),
            false,
            can_archive,
            slot,
            cx,
            move |this, window, cx| {
                this.close_run_menu_to(window, cx);
                this.archive_run(issue.clone(), !archived, cx);
            },
        );
        menu = menu.child(if can_archive {
            row
        } else {
            div()
                .id("flow-run-archive-slot")
                .opacity(0.55)
                .tooltip(tooltip_text("Pause the run before archiving."))
                .child(row)
                .into_any_element()
        });

        // An abandoned record or a never-started folder is deletable:
        // the run and the debris it left (worktrees and task branches) go
        // together, so the action is armed once and then confirmed.
        let host_phase = host.map(|host| host.phase);
        if let Some(delete) = actions::delete_flag(run, host_phase) {
            let armed = self.run_ui.delete_confirm.as_ref() == Some(&run.key);
            let key = run.key.clone();
            let enabled = delete.enabled;
            let reason = delete.reason;
            let slot = slot_for(enabled);
            let row = run_menu_row(
                "flow-run-delete",
                if armed {
                    "Click again to delete"
                } else {
                    "Delete run"
                },
                "icons/icon-trash.svg",
                theme::DANGER,
                true,
                enabled,
                slot,
                cx,
                move |this, window, cx| {
                    if !enabled {
                        return;
                    }
                    if this.run_ui.delete_confirm.as_ref() == Some(&key) {
                        this.close_run_menu_to(window, cx);
                        this.delete_run(key.clone(), cx);
                    } else {
                        this.run_ui.delete_confirm = Some(key.clone());
                        cx.notify();
                    }
                },
            );
            menu = menu
                .child(div().my(px(4.)).h(px(1.)).w_full().bg(theme::hairline()))
                .child(if enabled {
                    row
                } else {
                    div()
                        .id("flow-run-delete-slot")
                        .opacity(0.55)
                        .tooltip(tooltip_text(
                            reason.unwrap_or("The run cannot be deleted now."),
                        ))
                        .child(row)
                        .into_any_element()
                });
            if armed {
                menu = menu.child(
                    div()
                        .px(px(theme::scaled(10.)))
                        .pb(px(theme::scaled(6.)))
                        .max_w(px(theme::scaled(230.)))
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(if run.has_run {
                            "Removes the issue folder, its worktrees and branches."
                        } else {
                            "Removes the unstarted issue folder and its files."
                        }),
                );
            }
        }

        if let Some(abandon) = plan.abandon {
            let armed = self.run_ui.abandon_confirm.as_ref() == Some(&run.key);
            let key = run.key.clone();
            let issue = run.dir.clone();
            let enabled = abandon.enabled;
            let slot = slot_for(enabled);
            let row = run_menu_row(
                "flow-run-abandon",
                if armed {
                    "Click again to abandon"
                } else {
                    "Abandon run"
                },
                "icons/icon-close.svg",
                theme::DANGER,
                true,
                enabled,
                slot,
                cx,
                move |this, window, cx| {
                    if this.run_ui.abandon_confirm.as_ref() == Some(&key) {
                        this.close_run_menu_to(window, cx);
                        this.abandon_run(issue.clone(), cx);
                    } else {
                        this.run_ui.abandon_confirm = Some(key.clone());
                        cx.notify();
                    }
                },
            );
            menu = menu
                .child(div().my(px(4.)).h(px(1.)).w_full().bg(theme::hairline()))
                .child(if abandon.enabled {
                    row
                } else {
                    div()
                        .id("flow-run-abandon-slot")
                        .debug_selector(|| "flow-run-abandon-slot".into())
                        .opacity(0.55)
                        .tooltip(tooltip_text(
                            abandon.reason.unwrap_or("The run cannot be abandoned now."),
                        ))
                        .child(row)
                        .into_any_element()
                });
        }
        drop(slot_for);
        self.run_ui.record.menu_row_count.set(focus_index);
        menu.into_any_element()
    }

    /// Open the run's issue folder in the desktop file manager. A failed
    /// launcher is reported on the run's action-error line, never swallowed.
    fn open_run_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = std::process::Command::new("explorer");
            command.arg(&dir);
            command
        };
        #[cfg(not(target_os = "windows"))]
        let mut command = {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(&dir);
            command
        };
        match command.spawn() {
            Ok(_) => self.run_ui.action_error = None,
            Err(error) => {
                self.run_ui.action_error = Some(format!("Could not open the run folder: {error}"));
            }
        }
        cx.notify();
    }
}

// ---- small rendering helpers ----------------------------------------------

/// A state focus band: the main column's flat strip, separated by a hairline.
/// The overflow trigger's focus stop, for the keyboard probes.
impl FlowApp {
    pub fn run_menu_trigger_focus_for_probe(&self) -> Option<gpui::FocusHandle> {
        self.run_ui.record.menu_trigger.clone()
    }
}

/// One run-overflow menu row that works with a keyboard and a screen reader.
///
/// The shared `controls::menu_row_with_icon` is mouse-only; this one carries
/// the same look with a real focus stop, role and label, Enter/Space
/// activation through the shared click path, ArrowUp/ArrowDown moving between
/// rows, and Escape closing the menu and returning focus to the Run pane.
#[expect(
    clippy::too_many_arguments,
    reason = "a menu row is id, label, glyph, ink, destructive, enabled, cx and its action; grouping them would only move the positional list into a struct"
)]
fn run_menu_row(
    selector: &'static str,
    label: impl Into<SharedString>,
    glyph: &'static str,
    ink: gpui::Rgba,
    destructive: bool,
    enabled: bool,
    slot: Option<(usize, gpui::FocusHandle)>,
    cx: &mut Context<FlowApp>,
    on_activate: impl Fn(&mut FlowApp, &mut Window, &mut Context<FlowApp>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let text_color = if destructive {
        theme::DANGER
    } else {
        theme::text()
    };
    let a11y_label = label.clone();
    let visible = label.clone();
    let row_index = slot.as_ref().map(|(index, _)| *index);
    let on_activate = std::rc::Rc::new(on_activate);
    let click_activate = std::rc::Rc::clone(&on_activate);
    let key_activate = on_activate;
    let mut row = div()
        .id(selector)
        .debug_selector(move || selector.into())
        .a11y_menu_item(a11y_label)
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::scaled(12.)))
        .min_h(px(theme::scaled(32.)))
        .px(px(theme::scaled(12.)))
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text_color);
    if let Some((_, handle)) = &slot {
        row = row.track_focus(handle).tab_index(0);
    }
    row.when(enabled, |row| {
        row.cursor_pointer()
            .focus_visible(|style| style.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
    })
    .when(!enabled, |row| row.opacity(0.45))
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(cx.listener(move |this, _, window, cx| {
        if enabled {
            click_activate(this, window, cx);
        }
    }))
    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
        match event.keystroke.key.as_str() {
            "enter" | "space" | " " => {
                if enabled {
                    key_activate(this, window, cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                this.close_run_menu(cx);
                window.focus(&this.run_focus, cx);
                cx.stop_propagation();
            }
            "down" => {
                if let Some(index) = row_index {
                    this.focus_run_menu_row(index, true, window, cx);
                }
                cx.stop_propagation();
            }
            "up" => {
                if let Some(index) = row_index {
                    this.focus_run_menu_row(index, false, window, cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }))
    .child(
        div()
            .flex()
            .items_center()
            .gap(px(theme::scaled(12.)))
            .flex_1()
            .min_w(px(0.))
            .child(icon(glyph, px(16.), ink))
            .child(div().min_w_0().flex_1().truncate().child(visible)),
    )
    .into_any_element()
}

fn focus_band(selector: &'static str) -> gpui::Div {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .gap(px(8.))
        .w_full()
        .border_b_1()
        .border_color(theme::hairline())
        .pb(px(12.))
}

/// One real landing/closure fact, readable to a screen reader and a probe.
fn focus_fact(fact: String) -> AnyElement {
    div()
        .id(SharedString::from(format!("flow-focus-fact-{fact}")))
        .role(gpui::Role::Status)
        .aria_label(fact.clone())
        .test_support()
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_muted())
        .child(fact)
        .into_any_element()
}

/// The ` task NN` suffix a current/paused line uses when the record names a
/// task; no task writes nothing.
fn task_suffix(task: Option<u32>) -> String {
    task.map_or_else(String::new, |task| format!(" task {task:02}"))
}

/// A mono path or id at 13, `text_muted`.
fn head_mono(text: impl Into<String>) -> AnyElement {
    div()
        .min_w_0()
        .max_w(px(theme::scaled(320.)))
        .truncate()
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()))
        .text_color(theme::text_muted())
        .child(text.into())
        .into_any_element()
}

/// A quiet status pill: a glyph and a word on `raised`.
fn quiet_pill(icon_path: &str, word: &str) -> AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(theme::scaled(theme::PILL_HEIGHT)))
        .px(px(8.))
        .rounded_full()
        .bg(theme::raised())
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .child(icon(icon_path, px(theme::icon_tiny()), theme::text_muted()))
        .child(word.to_owned())
        .into_any_element()
}

/// One paragraph from a spec body: headings, rules and table rows are skipped.
fn first_paragraph(body: &str) -> Option<String> {
    let mut paragraph = String::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if line.starts_with('#')
            || line.starts_with('|')
            || line.starts_with("```")
            || line.starts_with("---")
        {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(line);
    }
    (!paragraph.is_empty()).then_some(paragraph)
}

/// `No step has run. Starting writes <run.md> and …`, with the one machine word
/// in the mono face.
fn mono_sentence(lead: &str, mono: &str, tail: &str) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .text_size(px(theme::font_meta()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .child(lead.to_owned())
        .child(
            div()
                .font_family(theme::code_font())
                .text_color(theme::text_dim())
                .child(mono.to_owned()),
        )
        .child(tail.to_owned())
        .into_any_element()
}

/// A quiet chip-like button: no fill until armed, and then the danger wash.
/// Keyboard Enter/Space activates it on the tab stop its caller chooses.
fn ghost_button(
    selector: String,
    label: &str,
    icon_path: Option<&str>,
    danger: bool,
    tab_index: isize,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let on_click: ClickCallback = Rc::new(on_click);
    let key_click = Rc::clone(&on_click);
    let color = if danger {
        theme::DANGER
    } else {
        theme::text_muted()
    };
    let mut button = div()
        .id(SharedString::from(format!("{selector}-button")))
        .debug_selector(move || selector.clone())
        .flex_shrink_0()
        .h(shell::control_height())
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(if danger {
            theme::DANGER
        } else {
            theme::hairline()
        })
        .when(danger, |button| button.bg(theme::danger_bg()))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .cursor_pointer()
        .tab_index(tab_index)
        .focus_visible(move |style| style.border_color(theme::accent()).bg(theme::raised()))
        .hover(move |style| style.bg(theme::raised()))
        .a11y_button(label.to_owned())
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if crate::ui::review_modal::is_activation_key(event.keystroke.key.as_str()) {
                window.prevent_default();
                cx.stop_propagation();
                key_click(&gpui::ClickEvent::default(), window, cx);
            }
        })
        .test_support();
    if let Some(path) = icon_path {
        button = button.child(icon(path, px(theme::icon_tiny()), color));
    }
    button.child(label.to_owned()).into_any_element()
}

type ClickCallback = Rc<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)>;

/// Put a kit button (which draws its own box and has no tab stop of its own)
/// inside a single keyboard tab stop that runs its click action on Enter or
/// Space. The kit button keeps the inner `id`; the wrapper adds no second box
/// and stops key propagation so background shortcuts never also fire.
/// The one filled primary of a surface: accent fill, on-accent ink, with the
/// design's leading icon. Keyboard Enter/Space activates once (prevent_default
/// suppresses GPUI's KeyUp click synthesis). Disabled stays at 45 % and keeps
/// its word and ignores pointer and keyboard activation.
pub(crate) fn run_primary_action_button(
    id: String,
    label: &str,
    icon_path: Option<&str>,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let on_click: ClickCallback = Rc::new(on_click);
    let key_click = Rc::clone(&on_click);
    let mut button = div()
        .id(SharedString::from(id))
        .flex_shrink_0()
        .h(shell::control_height())
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .bg(theme::accent())
        .border_1()
        .border_color(theme::accent())
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::on_accent())
        .cursor_pointer()
        .when(enabled, |button| {
            button.tab_index(0).focus_visible(move |style| {
                style
                    .border_color(theme::on_accent())
                    .bg(theme::accent_hover())
            })
        })
        .when(enabled, |button| button.hover(|style| style.opacity(0.9)))
        .when(!enabled, |button| button.opacity(0.45))
        .a11y_button(label.to_owned())
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if enabled && crate::ui::review_modal::is_activation_key(event.keystroke.key.as_str()) {
                window.prevent_default();
                cx.stop_propagation();
                key_click(&gpui::ClickEvent::default(), window, cx);
            }
        })
        .test_support();
    if let Some(path) = icon_path {
        button = button.child(icon(path, px(theme::icon_tiny()), theme::on_accent()));
    }
    button.child(label.to_owned()).into_any_element()
}

pub(crate) use run_primary_action_button as primary_button;

/// A shared head action: a primary or a quiet chip under its own debug
/// selector, with the reason a disabled button is disabled in its tooltip.
fn action_button(
    id: &'static str,
    label: &str,
    primary: bool,
    icon_path: Option<&'static str>,
    enabled: bool,
    reason: Option<&str>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    // A stateful wrapper is what carries a tooltip in this gpui rev; the kit
    // button keeps the click, the wrapper names the control and its reason.
    let mut wrapper = div()
        .id(SharedString::from(id))
        .debug_selector(move || id.into());
    if let Some(reason) = reason {
        wrapper = wrapper.tooltip(tooltip_text(reason.to_owned()));
    }
    let button = if primary {
        run_primary_action_button(format!("{id}-button"), label, icon_path, enabled, on_click)
    } else {
        controls::button(
            format!("{id}-button"),
            label.to_owned(),
            BtnKind::Chip,
            theme::accent(),
            theme::font_control(),
            enabled,
            on_click,
        )
    };
    wrapper.child(button).into_any_element()
}

/// A shared button under its own debug selector: the kit button does not take
/// one, and the probes click the wrapper's centre.
fn probed(id: &'static str, element: AnyElement) -> AnyElement {
    div()
        .debug_selector(move || id.into())
        .child(element)
        .into_any_element()
}

/// The colour a step state is drawn in, for the workflow diagram.
pub(crate) fn state_color_public(state: StepState) -> gpui::Rgba {
    state_color(state)
}

fn state_color(state: StepState) -> gpui::Rgba {
    match state {
        StepState::Done => theme::ADD,
        StepState::Running => theme::BEHIND,
        StepState::Failed => theme::DANGER,
        StepState::Waiting => theme::CHANGES,
        StepState::Idle => theme::text_dim(),
        StepState::Skipped => theme::text_muted(),
        StepState::Held => theme::CHANGES,
    }
}

fn state_icon(state: StepState) -> &'static str {
    match state {
        StepState::Done => "icons/icon-check.svg",
        StepState::Running => "icons/icon-arc.svg",
        StepState::Failed => "icons/icon-close.svg",
        StepState::Waiting => "icons/icon-shield.svg",
        StepState::Idle => "icons/icon-clock.svg",
        StepState::Skipped => "icons/icon-minus.svg",
        StepState::Held => "icons/icon-shield.svg",
    }
}

pub(crate) fn kind_icon(kind: Option<StepKind>) -> &'static str {
    match kind {
        Some(StepKind::Harness) => "icons/icon-terminal.svg",
        Some(StepKind::Gate) => "icons/icon-gate.svg",
        Some(StepKind::Question) => "icons/icon-help.svg",
        Some(StepKind::Merge) => "icons/icon-merge.svg",
        Some(StepKind::Summary) => "icons/icon-file.svg",
        Some(StepKind::Cleanup) => "icons/icon-trash.svg",
        None => "icons/icon-flow.svg",
    }
}

fn kind_word(kind: Option<StepKind>) -> &'static str {
    match kind {
        Some(StepKind::Harness) => "harness",
        Some(StepKind::Gate) => "gate",
        Some(StepKind::Question) => "question",
        Some(StepKind::Merge) => "merge",
        Some(StepKind::Summary) => "summary",
        Some(StepKind::Cleanup) => "cleanup",
        None => "step",
    }
}

/// `test gate`, `code harness`, `merge step`: the step's word in a phrase.
fn step_label(step: &StepView) -> String {
    format!("{} {}", step.id, kind_word(step.kind))
}

fn is_blocked(run: &Run, phase: Option<Phase>) -> bool {
    if phase.is_some_and(Phase::is_driving) {
        return false;
    }
    let terminal =
        run.status.is_terminal() || matches!(phase, Some(Phase::Done) | Some(Phase::Abandoned));
    !terminal && (phase == Some(Phase::Blocked) || run.status.is_blocked())
}

/// Whether the scanned record is the durable held-result state: a blocked,
/// still-open run carrying the engine's `held_result` marker and no open
/// question. The marker is what separates it from an ordinary block or a
/// failed gate; a closed record and an open question keep their own focuses.
fn is_held(run: &Run) -> bool {
    run.is_held()
}

fn is_paused(run: &Run, phase: Option<Phase>) -> bool {
    if phase.is_some_and(Phase::is_driving) {
        return false;
    }
    let terminal =
        run.status.is_terminal() || matches!(phase, Some(Phase::Done) | Some(Phase::Abandoned));
    !terminal && (phase == Some(Phase::Paused) || (phase.is_none() && run.status.is_paused()))
}

/// The last failing line the engine left: the repair record first, then a
/// failed session's transcript, then the newest failed attempt in `run.md`.
///
/// The repair is first because it is the engine's own sentence about why the
/// step stopped, and the only one that survives the app restarting — the card
/// promises the repair file has the detail, so it must read it.
/// When a blocked attempt failed because `disable_mcp` could not be enforced
/// (including runs recorded before the typed refusal error existed), the
/// plain-words explanation and the only way forward, for the blocked card.
fn mcp_disable_blocked_hint(line: Option<&str>, stop_reason: Option<&str>) -> Option<&'static str> {
    let haystack = format!("{} {}", line.unwrap_or(""), stop_reason.unwrap_or(""));
    let refused = haystack.contains("Disable MCP is enabled for this step")
        || haystack.contains("unsupported: harness operation mcp_servers")
        || haystack.contains("unsupported mcp_set");
    refused.then_some(
        "Disable MCP is on for this step, but its harness cannot turn runtime MCP servers off. \
         No session ever started. Retry step repeats the same refusal because a started run keeps \
         its pinned flow: turn Disable MCP off in the flow and start a new run (Abandon closes this one).",
    )
}

fn failure_line(run: &Run, failed: Option<&StepView>) -> Option<String> {
    let repair = failure_repair(run, failed).and_then(|repair| {
        repair
            .summary
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|reason| format!("{} attempt {}: {reason}", repair.step, repair.attempt))
    });
    if repair.is_some() {
        return repair;
    }
    let session_line = run
        .sessions
        .iter()
        .rev()
        .find(|session| matches!(session.status.as_str(), "failed" | "timed-out"))
        .and_then(|session| {
            session
                .text
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty() && !is_session_placeholder(line))
        })
        .map(|line| line.trim().to_owned());
    if session_line.is_some() {
        return session_line;
    }
    run.rows
        .iter()
        .rev()
        .find(|row| outcome_state(&row.outcome) == StepState::Failed)
        .map(|row| {
            format!(
                "{} · task {} · attempt {} · {} · {}",
                row.step, row.task, row.attempt, row.outcome, row.at
            )
        })
}

/// The newest repair for `failed`, or the newest repair at all when the run
/// has no failing step: the card and its link must quote the same record.
fn failure_repair<'a>(run: &'a Run, failed: Option<&StepView>) -> Option<&'a store::Repair> {
    let step = failed.map(|step| step.id.as_str());
    run.repairs
        .iter()
        .rev()
        .find(|repair| step.is_none_or(|id| repair.step == id))
}

/// The repair an attempt row's own attempt wrote, when it wrote one.
fn attempt_repair<'a>(run: &'a Run, group: &LogGroup, row: &RunRow) -> Option<&'a store::Repair> {
    let task = (group.task != "-").then_some(group.task.as_str());
    run.repairs.iter().rev().find(|repair| {
        repair.step == row.step && repair.attempt == row.attempt && repair.task.as_deref() == task
    })
}

/// The door writes this line into a session that left no text. It is a
/// placeholder in the artifact, not a reason, so the card never quotes it.
fn is_session_placeholder(line: &str) -> bool {
    line.trim() == "_The session reported no text._"
}

/// The host log's newest failing line, when this window drove the run.
fn host_failure_line(host: Option<&RunSnapshot>) -> Option<String> {
    let host = host?;
    host.log
        .iter()
        .rev()
        .find(|line| is_failure_line(line))
        .or_else(|| host.log.iter().rev().find(|line| !line.trim().is_empty()))
        .map(|line| line.trim().to_owned())
}

fn is_failure_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("fail")
        || lower.contains("error")
        || lower.contains("exited")
        || lower.contains("timed out")
        || lower.contains("conflict")
        || lower.contains("dirty")
        || lower.contains("budget spent")
}

/// The `HH:MM` of an RFC 3339 stamp, for the paused note's clock.
fn clock_word(stamp: &str) -> Option<String> {
    let (_, rest) = stamp.trim().split_once('T')?;
    let (hour, rest) = rest.split_once(':')?;
    let (minute, _) = rest.split_once(':')?;
    Some(format!("{hour}:{minute}"))
}

/// The recorded duration of one attempt, from its evidence file. `—` when the
/// attempt predates the evidence record (or was not the latest attempt kept
/// for its step/task); the old timestamp span is never shown as a duration.
fn attempt_duration(run: &Run, step: &str, task: Option<u32>, attempt: &str) -> String {
    run.evidence
        .iter()
        .filter(|evidence| {
            evidence.step == step
                && evidence.task == task
                && evidence.attempt.to_string() == attempt
        })
        .max_by(|left, right| {
            left.started
                .cmp(&right.started)
                .then_with(|| left.finished.cmp(&right.finished))
        })
        .map(|evidence| duration_ms_words(evidence.duration_ms))
        .unwrap_or_else(|| "—".to_owned())
}

/// A recorded duration in the header's short form: milliseconds below a
/// second, otherwise the same minutes/seconds shape as [`duration_words`].
pub(crate) fn duration_ms_words(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        duration_words((ms / 1_000) as i64)
    }
}

fn duration_words(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3_600, (seconds % 3_600) / 60)
    }
}

/// The phase in one word, with an ellipsis where the engine is moving.
fn phase_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Starting => "Starting…",
        Phase::Running => "Running",
        Phase::Pausing => "Pausing…",
        Phase::Paused => "Paused",
        Phase::Waiting => "Waiting on you",
        Phase::Finishing => "Finishing…",
        Phase::Done => "Done",
        Phase::Blocked => "Blocked",
        Phase::Abandoned => "Abandoned",
        Phase::Failed => "Failed",
    }
}

/// Whether the phase is a moving one: this is where a spinner is allowed to
/// show, and reduced motion keeps the word.
fn phase_moves(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Starting | Phase::Running | Phase::Pausing | Phase::Finishing
    )
}

/// The error lines the run body shows above its state focus: the window's own
/// refusal first, then the host worker's.
///
/// A worker that never reached the engine — the door is not published, the
/// worker thread could not start — fails before it writes a log line, so the
/// snapshot's error is the only trace of a `Retry gate` that did nothing. The
/// same sentence twice is one line.
fn run_error_lines(action_error: Option<&str>, host: Option<&RunSnapshot>) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for error in [action_error, host.and_then(|host| host.error.as_deref())]
        .into_iter()
        .flatten()
    {
        let error = error.trim();
        if !error.is_empty() && !lines.iter().any(|line| line == error) {
            lines.push(error.to_owned());
        }
    }
    lines
}

/// One readable line for a start, resume, pause, retry or abandon the host
/// refused, or for a worker that failed before it could drive.
fn action_error_line(error: &str) -> AnyElement {
    div()
        .id("flow-run-action-error-line")
        .debug_selector(|| "flow-run-action-error".into())
        .w_full()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::DANGER)
        .bg(theme::danger_bg())
        .px(px(12.))
        .py(px(10.))
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()))
        .text_color(theme::DANGER)
        .child(error.to_owned())
        .into_any_element()
}

/// The workflow's one warning line: a missing or unreadable workflow file
/// means the bands came from the log.
/// A durable warning when a harness attempt ran as the harness default instead
/// of the flow's requested agent. Read from the latest attempt evidence: the
/// fallback is a fact of the attempt, not a transient toast.
fn agent_fallback_text(run: &Run) -> Option<String> {
    let mut labels: Vec<String> = Vec::new();
    let mut requested: Option<&str> = None;
    for evidence in &run.evidence {
        if evidence.agent_fallback.is_none() {
            continue;
        }
        let label = match evidence.task {
            Some(task) => format!("{} (task {task})", evidence.step),
            None => evidence.step.clone(),
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
        if requested.is_none() {
            requested = evidence.agent_requested.as_deref();
        }
    }
    if labels.is_empty() {
        return None;
    }
    let requested = requested.map_or_else(String::new, |agent| format!(" (requested `{agent}`)"));
    Some(format!(
        "{} ran as the harness default{}. The flow's agent was not installed on this machine; \
         install it from the flow's editor to run these steps as the flow's own agent.",
        labels.join(", "),
        requested
    ))
}

fn agent_fallback_band(run: &Run) -> Option<AnyElement> {
    let text = agent_fallback_text(run)?;
    Some(
        div()
            .id("flow-run-agent-fallback")
            .debug_selector(|| "flow-run-agent-fallback".into())
            .mx(px(20.))
            .my(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::WARN)
            .bg(theme::well())
            .text_size(px(theme::font_sub()))
            .line_height(relative(1.45))
            .text_color(theme::WARN)
            .whitespace_normal()
            .child(text)
            .into_any_element(),
    )
}

fn workflow_note_row(note: &str) -> AnyElement {
    div()
        .id("flow-run-workflow-note-line")
        .debug_selector(|| "flow-run-workflow-note".into())
        .flex()
        .items_start()
        .gap(px(8.))
        .mx(px(16.))
        .my(px(10.))
        .rounded(px(6.))
        .bg(theme::well())
        .px(px(12.))
        .py(px(8.))
        .text_size(px(theme::font_meta()))
        .line_height(relative(1.45))
        .text_color(theme::text_dim())
        .child(icon(
            "icons/icon-help.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .child(div().flex_1().min_w_0().child(note.to_owned()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disable_mcp_refusal_hint_covers_new_and_legacy_refusal_text() {
        assert!(mcp_disable_blocked_hint(None, Some("a step timed out")).is_none());
        assert!(
            mcp_disable_blocked_hint(
                Some("analyze attempt 1: harness: the door refused {\"error\":\"unsupported: harness operation mcp_servers\"}"),
                None
            )
            .is_some()
        );
        assert!(
            mcp_disable_blocked_hint(
                None,
                Some("Disable MCP is enabled for this step, but the harness could not turn runtime MCP servers off")
            )
            .is_some()
        );
    }

    use crate::store::{Column, Repair, Run, RunKey, Session};

    /// Every state the run screen can draw has a glyph that ships: a renamed
    /// icon would otherwise draw nothing where the word belongs.
    #[test]
    fn every_step_state_has_a_glyph_that_ships() {
        // Ask the source a caller asks, not this app's own embed table: the
        // shared 24-grid glyphs (`icon-check` among them) live in
        // `warpui-kit-platform` now, and a lookup against `Assets::get` alone
        // would fail while the UI rendered them fine.
        let source = crate::assets::EmbedAssets::new();
        for state in [
            StepState::Done,
            StepState::Running,
            StepState::Failed,
            StepState::Waiting,
            StepState::Idle,
            StepState::Skipped,
            StepState::Held,
        ] {
            let path = state_icon(state);
            assert!(
                gpui::AssetSource::load(&source, path)
                    .ok()
                    .flatten()
                    .is_some(),
                "{path} ships for {state:?}"
            );
        }
    }

    /// A run record with the fields the failure line reads.
    fn run() -> Run {
        Run {
            key: RunKey {
                repo: std::path::PathBuf::from("/tmp/repo"),
                id: "demo".to_owned(),
            },
            dir: std::path::PathBuf::from("/tmp/repo/.scratch/demo"),
            has_run: true,
            title: "Demo".to_owned(),
            column: Column::Blocked,
            status: crate::store::RunState::Blocked,
            held_result: false,
            waiting_for_door: false,
            step: "analyze".to_owned(),
            workflow: "implement@1".to_owned(),
            attempts: 3,
            attempt_budget: None,
            tasks_total: 0,
            tasks_done: 0,
            task_rows: Vec::new(),
            task_levels: Vec::new(),
            question: None,
            open_questions: Vec::new(),
            rows: Vec::new(),
            stop_reason: None,
            graph: None,
            workflow_path: None,
            workflow_note: None,
            steps: Vec::new(),
            spec: String::new(),
            result_summary: None,
            tasks: String::new(),
            sessions: Vec::new(),
            repairs: Vec::new(),
            evidence: Vec::new(),
            note: None,
            started: None,
            archived: false,
            updated: None,
            scan_stamp: 0,
        }
    }

    fn repair(step: &str, attempt: u32, summary: &str) -> Repair {
        Repair {
            step: step.to_owned(),
            task: None,
            attempt: attempt.to_string(),
            of: "3".to_owned(),
            outcome: "blocked".to_owned(),
            at: format!("2026-11-22T10:3{attempt}:22Z"),
            summary: summary.to_owned(),
            path: PathBuf::from(format!("repairs/{attempt:02}.md")),
        }
    }

    fn timed_out_session(text: &str) -> Session {
        Session {
            session: "session-1".to_owned(),
            harness: "dsh".to_owned(),
            step: "analyze".to_owned(),
            task: None,
            attempt: "3".to_owned(),
            status: "timed-out".to_owned(),
            updated: "2026-11-22T10:33:22Z".to_owned(),
            text: text.to_owned(),
            path: PathBuf::from("sessions/analyze.md"),
        }
    }

    #[test]
    fn the_blocked_card_quotes_the_repair_not_the_session_placeholder() {
        let mut run = run();
        run.sessions = vec![timed_out_session("_The session reported no text._")];
        run.repairs = vec![repair(
            "analyze",
            3,
            "harness blocked: the session did not report idle within 300s",
        )];

        let line = failure_line(&run, None).expect("the repair names the reason");

        assert!(
            line.contains("analyze attempt 3:"),
            "the line names the step and attempt: {line}"
        );
        assert!(
            line.contains("did not report idle"),
            "the line is the engine's own sentence: {line}"
        );
        assert!(
            !line.contains("reported no text"),
            "the session's placeholder is never a reason: {line}"
        );
    }

    #[test]
    fn an_attempt_row_names_the_repair_its_own_attempt_wrote() {
        let mut run = run();
        run.repairs = vec![
            Repair {
                task: Some("01".to_owned()),
                path: PathBuf::from("repairs/01.md"),
                ..repair("code", 1, "the test gate failed")
            },
            Repair {
                task: Some("02".to_owned()),
                path: PathBuf::from("repairs/02.md"),
                ..repair("code", 1, "the fmt gate failed")
            },
        ];
        let group = LogGroup {
            step: "code".to_owned(),
            task: "01".to_owned(),
            rows: Vec::new(),
        };
        let mut row = RunRow {
            step: "code".to_owned(),
            task: "01".to_owned(),
            attempt: "1".to_owned(),
            outcome: "blocked".to_owned(),
            at: "2026-11-22T10:31:22Z".to_owned(),
        };

        let found = attempt_repair(&run, &group, &row).expect("the attempt has a repair");
        assert_eq!(found.path, PathBuf::from("repairs/01.md"));

        row.attempt = "2".to_owned();
        assert!(
            attempt_repair(&run, &group, &row).is_none(),
            "an attempt with no repair is not another attempt's"
        );
    }

    #[test]
    fn the_placeholder_alone_leaves_no_failure_line() {
        let mut run = run();
        run.sessions = vec![timed_out_session("_The session reported no text._")];

        assert!(
            failure_line(&run, None).is_none(),
            "a session that wrote no text is not a reason"
        );
    }

    #[test]
    fn every_error_the_window_and_the_worker_left_is_one_line_each() {
        let snapshot = RunSnapshot {
            issue: std::path::PathBuf::from("/tmp/repo/.scratch/demo"),
            repo: std::path::PathBuf::from("/tmp/repo"),
            title: "Demo".to_owned(),
            phase: Phase::Failed,
            status: None,
            started: "2026-11-22T14:05:00Z".to_owned(),
            finished: Some("2026-11-22T14:05:01Z".to_owned()),
            error: Some("harness: the door is not published".to_owned()),
            log: Vec::new(),
        };

        assert_eq!(
            run_error_lines(None, Some(&snapshot)),
            vec!["harness: the door is not published".to_owned()],
            "a worker that never logged is still visible"
        );
        assert_eq!(
            run_error_lines(Some("  "), Some(&snapshot)).len(),
            1,
            "blank action errors are not lines"
        );
    }

    #[test]
    fn a_fallback_agent_attempt_is_named_in_the_warning_text() {
        let mut record = run();
        record
            .evidence
            .push(warp_flow_core::evidence::StepEvidence {
                step: "code".to_owned(),
                task: Some(1),
                agent_requested: Some("warp-flow-repo-demo-abcdef".to_owned()),
                agent_fallback: Some("not-installed".to_owned()),
                ..Default::default()
            });
        let text = agent_fallback_text(&record).expect("a fallback warning");
        assert!(
            text.contains("code (task 1) ran as the harness default"),
            "{text}"
        );
        assert!(
            text.contains("requested `warp-flow-repo-demo-abcdef`"),
            "{text}"
        );
        assert!(agent_fallback_text(&run()).is_none());
    }
}
