//! The selected step/task record of the Run tab.
//!
//! The record is a pure projection of the scanned [`Run`], the pinned graph
//! and the shared readers: the header carries the step id, its real kind, the
//! per-task flag, the pinned revision and a duration only when real
//! timestamps support one. A per-task step with more than one task offers the
//! real tasks as a selector; selecting one scopes every section and pushes
//! history. [`document::read_folder`] and [`task_read::read_task`] run on the
//! background executor with a [`ReadGeneration`] token, so a slow read for an
//! old step/task can never paint into the selected one.
//!
//! The record body is Concept A's compact step bar, horizontal task chips and
//! tabbed output surface. A gate shows its command and recorded output directly
//! (with History under a tab); other steps prefer their primary document, then
//! their session report, then their changed-file kit diff (Split by default via
//! `warpui-kit-diff`), and keep Artifacts and History under their own tabs.
//! Attempts, log rows, artifacts and files stay scoped to the selected task.
//!
//! Expansion and selection state lives in the foundation [`ViewState`]; the
//! window pushes history for task/file selection. Nothing here reads a file
//! or runs git directly; the record state keeps only the shared readers'
//! answers, and every markdown surface is a slot built from that answer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, KeyDownEvent, Role, ScrollHandle, SharedString,
    Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::menu::ContextMenuExt as _;
use warp_flow_core::artifact::Document as ArtifactDocument;
use warp_flow_core::graph::StepKind;
use warpui_kit_core::{A11y as _, icon, motion, text_menu};
use warpui_kit_diff::{DiffMode, DiffOptions, DiffScrollHandles, render_diff_with_scroll};

use crate::host::RerunFromStepEligibility;
use crate::store::{
    self, Repair, Run, RunKey, RunRow, StepEvidence, StepState, StepView, TaskRow, outcome_state,
};
use crate::theme;
use crate::ui::document::{self, DocumentKind, FolderRead};
use crate::ui::review_modal::review_button_action;
use crate::ui::task_read::{self, ReadGeneration, TaskRead};
use crate::ui::view_state::ViewState;
use crate::ui::window::{DocSlot, FlowApp, ensure_document};

use super::run_rail;
use super::{
    attempt_duration, attempt_repair, count_word, duration_ms_words, is_session_placeholder,
    state_color, state_icon,
};

/// The run/step/task a record read belongs to, with the scan it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordScope {
    key: RunKey,
    step: String,
    task: Option<u32>,
    per_task: bool,
    stamp: u64,
}

impl RecordScope {
    /// Whether this scope is still the selected run/step/task, regardless of
    /// whether a newer scan has started another read.
    fn matches_selection(
        &self,
        key: &RunKey,
        step: &str,
        task: Option<u32>,
        per_task: bool,
    ) -> bool {
        self.key == *key && self.step == step && self.task == task && self.per_task == per_task
    }
}

/// The selected step/task, resolved from the foundation view state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Selection {
    step: String,
    task: Option<u32>,
    per_task: bool,
}

/// The tab of a non-gate record body (or a gate's Output/History switch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordOutputTab {
    GateOutput,
    Doc,
    Report,
    Diff,
    Artifacts,
    History,
    Overview,
}

/// One rendered tab in the record's tab strip.
struct RecordTabItem {
    tab: RecordOutputTab,
    selector: &'static str,
    label: String,
}

/// One run's record read state, kept on the open Run screen.
pub(crate) struct RecordState {
    data: Option<RecordData>,
    pending: Option<RecordScope>,
    reads: ReadGeneration,
    /// The read-only markdown editors for primary documents and expanded
    /// artifacts. They are created in `prepare_run_record`, before the frame
    /// borrows the run, so rendering only reads them.
    slots: BTreeMap<PathBuf, Option<DocSlot>>,
    /// The Run overflow menu trigger's focus stop, allocated once for the open
    /// run so the trigger is a real keyboard and pointer focus target.
    pub(crate) menu_trigger: Option<gpui::FocusHandle>,
    /// The Run overflow menu's row focus stops and how many rows it rendered
    /// last frame. The menu lives in the run head, outside the run record, but
    /// these handles belong to the open run's screen state and reset with it,
    /// so ArrowUp/ArrowDown can move focus between rows exactly as they were
    /// drawn.
    pub(crate) menu_rows: Vec<gpui::FocusHandle>,
    /// How many focusable rows the menu rendered last frame.
    pub(crate) menu_row_count: std::cell::Cell<usize>,
    /// The row Arrow keys last focused, when the menu is open.
    pub(crate) menu_cursor: Option<usize>,
    /// The person's explicit tab choice for this scope; `None` follows the
    /// record's preferred default tab.
    record_tab: Option<RecordOutputTab>,
    /// The file picked in the record's Diff tab; reset to the first non-binary
    /// file when `(run, step, task)` changes.
    diff_file: Option<String>,
    diff_mode: DiffMode,
    diff_wrap: bool,
    diff_scroll: DiffScrollHandles,
    scope_key: Option<(RunKey, String, Option<u32>)>,
}

impl Default for RecordState {
    fn default() -> Self {
        Self {
            data: None,
            pending: None,
            reads: ReadGeneration::default(),
            slots: BTreeMap::new(),
            menu_trigger: None,
            menu_rows: Vec::new(),
            menu_row_count: std::cell::Cell::new(0),
            menu_cursor: None,
            record_tab: None,
            diff_file: None,
            diff_mode: DiffMode::Split,
            diff_wrap: false,
            diff_scroll: DiffScrollHandles::default(),
            scope_key: None,
        }
    }
}

/// A primary document rendered inline: the real body and its front-matter
/// verdict (only when the artifact has one).
struct RecordPrimary {
    path: PathBuf,
    relative: String,
    key: String,
    body: String,
    verdict: Option<String>,
}

/// One other real document/session/repair rendered as an expandable artifact.
struct RecordArtifact {
    path: PathBuf,
    relative: String,
    key: String,
    label: String,
    description: String,
    body: Option<String>,
    note: Option<String>,
    is_session: bool,
}

/// A declared artifact the record expects but the issue folder does not have.
struct RecordMissing {
    relative: String,
    key: String,
}

/// A `.scratch/` bookkeeping path a task's branch touched, split out of the
/// task's real Changed files: run bookkeeping, never the task's work.
struct RecordRunArtifact {
    path: PathBuf,
    relative: String,
    key: String,
    label: String,
    body: Option<String>,
    note: Option<String>,
}

/// A gate attempt's full log artifact, read on the background executor.
///
/// `text` is the file's content when it was readable; a missing file is a
/// `note` beside the recorded twenty-line tail, never a blank panel.
struct GateLog {
    path: PathBuf,
    relative: String,
    text: Option<String>,
    note: Option<String>,
    truncated: bool,
}

/// The result of one record read for one scope.
struct RecordData {
    scope: RecordScope,
    folder_error: Option<String>,
    primary: Vec<RecordPrimary>,
    primary_missing: Vec<RecordMissing>,
    artifacts: Vec<RecordArtifact>,
    run_artifacts: Vec<RecordRunArtifact>,
    task: Option<Result<TaskRead, String>>,
    gate_log: Option<GateLog>,
    /// The host's read-only Rerun from step verdict for this selected step.
    rerun_eligibility: Result<RerunFromStepEligibility, String>,
}

/// One attempt entry: the log row and/or the repair record for that attempt.
#[derive(Default)]
struct AttemptEntry<'a> {
    row: Option<&'a RunRow>,
    repair: Option<&'a Repair>,
}

impl FlowApp {
    // ---- preparation and background reads ----------------------------------

    /// Resolve the selected step/task, start the shared readers' background
    /// read for it when the selection or scan moved, and prepare the markdown
    /// editor slots the frame will draw.
    pub(super) fn prepare_run_record(
        &mut self,
        key: &RunKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prepared = {
            let Some(run) = self.snapshot.find(key) else {
                return;
            };
            let Some(selection) = selected_record(run, &self.view_state) else {
                return;
            };
            let desired = RecordScope {
                key: key.clone(),
                step: selection.step.clone(),
                task: selection.task,
                per_task: selection.per_task,
                stamp: run.scan_stamp,
            };
            let needs_read = {
                let record = &self.run_ui.record;
                let loaded = record
                    .data
                    .as_ref()
                    .is_some_and(|data| data.scope == desired);
                !loaded && record.pending.as_ref() != Some(&desired)
            };
            let read_run = needs_read.then(|| run.clone());
            (desired, read_run)
        };
        let (desired, read_run) = prepared;
        if let Some(run) = read_run {
            self.begin_run_record_read(run, desired.clone(), cx);
        }

        {
            let scope_key = (key.clone(), desired.step.clone(), desired.task);
            let record = &mut self.run_ui.record;
            if record.scope_key.as_ref() != Some(&scope_key) {
                record.scope_key = Some(scope_key);
                record.record_tab = None;
                record.diff_file = None;
                record.diff_scroll = DiffScrollHandles::default();
            }
        }

        let mut record = std::mem::take(&mut self.run_ui.record);
        {
            let RecordState { data, slots, .. } = &mut record;
            let issue_dir = self.snapshot.find(key).map(|run| run.dir.clone());
            if let Some(data) = data.as_ref().filter(|data| {
                data.scope
                    .matches_selection(key, &desired.step, desired.task, desired.per_task)
            }) && let Some(issue_dir) = issue_dir.as_deref()
            {
                for document in &data.primary {
                    ensure_record_slot(
                        slots,
                        key,
                        issue_dir,
                        &document.path,
                        &document.body,
                        window,
                        cx,
                    );
                }
                for artifact in &data.artifacts {
                    if let Some(body) = &artifact.body
                        && (artifact.is_session
                            || self.view_state.artifact_expanded(key, &artifact.path))
                    {
                        ensure_record_slot(slots, key, issue_dir, &artifact.path, body, window, cx);
                    }
                }
                for artifact in &data.run_artifacts {
                    if let Some(body) = &artifact.body
                        && self.view_state.artifact_expanded(key, &artifact.path)
                    {
                        ensure_record_slot(slots, key, issue_dir, &artifact.path, body, window, cx);
                    }
                }
            }
        }
        self.run_ui.record = record;
    }

    fn begin_run_record_read(&mut self, run: Run, scope: RecordScope, cx: &mut Context<Self>) {
        let token = self.run_ui.record.reads.begin();
        self.run_ui.record.pending = Some(scope.clone());
        let read_scope = scope.clone();
        let host = Arc::clone(&self.host);
        let rerun_issue = run.dir.clone();
        let rerun_step = scope.step.clone();
        cx.spawn(async move |this, cx| {
            let data = cx
                .background_executor()
                .spawn(async move {
                    let folder = document::read_folder(&run.dir);
                    let task_read = if read_scope.per_task {
                        read_scope.task.map(|number| {
                            task_read::read_task(&run.key.repo, &run.dir, number, &run)
                        })
                    } else {
                        None
                    };
                    let rerun_eligibility = host
                        .rerun_from_step_eligibility(&rerun_issue, &rerun_step)
                        .map_err(|error| error.to_string());
                    build_record_data(&read_scope, &run, folder, task_read, rerun_eligibility)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let current = this.run_ui.record.reads.is_current(token)
                    && this.run_ui.record.pending.as_ref() == Some(&scope);
                if !current {
                    return;
                }
                this.run_ui.record.data = Some(data);
                this.run_ui.record.pending = None;
                cx.notify();
            });
        })
        .detach();
    }

    // ---- rendering ---------------------------------------------------------

    /// The selected step's complete real record, or `None` when the run has no
    /// selected step.
    pub(super) fn render_selected_step_record(
        &self,
        run: &Run,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let selection = selected_record(run, &self.view_state)?;
        let step = run.steps.iter().find(|step| step.id == selection.step)?;
        let state = scoped_state(run, step, selection.task);
        let data = self.run_ui.record.data.as_ref().filter(|data| {
            data.scope
                .matches_selection(&run.key, &step.id, selection.task, selection.per_task)
        });

        let mut root = div()
            .id("flow-selected-step")
            .debug_selector(|| "flow-selected-step".into())
            .flex()
            .flex_col()
            .w_full()
            .child(self.render_record_header(run, step, &selection, state, data, cx));

        if step.kind == Some(StepKind::Gate) {
            let tabs = record_tabs(run, step, &selection, data);
            let active = self
                .run_ui
                .record
                .record_tab
                .filter(|tab| tabs.iter().any(|item| item.tab == *tab))
                .unwrap_or(RecordOutputTab::GateOutput);
            root = root.child(self.render_record_tabs(&tabs, active, cx));
            match active {
                RecordOutputTab::History => {
                    root = root.child(self.render_record_history_body(run, step, &selection));
                }
                RecordOutputTab::Artifacts => {
                    root = root.child(self.render_record_artifacts_body(run, step, data, cx));
                }
                _ => {
                    if let Some(gate) = self.render_record_gate(run, step, &selection, data, cx) {
                        root = root.child(gate);
                    }
                }
            }
            return Some(root.into_any_element());
        }

        let Some(data) = data else {
            if step.kind != Some(StepKind::Question) {
                root = root.child(
                    div()
                        .id("flow-record-reading")
                        .debug_selector(|| "flow-record-reading".into())
                        .px(px(theme::scaled(20.)))
                        .py(px(theme::scaled(12.)))
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child("Reading the step record…"),
                );
            }
            return Some(root.into_any_element());
        };

        let tabs = record_tabs(run, step, &selection, Some(data));
        let active = self
            .run_ui
            .record
            .record_tab
            .filter(|tab| tabs.iter().any(|item| item.tab == *tab))
            .unwrap_or_else(|| preferred_tab(run, step, &selection, data, &tabs));
        root = root.child(self.render_record_tabs(&tabs, active, cx));

        if state == StepState::Failed
            && active != RecordOutputTab::Overview
            && let Some(failure) = scoped_failure(run, step, selection.task)
        {
            root = root.child(
                div()
                    .id("flow-record-failure")
                    .debug_selector(|| "flow-record-failure".into())
                    .role(Role::Status)
                    .aria_label(format!("Failure: {failure}"))
                    .test_support()
                    .mx(px(theme::scaled(20.)))
                    .my(px(theme::scaled(8.)))
                    .rounded(px(6.))
                    .bg(theme::well())
                    .px(px(10.))
                    .py(px(8.))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child(failure),
            );
        }

        let outcome = outcome_line(run, step, selection.task, state);
        match active {
            RecordOutputTab::Doc => {
                if let Some(primary) = self.render_record_primary(step, Some(data), cx) {
                    root = root.child(primary);
                } else {
                    root = root
                        .child(self.render_record_what_happened(run, step, &selection, &outcome));
                }
            }
            RecordOutputTab::Report => {
                if let Some(report) = session_report_artifact(data) {
                    root = root.child(self.render_record_report(report, cx));
                } else {
                    root = root
                        .child(self.render_record_what_happened(run, step, &selection, &outcome));
                }
            }
            RecordOutputTab::Diff => {
                root = root.child(self.render_record_diff_tab(&selection, Some(data), window, cx));
            }
            RecordOutputTab::Artifacts => {
                root = root.child(self.render_record_artifacts_body(run, step, Some(data), cx));
            }
            RecordOutputTab::History => {
                root = root.child(self.render_record_history_body(run, step, &selection));
            }
            RecordOutputTab::Overview => {
                root =
                    root.child(self.render_record_what_happened(run, step, &selection, &outcome));
                if let Some(primary) = self.render_record_primary(step, Some(data), cx) {
                    root = root.child(primary);
                }
            }
            RecordOutputTab::GateOutput => {}
        }
        Some(root.into_any_element())
    }

    fn render_record_header(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
        state: StepState,
        data: Option<&RecordData>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_selector = format!("flow-selected-step-{}", step.id);
        let state_selector = format!("flow-selected-step-state-{}", step.id);
        let tone = state_color(state);
        let outcome = outcome_line(run, step, selection.task, state);
        let spoken = scoped_outcome(run, step, selection.task, state);

        let mut facts = div()
            .id("flow-selected-step-facts")
            .debug_selector(|| "flow-selected-step-facts".into())
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_shrink_0()
            .text_size(px(theme::font_micro()))
            .text_color(theme::text_muted());
        if let Some(revision) = run.graph.as_ref().map(|graph| graph.revision) {
            facts = facts.child(record_meta(
                "flow-record-revision",
                format!("pinned revision {revision}"),
                format!("revision {revision}"),
            ));
        }
        if let Some(budget) = run.attempt_budget {
            facts = facts.child(meta_dot()).child(record_meta(
                "flow-record-budget-chip",
                format!("Attempt budget {budget}"),
                format!("budget {budget}"),
            ));
        }
        if let Some(evidence) = evidence_for(run, &step.id, selection.task) {
            if evidence.kind == "question" {
                if let Some(waited) = evidence.waited_ms.filter(|waited| *waited > 0) {
                    let words = duration_ms_words(waited);
                    facts = facts.child(meta_dot()).child(record_meta(
                        "flow-record-waited",
                        format!("waited {words}"),
                        format!("waited {words}"),
                    ));
                }
            } else {
                let duration = duration_ms_words(evidence.duration_ms);
                facts = facts.child(meta_dot()).child(record_meta(
                    "flow-record-duration",
                    format!("duration {duration}"),
                    duration,
                ));
            }
        } else if !matches!(state, StepState::Idle | StepState::Skipped)
            && step.kind != Some(StepKind::Question)
        {
            facts = facts.child(meta_dot()).child(record_meta(
                "flow-record-duration",
                "duration not recorded".to_owned(),
                "duration not recorded".to_owned(),
            ));
        }

        let (rerun_enabled, rerun_reason, rerun_modal_eligibility) =
            match data.map(|data| &data.rerun_eligibility) {
                Some(Ok(RerunFromStepEligibility::Eligible { .. })) => (
                    true,
                    None,
                    data.and_then(|data| data.rerun_eligibility.clone().ok()),
                ),
                Some(Ok(RerunFromStepEligibility::Refused { reason })) => (
                    false,
                    Some(reason.clone()),
                    Some(RerunFromStepEligibility::Refused {
                        reason: reason.clone(),
                    }),
                ),
                Some(Err(error)) => (
                    false,
                    Some(format!(
                        "Could not check whether this step can be rerun: {error}"
                    )),
                    None,
                ),
                None => (
                    false,
                    Some("Checking whether this step can be rerun…".to_owned()),
                    None,
                ),
            };
        let rerun_key = run.key.clone();
        let rerun_step = step.id.clone();
        let activate = cx.listener(move |this, _: &(), window, cx| {
            if !rerun_enabled {
                return;
            }
            this.open_rerun_modal(
                rerun_key.clone(),
                rerun_step.clone(),
                rerun_modal_eligibility.clone(),
                window,
                cx,
            );
        });

        let mut header = div()
            .id("flow-selected-step-header")
            .debug_selector(|| "flow-selected-step-header".into())
            .flex()
            .flex_col()
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(10.)))
                    .w_full()
                    .min_h(px(theme::scaled(46.)))
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(6.)))
                    .bg(theme::surface())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .debug_selector(move || state_selector.clone())
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(theme::scaled(16.)))
                            .child(
                                if state == StepState::Running
                                    && !motion::reduced()
                                    && self.run_active(run)
                                {
                                    div()
                                        .id("flow-record-state-spinner")
                                        .debug_selector(|| "flow-record-state-spinner".into())
                                        .test_support()
                                        .child(motion::spinner(
                                            "flow-record-state-spin",
                                            "icons/icon-spinner.svg",
                                            px(theme::scaled(14.)),
                                            tone,
                                        ))
                                        .into_any_element()
                                } else {
                                    icon(state_icon(state), px(theme::icon_tiny()), tone)
                                        .into_any_element()
                                },
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(id_selector.clone()))
                            .debug_selector(move || id_selector.clone())
                            .flex_shrink_0()
                            .max_w(px(theme::scaled(320.)))
                            .truncate()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child(step.id.clone()),
                    )
                    .child(
                        div()
                            .id("flow-selected-step-outcome")
                            .debug_selector(|| "flow-selected-step-outcome".into())
                            .role(Role::Status)
                            .aria_label(format!("Selected step {}: {spoken}", step.id))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .debug_selector(|| "flow-selected-step-outcome-line".into())
                                    .truncate()
                                    .text_size(px(theme::font_sub()))
                                    .line_height(relative(1.45))
                                    .text_color(theme::text_dim())
                                    .child(outcome),
                            ),
                    )
                    .child(facts)
                    .children(rerun_reason.map(|reason| {
                        div()
                            .id("flow-selected-step-rerun-reason")
                            .debug_selector(|| "flow-selected-step-rerun-reason".into())
                            .role(Role::Status)
                            .aria_label(reason.clone())
                            .test_support()
                            .flex_shrink_0()
                            .text_size(px(theme::font_micro()))
                            .line_height(relative(1.45))
                            .text_color(theme::text_dim())
                            .child(short_rerun_reason(&reason))
                            .into_any_element()
                    }))
                    .child(
                        div()
                            .id("flow-selected-step-actions")
                            .debug_selector(|| "flow-selected-step-actions".into())
                            .flex_shrink_0()
                            .child(review_button_action(
                                "flow-selected-step-rerun",
                                "Rerun from this step…",
                                None,
                                rerun_enabled,
                                move |window, cx| {
                                    activate(&(), window, cx);
                                },
                            )),
                    ),
            );

        if step.per_task {
            let tasks: Vec<&TaskRow> = run.task_rows.iter().collect();
            if !tasks.is_empty() {
                let mut selector = div()
                    .id("flow-record-task-selector")
                    .debug_selector(|| "flow-record-task-selector".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(6.)))
                    .bg(theme::window_chrome())
                    .border_b_1()
                    .border_color(theme::hairline());
                for task in &tasks {
                    let selected = selection.task == Some(task.number);
                    let row_selector = format!("flow-record-task-{:02}", task.number);
                    let step_id = step.id.clone();
                    let number = task.number;
                    let task_state = scoped_state(run, step, Some(task.number));
                    let tab = div()
                        .id(SharedString::from(row_selector.clone()))
                        .debug_selector(move || row_selector.clone())
                        .a11y_tab(format!("Task {:02}: {}", task.number, task.title), selected)
                        .test_support()
                        .cursor_pointer()
                        .tab_index(0)
                        .focus_visible(|style| style.bg(theme::raised()))
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .gap(px(5.))
                        .h(px(theme::scaled(26.)))
                        .px(px(theme::scaled(8.)))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if selected {
                            theme::accent()
                        } else {
                            theme::hairline()
                        })
                        .when(selected, |tab| tab.bg(theme::raised()))
                        .hover(|style| style.bg(theme::raised()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_run_record_task(step_id.clone(), number, cx);
                        }))
                        .child(
                            div()
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_micro()))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if selected {
                                    theme::accent_ink()
                                } else {
                                    theme::text_muted()
                                })
                                .child(format!("{:02}", task.number)),
                        )
                        .child(icon(
                            state_icon(task_state),
                            px(theme::scaled(12.)),
                            state_color(task_state),
                        ))
                        .child(
                            div()
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::text_dim())
                                .child(task_lane_word(run, step, task.number, task_state)),
                        );
                    selector = selector.child(tab);
                }
                if let Some(number) = selection.task
                    && let Some(task) = run.task_rows.iter().find(|task| task.number == number)
                {
                    let title = format!("Task {number:02} · {}", task.title);
                    let intent = data
                        .and_then(|data| data.task.as_ref())
                        .and_then(|read| read.as_ref().ok())
                        .and_then(|read| read.intent.clone())
                        .or_else(|| task.intent.clone())
                        .filter(|intent| !intent.trim().is_empty());
                    let mut current = div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w(px(theme::scaled(140.)))
                        .flex_1()
                        .child(
                            div()
                                .id("flow-record-task-title")
                                .debug_selector(|| "flow-record-task-title".into())
                                .role(Role::Status)
                                .aria_label(title.clone())
                                .test_support()
                                .max_w(px(theme::scaled(320.)))
                                .truncate()
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text_dim())
                                .child(title),
                        );
                    if let Some(intent) = intent {
                        current = current.child(
                            div()
                                .id("flow-record-task-intent")
                                .debug_selector(|| "flow-record-task-intent".into())
                                .role(Role::Status)
                                .aria_label(intent.clone())
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .line_height(relative(1.45))
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text_muted())
                                .child(intent),
                        );
                    }
                    selector = selector.child(current);
                }
                header = header.child(selector);
            }
        }
        header.into_any_element()
    }

    fn render_record_what_happened(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
        outcome: &str,
    ) -> AnyElement {
        record_section("What happened", "flow-record-what-happened", true)
            .child(
                div()
                    .px(px(theme::scaled(20.)))
                    .pt(px(theme::scaled(2.)))
                    .pb(px(theme::scaled(10.)))
                    .child(self.record_what_happened_body(run, step, selection, outcome)),
            )
            .into_any_element()
    }

    /// The prose of a step: the outcome, the latest attempt, the repair and the
    /// selected current task. It is one band's body, and the gate band embeds
    /// the same content after its command and results.
    fn record_what_happened_body(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
        outcome: &str,
    ) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(theme::scaled(6.))).w_full();
        // The compact header carries `flow-selected-step-outcome` and the
        // spoken sentence; here only the plain outcome text is repeated inside
        // the fallback prose.
        body = body.child(
            div()
                .id("flow-record-what-happened-outcome")
                .debug_selector(|| "flow-record-what-happened-outcome".into())
                .text_size(px(theme::font_body()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(outcome.to_owned()),
        );
        if let Some(row) = latest_row(run, &step.id, selection.task) {
            let latest = log_row_label(row, selection.task);
            body = body.child(record_status(
                "flow-record-latest-attempt",
                format!("Latest attempt: {latest}"),
                latest,
            ));
        }
        if let Some(failure) = scoped_failure(run, step, selection.task) {
            body = body.child(
                div()
                    .id("flow-record-failure")
                    .debug_selector(|| "flow-record-failure".into())
                    .role(Role::Status)
                    .aria_label(format!("Repair: {failure}"))
                    .test_support()
                    .w_full()
                    .rounded(px(6.))
                    .bg(theme::well())
                    .px(px(10.))
                    .py(px(8.))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child(failure),
            );
        }
        let (current_step, current_task) = run.current_step_and_task();
        if current_step == step.id
            && current_task == selection.task
            && let Some(number) = current_task
            && let Some(task) = run.task_rows.iter().find(|task| task.number == number)
        {
            let label = format!("Current task: task {number:02} · {}", task.title);
            body = body.child(record_status(
                "flow-record-current-task",
                label.clone(),
                label,
            ));
        }
        body.into_any_element()
    }

    fn render_record_primary(
        &self,
        step: &StepView,
        data: Option<&RecordData>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let data = data?;
        if data.primary.is_empty() && data.primary_missing.is_empty() && data.folder_error.is_none()
        {
            return None;
        }
        let mut section = div()
            .debug_selector(|| "flow-record-primary".into())
            .flex()
            .flex_col()
            .w_full()
            .bg(theme::window_chrome())
            .border_b_1()
            .border_color(theme::hairline());
        if let Some(error) = &data.folder_error {
            section = section.child(
                div()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(10.)))
                    .child(status_text(
                        "flow-record-primary-error".to_owned(),
                        format!("Could not read the issue folder: {error}"),
                    )),
            );
        }
        for document in &data.primary {
            let key = document.key.clone();
            let block_selector = format!("flow-record-primary-{key}");
            let title_selector = format!("flow-record-primary-{key}-title");
            let body_selector = format!("flow-record-primary-{key}-body");
            let kicker = primary_kicker(step, &document.relative);
            let heading = format!(
                "{} · {}",
                kicker.to_uppercase(),
                document.relative.to_uppercase()
            );
            let mut block = div()
                .id(SharedString::from(block_selector.clone()))
                .debug_selector(move || block_selector.clone())
                .flex()
                .flex_col()
                .w_full()
                .min_w_0();
            let mut header = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .px(px(theme::scaled(20.)))
                .pt(px(theme::scaled(9.)))
                .pb(px(theme::scaled(7.)))
                .border_b_1()
                .border_color(theme::border_light());
            header = header.child(
                div()
                    .id(SharedString::from(title_selector.clone()))
                    .debug_selector(move || title_selector.clone())
                    .role(Role::Heading)
                    .aria_label(format!("Primary document {}", document.relative))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_muted())
                    .child(heading),
            );
            header = header.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child("markdown"),
            );
            block = block.child(header);
            let mut body_block = div()
                .flex()
                .flex_col()
                .gap(px(theme::scaled(6.)))
                .w_full()
                .min_w_0()
                .px(px(theme::scaled(20.)))
                .pt(px(theme::scaled(10.)))
                .pb(px(theme::scaled(14.)));
            if let Some(verdict) = &document.verdict {
                let verdict_selector = format!("flow-record-primary-{key}-verdict");
                let label = format!("Verdict: {verdict}");
                body_block = body_block.child(
                    div()
                        .id(SharedString::from(verdict_selector.clone()))
                        .debug_selector(move || verdict_selector.clone())
                        .role(Role::Status)
                        .aria_label(label.clone())
                        .test_support()
                        .flex_shrink_0()
                        .self_start()
                        .rounded_full()
                        .bg(theme::raised())
                        .px(px(8.))
                        .py(px(2.))
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_dim())
                        .child(label),
                );
            }
            let body = match self.record_editor(&document.path) {
                Some(editor) => {
                    crate::ui::document::render_flush_document(editor, theme::font_body(), cx)
                }
                None => div()
                    .whitespace_normal()
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text_dim())
                    .child(document.body.clone())
                    .into_any_element(),
            };
            body_block = body_block.child(
                div()
                    .id(SharedString::from(body_selector.clone()))
                    .debug_selector(move || body_selector.clone())
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .child(body),
            );
            block = block.child(body_block);
            section = section.child(block);
        }
        for missing in &data.primary_missing {
            let selector = format!("flow-record-primary-{}-missing", missing.key);
            let text = format!(
                "Declared artifact {} is not in this issue folder.",
                missing.relative
            );
            section = section.child(
                div()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(10.)))
                    .child(status_text(selector, text)),
            );
        }
        Some(section.into_any_element())
    }

    fn render_record_gate(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
        data: Option<&RecordData>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if step.kind != Some(StepKind::Gate) {
            return None;
        }
        let graph_step = run.graph.as_ref().and_then(|graph| graph.step(&step.id));
        let task_gates = data
            .and_then(|data| data.task.as_ref())
            .and_then(|read| read.as_ref().ok());
        let gate_view =
            task_gates.and_then(|read| read.gates.gates.iter().find(|gate| gate.name == step.id));
        let gate_note = task_gates.and_then(|read| read.gates.note.as_deref());
        let command = gate_view
            .map(|gate| gate.command.clone())
            .filter(|command| !command.trim().is_empty())
            .or_else(|| {
                graph_step
                    .and_then(|graph_step| graph_step.command.clone())
                    .filter(|command| !command.trim().is_empty())
            });
        let gate_state = scoped_state(run, step, selection.task);
        let gate_outcome = latest_row(run, &step.id, selection.task)
            .map(|row| row.outcome.clone())
            .unwrap_or_else(|| outcome_line(run, step, selection.task, gate_state));
        let result = if step.per_task {
            selection
                .task
                .map(|number| format!("Task {number:02} · {gate_outcome}"))
                .unwrap_or_else(|| gate_outcome.clone())
        } else {
            format!("{} · {gate_outcome}", step.id)
        };
        let mut section = div()
            .debug_selector(|| "flow-record-gate".into())
            .flex()
            .flex_col()
            .w_full()
            .bg(theme::window_chrome())
            .border_b_1()
            .border_color(theme::hairline())
            .px(px(theme::scaled(20.)))
            .pb(px(theme::scaled(10.)));
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .pt(px(theme::scaled(10.)))
            .pb(px(theme::scaled(6.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child("GATE COMMAND"),
            )
            .child(
                div()
                    .id("flow-record-gate-result")
                    .debug_selector(|| "flow-record-gate-result".into())
                    .role(Role::Status)
                    .aria_label(result.clone())
                    .test_support()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(state_color(step.state))
                    .child(result),
            )
            .children(exit_code_pill(run, step, selection.task));
        section = section.child(head);
        if let Some(command) = command {
            section = section.child(
                div()
                    .id("flow-record-gate-command")
                    .debug_selector(|| "flow-record-gate-command".into())
                    .role(Role::Status)
                    .aria_label(format!("Command: {command}"))
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .w_full()
                    .mb(px(theme::scaled(6.)))
                    .px(px(theme::scaled(10.)))
                    .py(px(theme::scaled(8.)))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::well())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_dim())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme::text_muted())
                            .child("$"),
                    )
                    .child(div().flex_1().min_w_0().child(command)),
            );
        }
        if let Some(failure) = scoped_failure(run, step, selection.task) {
            section = section.child(record_status(
                "flow-record-gate-failure",
                format!("Gate failure: {failure}"),
                failure,
            ));
        }
        if let Some(note) = gate_note {
            section = section.child(status_text(
                "flow-record-gate-note".to_owned(),
                note.to_owned(),
            ));
        }
        if let Some(evidence) = evidence_for(run, &step.id, selection.task) {
            let gate_log = data.and_then(|data| data.gate_log.as_ref());
            if let Some(output) = evidence.output.as_deref() {
                let heading = match evidence.exit_code {
                    Some(code) => format!("OUTPUT · last 20 lines · exit code {code}"),
                    None => "OUTPUT · last 20 lines".to_owned(),
                };
                let text = if output.trim().is_empty() {
                    "The gate printed nothing.".to_owned()
                } else {
                    output.to_owned()
                };
                section = section.child(
                    div()
                        .id("flow-record-gate-output")
                        .debug_selector(|| "flow-record-gate-output".into())
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_w_0()
                        .mb(px(theme::scaled(8.)))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::hairline())
                        .bg(theme::window_chrome())
                        .child(
                            div()
                                .id("flow-record-gate-output-heading")
                                .debug_selector(|| "flow-record-gate-output-heading".into())
                                .px(px(theme::scaled(10.)))
                                .pt(px(theme::scaled(8.)))
                                .pb(px(theme::scaled(4.)))
                                .text_size(px(theme::font_micro()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_muted())
                                .role(Role::Status)
                                .aria_label(heading.clone())
                                .test_support()
                                .child(heading),
                        )
                        .child(
                            div()
                                .id("flow-record-gate-output-text")
                                .debug_selector(|| "flow-record-gate-output-text".into())
                                .role(Role::Status)
                                .aria_label(format!("Gate output: {text}"))
                                .test_support()
                                .px(px(theme::scaled(10.)))
                                .pb(px(theme::scaled(8.)))
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_mono_meta()))
                                .line_height(relative(1.6))
                                .text_color(theme::text_dim())
                                .child(text),
                        ),
                );
            } else if evidence.outcome != "waiting" {
                section = section.child(status_text(
                    "flow-record-gate-no-output".to_owned(),
                    "No gate output was recorded for this attempt.".to_owned(),
                ));
            }
            if let Some(log) = gate_log {
                section = section.child(self.render_record_gate_log(run, log, cx));
            } else if evidence.outcome != "running"
                && evidence.full_log.is_none()
                && evidence.output.is_some()
            {
                section = section.child(status_text(
                    "flow-record-gate-no-full-log".to_owned(),
                    "Full gate log was not recorded for this attempt; showing the recorded last \
                     20 lines."
                        .to_owned(),
                ));
            }
        } else if !matches!(step.state, StepState::Idle | StepState::Skipped) {
            let message = if step.state == StepState::Running {
                "Gate output is recorded when this step finishes."
            } else {
                "No gate output was recorded for this run (step evidence was not saved before this \
                 change)."
            };
            section = section.child(status_text(
                "flow-record-gate-no-output".to_owned(),
                message.to_owned(),
            ));
        }
        Some(section.into_any_element())
    }

    /// The full gate log artifact: its path, its bound, Open/Hide and Copy.
    ///
    /// The text was read on the background executor with the record; opening
    /// expands it inline (the path key is the shared artifact expansion
    /// state), and copying puts the recorded log on the clipboard. Nothing
    /// here reads a file or invents a line.
    fn render_record_gate_log(
        &self,
        run: &Run,
        log: &GateLog,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.view_state.artifact_expanded(&run.key, &log.path);
        let lines = log
            .text
            .as_deref()
            .map(|text| text.lines().count())
            .unwrap_or(0);
        let heading = match lines {
            0 => format!("FULL LOG · {}", log.relative),
            count => format!("FULL LOG · {} · {} lines", log.relative, count),
        };
        let mut card = div()
            .id("flow-record-gate-full")
            .debug_selector(|| "flow-record-gate-full".into())
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .mb(px(theme::scaled(8.)))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::window_chrome())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(8.)))
                    .w_full()
                    .px(px(theme::scaled(10.)))
                    .pt(px(theme::scaled(8.)))
                    .pb(px(theme::scaled(4.)))
                    .child(
                        div()
                            .id("flow-record-gate-full-heading")
                            .debug_selector(|| "flow-record-gate-full-heading".into())
                            .role(Role::Status)
                            .aria_label(heading.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_micro()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child(heading),
                    )
                    .child({
                        let key = run.key.clone();
                        let path = log.path.clone();
                        let label = if expanded { "Hide log" } else { "Open log" };
                        div()
                            .id("flow-record-gate-open-log")
                            .debug_selector(|| "flow-record-gate-open-log".into())
                            .role(Role::Button)
                            .a11y_button(format!("{label}: {}", log.relative))
                            .test_support()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(|style| style.bg(theme::raised()))
                            .rounded(px(5.))
                            .px(px(theme::scaled(6.)))
                            .py(px(theme::scaled(2.)))
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::accent_ink())
                            .hover(|style| style.text_color(theme::text()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.view_state.toggle_artifact(&key, path.clone());
                                cx.notify();
                            }))
                            .child(label)
                    })
                    .child({
                        let text = log.text.clone();
                        let relative = log.relative.clone();
                        let enabled = text.is_some();
                        div()
                            .id("flow-record-gate-copy-log")
                            .debug_selector(|| "flow-record-gate-copy-log".into())
                            .role(Role::Button)
                            .a11y_button(format!("Copy full gate log {relative}"))
                            .test_support()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(|style| style.bg(theme::raised()))
                            .rounded(px(5.))
                            .px(px(theme::scaled(6.)))
                            .py(px(theme::scaled(2.)))
                            .text_size(px(theme::font_micro()))
                            .text_color(if enabled {
                                theme::accent_ink()
                            } else {
                                theme::text_muted()
                            })
                            .hover(|style| style.text_color(theme::text()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(text) = &text {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                    cx.notify();
                                }
                                let _ = this;
                            }))
                            .child("Copy log")
                    }),
            );
        if log.truncated {
            card = card.child(
                div()
                    .id("flow-record-gate-truncated")
                    .debug_selector(|| "flow-record-gate-truncated".into())
                    .role(Role::Status)
                    .aria_label("The gate output exceeded 2 MB; the full log keeps the last 2 MB.")
                    .test_support()
                    .px(px(theme::scaled(10.)))
                    .pb(px(theme::scaled(6.)))
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::WARN)
                    .child("The gate output exceeded 2 MB; the full log keeps the last 2 MB."),
            );
        }
        if let Some(note) = &log.note {
            card = card.child(status_text(
                "flow-record-gate-full-note".to_owned(),
                note.clone(),
            ));
        }
        if expanded && let Some(text) = &log.text {
            card = card.child(
                div()
                    .id("flow-record-gate-full-text")
                    .debug_selector(|| "flow-record-gate-full-text".into())
                    .role(Role::Status)
                    .aria_label(format!("Full gate log: {text}"))
                    .test_support()
                    .px(px(theme::scaled(10.)))
                    .pb(px(theme::scaled(8.)))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child(if text.trim().is_empty() {
                        "The gate log is empty.".to_owned()
                    } else {
                        text.clone()
                    }),
            );
        }
        card.into_any_element()
    }

    fn render_record_tabs(
        &self,
        tabs: &[RecordTabItem],
        active: RecordOutputTab,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bar = div()
            .id("flow-record-tabs")
            .debug_selector(|| "flow-record-tabs".into())
            .flex()
            .items_center()
            .gap(px(theme::scaled(14.)))
            .w_full()
            .h(px(theme::scaled(36.)))
            .px(px(theme::scaled(20.)))
            .bg(theme::window_chrome())
            .border_b_1()
            .border_color(theme::hairline());
        for item in tabs {
            let tab = item.tab;
            let selected = tab == active;
            let selector = item.selector;
            let label = item.label.clone();
            bar = bar.child(
                div()
                    .id(selector)
                    .debug_selector(move || selector.to_owned())
                    .a11y_tab(label.clone(), selected)
                    .test_support()
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .flex()
                    .items_center()
                    .h_full()
                    .border_b_1()
                    .border_color(if selected {
                        theme::accent()
                    } else {
                        theme::window_chrome()
                    })
                    .text_size(px(theme::font_sub()))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if selected {
                        theme::text()
                    } else {
                        theme::text_muted()
                    })
                    .hover(|style| style.text_color(theme::text()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_ui.record.record_tab = Some(tab);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            this.run_ui.record.record_tab = Some(tab);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(label),
            );
        }
        bar.into_any_element()
    }

    fn render_record_report(&self, report: &RecordArtifact, cx: &mut Context<Self>) -> AnyElement {
        let body = match self.record_editor(&report.path) {
            Some(editor) => {
                crate::ui::document::render_flush_document(editor, theme::font_body(), cx)
            }
            None => div()
                .whitespace_normal()
                .text_size(px(theme::font_body()))
                .text_color(theme::text_dim())
                .child(report.body.clone().unwrap_or_default())
                .into_any_element(),
        };
        let open_path = report.path.clone();
        let open_label = format!("Open {} in Documents", report.relative);
        div()
            .id("flow-record-report")
            .debug_selector(|| "flow-record-report".into())
            .flex()
            .flex_col()
            .w_full()
            .bg(theme::window_chrome())
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .w_full()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(8.)))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(icon(
                        "icons/icon-file.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child("Session report"),
                    )
                    .child(
                        div()
                            .id("flow-record-report-path")
                            .debug_selector(|| "flow-record-report-path".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(report.relative.clone()),
                    )
                    .child(
                        div()
                            .id("flow-record-report-open")
                            .debug_selector(|| "flow-record-report-open".into())
                            .role(Role::Button)
                            .a11y_button(open_label)
                            .test_support()
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(|style| style.bg(theme::raised()))
                            .flex_shrink_0()
                            .rounded(px(5.))
                            .px(px(6.))
                            .py(px(2.))
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::accent_ink())
                            .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_artifact(open_path.clone(), window, cx);
                            }))
                            .child("Open in Documents"),
                    ),
            )
            .child(
                div()
                    .id("flow-record-report-body")
                    .debug_selector(|| "flow-record-report-body".into())
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .px(px(theme::scaled(20.)))
                    .pt(px(theme::scaled(12.)))
                    .pb(px(theme::scaled(24.)))
                    .child(body),
            )
            .into_any_element()
    }

    fn render_record_diff_tab(
        &self,
        selection: &Selection,
        data: Option<&RecordData>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(task) = selection.task else {
            return status_text(
                "flow-record-changed-note".to_owned(),
                "Select a task to inspect its changed files.".to_owned(),
            );
        };
        let read = data
            .and_then(|data| data.task.as_ref())
            .and_then(|read| read.as_ref().ok());
        let Some(read) = read else {
            let mut note = div()
                .debug_selector(|| "flow-record-changed-files".into())
                .flex()
                .flex_col()
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(12.)))
                .bg(theme::surface());
            let text = match data.and_then(|data| data.task.as_ref()) {
                Some(Err(error)) => {
                    format!("Could not read task {task:02}'s changed files: {error}")
                }
                _ => "Reading the task's changed files…".to_owned(),
            };
            note = note.child(status_text("flow-record-changed-note".to_owned(), text));
            return note.into_any_element();
        };
        if read.diff.files.is_empty() {
            let note = read.diff.note.clone().unwrap_or_else(|| {
                "No changed files are recorded for this task's scope.".to_owned()
            });
            return div()
                .id("flow-record-changed-files")
                .debug_selector(|| "flow-record-changed-files".into())
                .flex()
                .flex_col()
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(12.)))
                .bg(theme::surface())
                .border_b_1()
                .border_color(theme::hairline())
                .child(status_text("flow-record-changed-note".to_owned(), note))
                .into_any_element();
        }

        let files = &read.diff.files;
        let chosen_path = self
            .run_ui
            .record
            .diff_file
            .as_ref()
            .filter(|path| files.iter().any(|file| &file.path == *path))
            .cloned()
            .or_else(|| {
                files
                    .iter()
                    .find(|file| !file.binary)
                    .or_else(|| files.first())
                    .map(|file| file.path.clone())
            });
        let Some(chosen) = files
            .iter()
            .find(|file| Some(&file.path) == chosen_path.as_ref())
            .or_else(|| files.first())
        else {
            return status_text(
                "flow-record-changed-note".to_owned(),
                "No changed files are recorded for this task's scope.".to_owned(),
            );
        };
        let chosen_key = artifact_key(&chosen.path);
        let chosen_path = chosen.path.clone();
        let open_changes = record_action(
            "flow-record-open-changes",
            "Changes",
            "Open in Changes",
            cx.listener(move |this, _, window, cx| {
                this.open_run_changes(task, None, window, cx);
            }),
        );
        let title = format!("Changed files · {}", count_word(files.len(), "file"));
        let mut section = record_section_action(&title, "flow-record-changed-files", open_changes);
        let provenance = format!("Task {task:02} · {} → {}", read.diff.branch, read.diff.base);
        section = section.child(
            div()
                .flex()
                .items_center()
                .w_full()
                .px(px(theme::scaled(20.)))
                .pb(px(theme::scaled(4.)))
                .child(record_status(
                    "flow-record-changed-provenance",
                    provenance.clone(),
                    provenance,
                )),
        );

        let mut chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .w_full()
            .px(px(theme::scaled(20.)))
            .py(px(theme::scaled(8.)));
        for file in files {
            let key = artifact_key(&file.path);
            let chip_selector = format!("flow-record-file-{key}");
            let meta_selector = format!("flow-record-file-{key}-meta");
            let is_selected = file.path == chosen.path;
            let toggle_path = file.path.clone();
            let mut chip = div()
                .id(SharedString::from(chip_selector.clone()))
                .debug_selector(move || chip_selector.clone())
                .a11y_toggle(format!("Changed file {}", file.path), is_selected)
                .test_support()
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|style| style.bg(theme::raised()))
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(theme::scaled(26.)))
                .max_w(px(theme::scaled(360.)))
                .px(px(theme::scaled(8.)))
                .rounded(px(6.))
                .border_1()
                .border_color(if is_selected {
                    theme::accent()
                } else {
                    theme::hairline()
                })
                .when(is_selected, |chip| chip.bg(theme::raised()))
                .hover(|style| style.bg(theme::raised()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_ui.record.diff_file = Some(toggle_path.clone());
                    this.run_ui.record.diff_scroll = DiffScrollHandles::default();
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(file.status.letter()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text())
                        .child(file.path.clone()),
                );
            let stats = div()
                .id(SharedString::from(meta_selector.clone()))
                .debug_selector(move || meta_selector.clone())
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()));
            chip = chip.child(if file.binary {
                stats.text_color(theme::text_muted()).child("binary")
            } else {
                stats
                    .child(
                        div()
                            .text_color(theme::ADD)
                            .child(format!("+{}", file.added)),
                    )
                    .child(
                        div()
                            .text_color(theme::DANGER)
                            .child(format!("−{}", file.removed)),
                    )
            });
            chips = chips.child(chip);
        }
        section = section.child(chips);

        let diff_mode = self.run_ui.record.diff_mode;
        let diff_wrap = self.run_ui.record.diff_wrap;
        let section_patch = task_read::patch_section(&read.diff.patch, &chosen.path);
        let hunk_count = section_patch
            .as_deref()
            .map(|patch| patch.lines().filter(|line| line.starts_with("@@")).count())
            .unwrap_or(0);
        let path_label = format!(
            "{} · {} (+{} −{})",
            chosen.path,
            count_word(hunk_count, "hunk"),
            chosen.added,
            chosen.removed
        );
        let open_file_selector = format!("flow-record-file-open-{chosen_key}");
        let open_file_path = chosen.path.clone();
        let open_file_label = format!("Open {} in Changes", chosen.path);
        section = section.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(6.)))
                .border_t_1()
                .border_color(theme::hairline())
                .bg(theme::well())
                .child(
                    div()
                        .id("flow-record-diff-path")
                        .debug_selector(|| "flow-record-diff-path".into())
                        .flex_1()
                        .min_w(px(theme::scaled(140.)))
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text())
                        .child(path_label),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("flow-record-diff-mode")
                                .debug_selector(|| "flow-record-diff-mode".into())
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .rounded(px(7.))
                                .bg(theme::surface())
                                .p(px(2.))
                                .child(self.record_diff_mode_segment(
                                    "Unified",
                                    diff_mode == DiffMode::Unified,
                                    DiffMode::Unified,
                                    "flow-record-diff-mode-unified",
                                    cx,
                                ))
                                .child(self.record_diff_mode_segment(
                                    "Split",
                                    diff_mode == DiffMode::Split,
                                    DiffMode::Split,
                                    "flow-record-diff-mode-split",
                                    cx,
                                )),
                        )
                        .child(
                            div()
                                .id("flow-record-diff-wrap")
                                .debug_selector(|| "flow-record-diff-wrap".into())
                                .a11y_toggle("Wrap long diff lines", diff_wrap)
                                .test_support()
                                .tab_index(0)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .h(px(theme::scaled(26.)))
                                .px(px(8.))
                                .rounded(px(5.))
                                .text_size(px(theme::font_row_meta()))
                                .font_weight(FontWeight::MEDIUM)
                                .focus_visible(|style| {
                                    style.bg(theme::raised()).text_color(theme::text())
                                })
                                .when(diff_wrap, |button| {
                                    button.bg(theme::raised()).text_color(theme::text())
                                })
                                .when(!diff_wrap, |button| {
                                    button
                                        .text_color(theme::text_dim())
                                        .hover(|style| style.bg(theme::raised()))
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_ui.record.diff_wrap = !this.run_ui.record.diff_wrap;
                                    this.run_ui.record.diff_scroll = DiffScrollHandles::default();
                                    cx.notify();
                                }))
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                    if matches!(
                                        event.keystroke.key.as_str(),
                                        "enter" | "space" | " "
                                    ) {
                                        this.run_ui.record.diff_wrap =
                                            !this.run_ui.record.diff_wrap;
                                        this.run_ui.record.diff_scroll =
                                            DiffScrollHandles::default();
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                }))
                                .child(if diff_wrap { "Wrap on" } else { "Wrap" }),
                        )
                        .child(
                            div()
                                .id(SharedString::from(open_file_selector.clone()))
                                .debug_selector(move || open_file_selector.clone())
                                .role(Role::Button)
                                .a11y_button(open_file_label)
                                .test_support()
                                .cursor_pointer()
                                .tab_index(0)
                                .focus_visible(|style| style.bg(theme::raised()))
                                .flex_shrink_0()
                                .rounded(px(5.))
                                .px(px(6.))
                                .py(px(2.))
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::accent_ink())
                                .hover(|style| style.text_color(theme::text()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_run_changes(
                                        task,
                                        Some(open_file_path.clone()),
                                        window,
                                        cx,
                                    );
                                }))
                                .child("Open file in Changes"),
                        ),
                ),
        );

        let body_selector = format!("flow-record-file-{chosen_key}-body");
        let note_selector = format!("flow-record-file-{chosen_key}-note");
        let body_wrap = div()
            .id(SharedString::from(body_selector.clone()))
            .debug_selector(move || body_selector.clone())
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .bg(theme::well())
            .border_t_1()
            .border_color(theme::hairline());

        let note_wrap = |text: String| {
            div()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(10.)))
                .child(status_text(note_selector.clone(), text))
        };
        if chosen.binary {
            section = section.child(body_wrap.child(note_wrap(format!(
                "Binary file — no line diff is recorded for {}.",
                chosen.path
            ))));
        } else {
            match section_patch {
                Some(section_patch) if hunk_count > 0 => {
                    let menu_surface = div()
                        .id("flow-record-diff-menu")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(render_diff_with_scroll(
                            &section_patch,
                            Some(chosen_path.as_str()),
                            DiffOptions {
                                mode: diff_mode,
                                wrap: diff_wrap,
                                search: None,
                            },
                            &self.run_ui.record.diff_scroll,
                            theme::font_mono_meta(),
                            window,
                            cx,
                        ));
                    let menu_surface = if let Some(focus) = text_menu::focus(cx) {
                        menu_surface
                            .context_menu(text_menu::menu(focus, Some("Ctrl C".into())))
                            .into_any_element()
                    } else {
                        menu_surface.into_any_element()
                    };
                    let bars = (!diff_wrap)
                        .then(|| record_diff_scrollbars(&self.run_ui.record.diff_scroll));
                    let viewport_h =
                        (f32::from(window.viewport_size().height) - 340.).clamp(280., 680.);
                    section = section.child(
                        body_wrap
                            .px(px(theme::scaled(20.)))
                            .py(px(theme::scaled(10.)))
                            .child(
                                div()
                                    .id("flow-record-diff-patch")
                                    .debug_selector(|| "flow-record-diff-patch".into())
                                    .flex()
                                    .flex_col()
                                    .w_full()
                                    .h(px(viewport_h))
                                    .overflow_hidden()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme::hairline())
                                    .child(menu_surface)
                                    .children(bars),
                            ),
                    );
                }
                Some(_) => {
                    section = section.child(
                        body_wrap.child(note_wrap(format!("{} changes no line.", chosen.path))),
                    );
                }
                None => {
                    section = section.child(body_wrap.child(note_wrap(format!(
                        "No unified diff was recorded for {}.",
                        chosen.path
                    ))));
                }
            }
        }
        section.into_any_element()
    }

    fn record_diff_mode_segment(
        &self,
        label: &'static str,
        selected: bool,
        mode: DiffMode,
        selector: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(selector)
            .debug_selector(move || selector.to_owned())
            .a11y_toggle(label, selected)
            .test_support()
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .items_center()
            .h(px(theme::scaled(24.)))
            .px(px(8.))
            .rounded(px(5.))
            .text_size(px(theme::font_row_meta()))
            .font_weight(FontWeight::MEDIUM)
            .focus_visible(|style| style.bg(theme::raised()).text_color(theme::text()))
            .when(selected, |segment| {
                segment.bg(theme::raised()).text_color(theme::text())
            })
            .when(!selected, |segment| {
                segment
                    .text_color(theme::text_dim())
                    .hover(|style| style.text_color(theme::text()))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.run_ui.record.diff_mode = mode;
                this.run_ui.record.diff_scroll = DiffScrollHandles::default();
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let target = match event.keystroke.key.as_str() {
                    "enter" | "space" | " " => Some(mode),
                    "left" => Some(DiffMode::Unified),
                    "right" => Some(DiffMode::Split),
                    _ => None,
                };
                if let Some(target) = target {
                    this.run_ui.record.diff_mode = target;
                    this.run_ui.record.diff_scroll = DiffScrollHandles::default();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(label)
            .into_any_element()
    }

    fn render_record_artifacts_body(
        &self,
        run: &Run,
        step: &StepView,
        data: Option<&RecordData>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = div()
            .id("flow-record-artifacts-tab")
            .debug_selector(|| "flow-record-artifacts-tab".into())
            .flex()
            .flex_col()
            .w_full();
        let mut any = false;
        if let Some(run_artifacts) = self.render_record_run_artifacts(run, step, data, cx) {
            body = body.child(run_artifacts);
            any = true;
        }
        if let Some(artifacts) = self.render_record_artifacts(run, data, cx) {
            body = body.child(artifacts);
            any = true;
        }
        if let Some(data) = data.filter(|data| !data.primary_missing.is_empty()) {
            let mut missing_list = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(10.)));
            for missing in &data.primary_missing {
                missing_list = missing_list.child(status_text(
                    format!("flow-record-artifacts-missing-{}", missing.key),
                    format!(
                        "Declared artifact {} is not in this issue folder.",
                        missing.relative
                    ),
                ));
            }
            body = body.child(missing_list);
            any = true;
        }
        if !any {
            body = body.child(
                div()
                    .id("flow-record-artifacts-empty")
                    .debug_selector(|| "flow-record-artifacts-empty".into())
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(14.)))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("No additional artifact files recorded for this step."),
            );
        }
        body.into_any_element()
    }

    fn render_record_history_body(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
    ) -> AnyElement {
        let attempts = self.render_record_attempts(run, step, selection);
        let log = self.render_record_log(run, step, selection);
        let mut body = div()
            .id("flow-record-history")
            .debug_selector(|| "flow-record-history".into())
            .flex()
            .flex_col()
            .w_full();
        let any = attempts.is_some() || log.is_some();
        if let Some(attempts) = attempts {
            body = body.child(attempts);
        }
        if let Some(log) = log {
            body = body.child(log);
        }
        if !any {
            body = body.child(
                div()
                    .id("flow-record-history-empty")
                    .debug_selector(|| "flow-record-history-empty".into())
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(14.)))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("No attempts or log rows recorded for this scope."),
            );
        }
        body.into_any_element()
    }

    /// The selected task's `.scratch/` bookkeeping paths, in their own
    /// collapsed section: run bookkeeping is the run's, never the task's work.
    fn render_record_run_artifacts(
        &self,
        run: &Run,
        step: &StepView,
        data: Option<&RecordData>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if step.kind == Some(StepKind::Gate) || !step.per_task {
            return None;
        }
        let data = data?;
        if data.run_artifacts.is_empty() {
            return None;
        }
        let title = format!(
            "Run artifacts · {}",
            count_word(data.run_artifacts.len(), "item")
        );
        let mut section = record_section_text(title, "flow-record-run-artifacts", true);
        for artifact in &data.run_artifacts {
            let key = artifact.key.clone();
            let expanded = self.view_state.artifact_expanded(&run.key, &artifact.path);
            let row_selector = format!("flow-record-run-artifact-{}", artifact.key);
            let body_selector = format!("flow-record-run-artifact-body-{key}");
            let toggle_path = artifact.path.clone();
            let toggle_key = run.key.clone();
            let row = div()
                .id(SharedString::from(row_selector.clone()))
                .debug_selector(move || row_selector.clone())
                .a11y_toggle(format!("Run artifact {}", artifact.relative), expanded)
                .aria_description(artifact.label.clone())
                .test_support()
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .min_h(px(theme::scaled(32.)))
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(6.)))
                .when(expanded, |row| row.bg(theme::raised()))
                .border_t_1()
                .border_color(theme::border_light())
                .hover(|style| style.bg(theme::raised()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.view_state
                        .toggle_artifact(&toggle_key, toggle_path.clone());
                    cx.notify();
                }))
                .child(icon(
                    "icons/icon-file.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_dim())
                        .child(artifact.relative.clone()),
                )
                .child(icon(
                    if expanded {
                        "icons/icon-chevron-down.svg"
                    } else {
                        "icons/icon-chevron-right.svg"
                    },
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ));
            section = section.child(row);
            if expanded {
                let body = div()
                    .id(SharedString::from(body_selector.clone()))
                    .debug_selector(move || body_selector.clone())
                    .flex()
                    .flex_col()
                    .gap(px(theme::scaled(6.)))
                    .w_full()
                    .min_w_0()
                    .bg(theme::well())
                    .border_t_1()
                    .border_color(theme::border_light())
                    .px(px(theme::scaled(20.)))
                    .pt(px(theme::scaled(10.)))
                    .pb(px(theme::scaled(14.)))
                    .when_some(artifact.body.as_ref(), |body, text| {
                        let rendered = match self.record_editor(&artifact.path) {
                            Some(editor) => crate::ui::document::render_flush_document(
                                editor,
                                theme::font_sub(),
                                cx,
                            ),
                            None => div()
                                .whitespace_normal()
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text_dim())
                                .child(text.clone())
                                .into_any_element(),
                        };
                        let markdown_selector = format!("flow-record-run-artifact-markdown-{key}");
                        body.child(
                            div()
                                .id(SharedString::from(markdown_selector.clone()))
                                .debug_selector(move || markdown_selector.clone())
                                .w_full()
                                .min_w_0()
                                .child(rendered),
                        )
                    })
                    .when_some(artifact.note.as_ref(), |body, note| {
                        body.child(status_text(
                            format!("flow-record-run-artifact-note-{key}"),
                            note.clone(),
                        ))
                    });
                section = section.child(body);
            }
        }
        Some(section.into_any_element())
    }

    fn render_record_artifacts(
        &self,
        run: &Run,
        data: Option<&RecordData>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let data = data?;
        if data.artifacts.is_empty() && data.folder_error.is_none() {
            return None;
        }
        let title = format!("Artifacts · {}", count_word(data.artifacts.len(), "item"));
        let mut section = record_section_text(title, "flow-record-artifacts", true);
        if let Some(error) = &data.folder_error {
            section = section.child(
                div()
                    .px(px(theme::scaled(20.)))
                    .pb(px(theme::scaled(10.)))
                    .child(status_text(
                        "flow-record-artifacts-error".to_owned(),
                        format!("Could not read the issue folder: {error}"),
                    )),
            );
        }
        for artifact in &data.artifacts {
            let key = artifact.key.clone();
            let expanded = self.view_state.artifact_expanded(&run.key, &artifact.path);
            let row_selector = format!("flow-record-artifact-{key}");
            let body_selector = format!("flow-record-artifact-body-{key}");
            let markdown_selector = format!("flow-record-artifact-markdown-{key}");
            let toggle_path = artifact.path.clone();
            let toggle_key = run.key.clone();
            let row = div()
                .id(SharedString::from(row_selector.clone()))
                .debug_selector(move || row_selector.clone())
                .a11y_toggle(format!("Artifact {}", artifact.relative), expanded)
                .aria_description(format!("{} · {}", artifact.label, artifact.description))
                .test_support()
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .min_h(px(theme::scaled(32.)))
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(6.)))
                .when(expanded, |row| row.bg(theme::raised()))
                .border_t_1()
                .border_color(theme::border_light())
                .hover(|style| style.bg(theme::raised()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.view_state
                        .toggle_artifact(&toggle_key, toggle_path.clone());
                    cx.notify();
                }))
                .child(icon(
                    "icons/icon-file.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::text_dim())
                                .child(artifact.relative.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .max_w(px(theme::scaled(170.)))
                                .truncate()
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::text_muted())
                                .child(artifact.description.clone()),
                        ),
                )
                .child(icon(
                    if expanded {
                        "icons/icon-chevron-down.svg"
                    } else {
                        "icons/icon-chevron-right.svg"
                    },
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ));
            section = section.child(row);
            if expanded {
                let mut body = div()
                    .id(SharedString::from(body_selector.clone()))
                    .debug_selector(move || body_selector.clone())
                    .flex()
                    .flex_col()
                    .gap(px(theme::scaled(6.)))
                    .w_full()
                    .min_w_0()
                    .bg(theme::well())
                    .border_t_1()
                    .border_color(theme::border_light())
                    .px(px(theme::scaled(20.)))
                    .pt(px(theme::scaled(10.)))
                    .pb(px(theme::scaled(14.)));
                if let Some(text) = &artifact.body {
                    let rendered = match self.record_editor(&artifact.path) {
                        Some(editor) => crate::ui::document::render_flush_document(
                            editor,
                            theme::font_sub(),
                            cx,
                        ),
                        None => div()
                            .whitespace_normal()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child(text.clone())
                            .into_any_element(),
                    };
                    body = body.child(
                        div()
                            .id(SharedString::from(markdown_selector.clone()))
                            .debug_selector(move || markdown_selector.clone())
                            .w_full()
                            .min_w_0()
                            .child(rendered),
                    );
                    let open_selector = format!("flow-record-artifact-open-{key}");
                    let open_path = artifact.path.clone();
                    body = body.child(
                        div().flex().justify_end().w_full().child(
                            div()
                                .id(SharedString::from(open_selector.clone()))
                                .debug_selector(move || open_selector.clone())
                                .role(Role::Button)
                                .a11y_button(format!("Open {} in Documents", artifact.relative))
                                .test_support()
                                .cursor_pointer()
                                .tab_index(0)
                                .focus_visible(|style| style.bg(theme::raised()))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .rounded(px(6.))
                                .px(px(5.))
                                .py(px(2.))
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::accent_ink())
                                .hover(|style| style.text_color(theme::text()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_artifact(open_path.clone(), window, cx);
                                }))
                                .child(icon(
                                    "icons/icon-file.svg",
                                    px(theme::icon_tiny()),
                                    theme::accent_ink(),
                                ))
                                .child("Open in Documents"),
                        ),
                    );
                } else if let Some(note) = &artifact.note {
                    body = body.child(status_text(
                        format!("flow-record-artifact-note-{key}"),
                        note.clone(),
                    ));
                }
                section = section.child(body);
            }
        }
        Some(section.into_any_element())
    }

    fn render_record_attempts(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
    ) -> Option<AnyElement> {
        let mut entries: BTreeMap<u32, AttemptEntry<'_>> = BTreeMap::new();
        for row in run.rows.iter().filter(|row| {
            row.step == step.id
                && row_task_matches(&row.task, selection.task)
                && store::is_attempt_row(row)
        }) {
            let Ok(number) = row.attempt.trim().parse::<u32>() else {
                continue;
            };
            let entry = entries.entry(number).or_default();
            entry.row = Some(row);
            let group = store::LogGroup {
                step: step.id.clone(),
                task: row.task.clone(),
                rows: Vec::new(),
            };
            if let Some(repair) = attempt_repair(run, &group, row) {
                entry.repair = Some(repair);
            }
        }
        for repair in run.repairs.iter().filter(|repair| {
            repair.step == step.id && task_field_matches(repair.task.as_deref(), selection.task)
        }) {
            let Ok(number) = repair.attempt.trim().parse::<u32>() else {
                continue;
            };
            let entry = entries.entry(number).or_default();
            if entry.repair.is_none() {
                entry.repair = Some(repair);
            }
        }
        if entries.is_empty() {
            return None;
        }
        let title = format!("Attempts · {}", count_word(entries.len(), "attempt"));
        let mut section = record_section_text(title, "flow-record-attempts", true);
        if let Some(budget) = run.attempt_budget {
            let label = format!("Attempt budget: {budget}");
            section = section.child(
                div()
                    .px(px(theme::scaled(20.)))
                    .pb(px(theme::scaled(4.)))
                    .child(record_status("flow-record-budget", label.clone(), label)),
            );
        }
        for (index, (attempt, entry)) in entries.into_iter().enumerate() {
            let row = entry.row;
            let repair = entry.repair;
            let outcome = row
                .map(|row| row.outcome.clone())
                .or_else(|| repair.map(|repair| repair.outcome.clone()))
                .unwrap_or_else(|| "attempted".to_owned());
            let at = row
                .map(|row| row.at.clone())
                .or_else(|| repair.map(|repair| repair.at.clone()))
                .unwrap_or_default();
            let attempt_word = match run.attempt_budget {
                Some(budget) => format!("{attempt} of {budget}"),
                None => attempt.to_string(),
            };
            let mut label = format!("Attempt {attempt_word} · {outcome}");
            if !at.trim().is_empty() {
                label.push_str(&format!(" · {at}"));
            }
            if let Some(row) = row {
                let row_task = row.task.trim().parse::<u32>().ok();
                let duration = attempt_duration(run, &step.id, row_task, &row.attempt);
                if duration != "—" {
                    label.push_str(&format!(" · {duration}"));
                }
            }
            let row_selector = format!("flow-record-attempt-{index}");
            let mut block = div()
                .id(SharedString::from(row_selector.clone()))
                .debug_selector(move || row_selector.clone())
                .role(Role::Status)
                .aria_label(label.clone())
                .test_support()
                .flex()
                .flex_col()
                .gap(px(2.))
                .w_full()
                .px(px(theme::scaled(20.)))
                .py(px(theme::scaled(6.)))
                .border_t_1()
                .border_color(theme::border_light())
                .child(
                    div()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_dim())
                        .child(label),
                );
            if let Some(repair) = repair
                && !repair.summary.trim().is_empty()
            {
                let summary = repair.summary.trim().to_owned();
                let summary_selector = format!("flow-record-attempt-{index}-summary");
                block = block.child(
                    div()
                        .id(SharedString::from(summary_selector.clone()))
                        .debug_selector(move || summary_selector.clone())
                        .role(Role::Status)
                        .aria_label(summary.clone())
                        .test_support()
                        .text_size(px(theme::font_meta()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_muted())
                        .child(summary),
                );
            }
            section = section.child(block);
        }
        Some(section.into_any_element())
    }

    fn render_record_log(
        &self,
        run: &Run,
        step: &StepView,
        selection: &Selection,
    ) -> Option<AnyElement> {
        let rows: Vec<&RunRow> = run
            .rows
            .iter()
            .filter(|row| row.step == step.id && row_task_matches(&row.task, selection.task))
            .collect();
        let live: Vec<&String> = self
            .host_snapshot
            .run(&run.dir)
            .map(|host| {
                host.log
                    .iter()
                    .filter(|line| {
                        live_line_in_scope(line, &step.id, selection.task, selection.per_task)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if rows.is_empty() && live.is_empty() {
            return None;
        }
        let mut section = record_section("Log", "flow-record-log", true);
        let mut lines = div()
            .flex()
            .flex_col()
            .w_full()
            .border_t_1()
            .border_color(theme::border_light());
        for (index, row) in rows.iter().enumerate() {
            let label = log_row_label(row, selection.task);
            let selector = format!("flow-record-log-row-{index}");
            lines = lines.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .role(Role::Status)
                    .aria_label(label.clone())
                    .test_support()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(2.)))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child(label),
            );
        }
        for (index, line) in live.iter().enumerate() {
            let selector = format!("flow-record-log-live-{index}");
            lines = lines.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .role(Role::Status)
                    .aria_label((*line).clone())
                    .test_support()
                    .px(px(theme::scaled(20.)))
                    .py(px(theme::scaled(2.)))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .line_height(relative(1.6))
                    .text_color(theme::text_dim())
                    .child((*line).clone()),
            );
        }
        section = section.child(lines);
        Some(section.into_any_element())
    }

    fn record_editor(
        &self,
        path: &Path,
    ) -> Option<&gpui::Entity<warpui_kit_markdown::LiveEditorState>> {
        self.run_ui
            .record
            .slots
            .get(path)
            .and_then(|slot| slot.as_ref())
            .map(DocSlot::editor)
    }
}

// ---- pure projections ------------------------------------------------------

/// The selected step/task: the stored step (or current/first) and, for a
/// per-task step, the step's stored task (or run/current/first task).
fn selected_record(run: &Run, state: &ViewState) -> Option<Selection> {
    let (current_step, current_task) = run.current_step_and_task();
    let step_id = state.resolve_step(
        &run.key,
        run.steps.iter().map(|step| step.id.as_str()),
        Some(current_step.as_str()),
    )?;
    let step = run.steps.iter().find(|step| step.id == step_id)?;
    let task = if step.per_task {
        let current = (current_step == step.id).then_some(current_task).flatten();
        state.resolve_step_task(
            &run.key,
            &step.id,
            run.task_rows.iter().map(|task| task.number),
            current,
        )
    } else {
        None
    };
    Some(Selection {
        step: step.id.clone(),
        task,
        per_task: step.per_task,
    })
}

fn task_field_matches(field: Option<&str>, task: Option<u32>) -> bool {
    match task {
        Some(number) => field.and_then(|value| value.trim().parse::<u32>().ok()) == Some(number),
        None => field.is_none(),
    }
}

fn row_task_matches(cell: &str, task: Option<u32>) -> bool {
    match task {
        Some(number) => cell.trim().parse::<u32>().ok() == Some(number),
        None => cell.trim().parse::<u32>().is_err(),
    }
}

fn scoped_state(run: &Run, step: &StepView, task: Option<u32>) -> StepState {
    if step.per_task
        && let Some(number) = task
    {
        if let Some(lane) = step.lanes.iter().find(|lane| lane.number == number) {
            return lane.state;
        }
        if let Some(row) = latest_row(run, &step.id, task) {
            return outcome_state(&row.outcome);
        }
        return StepState::Idle;
    }
    step.state
}

fn latest_row<'a>(run: &'a Run, step_id: &str, task: Option<u32>) -> Option<&'a RunRow> {
    run.rows
        .iter()
        .rev()
        .find(|row| row.step == step_id && row_task_matches(&row.task, task))
}

fn scoped_outcome(run: &Run, step: &StepView, task: Option<u32>, state: StepState) -> String {
    let latest = latest_row(run, &step.id, task).map(|row| row.outcome.as_str());
    run_rail::outcome_text(run, step, state, latest)
}

/// The outcome sentence the header and "What happened" both show.
///
/// A running step's state tile is `motion::spinner`, so the bare `running`
/// word would say the same thing twice: the header names the task lanes in
/// flight instead (a per-task step), while a gate's "running the gate" or a
/// merge's own sentence still says something the spinner cannot. Reduced
/// motion leaves a still glyph, so there the word stays.
fn outcome_line(run: &Run, step: &StepView, task: Option<u32>, state: StepState) -> String {
    let outcome = scoped_outcome(run, step, task, state);
    if state == StepState::Running && outcome == "running" && !motion::reduced() {
        run_rail::running_lane_label(step).unwrap_or(outcome)
    } else {
        outcome
    }
}

/// The per-task tab's state word; the real engine has no `pending`, so an
/// unstarted lane reads `not run yet` like the rail does.
pub(crate) fn task_tab_word(state: StepState) -> &'static str {
    match state {
        StepState::Done => "done",
        StepState::Running => "running",
        StepState::Waiting => "waiting",
        StepState::Failed => "failed",
        StepState::Idle => "not run yet",
        StepState::Skipped => "skipped",
        StepState::Held => "held",
    }
}

/// The state word on a per-task chip: gate lanes read their recorded gate
/// outcome (`passed`/`failed`) rather than the engine's generic `done`.
fn task_lane_word(run: &Run, step: &StepView, task: u32, state: StepState) -> &'static str {
    if step.kind == Some(StepKind::Gate) {
        if let Some(evidence) = evidence_for(run, &step.id, Some(task)) {
            match evidence.outcome.as_str() {
                "passed" => return "passed",
                "failed" | "gate-failed" => return "failed",
                "running" => return "running",
                _ => {}
            }
        }
        if let Some(row) = latest_row(run, &step.id, Some(task)) {
            match row.outcome.as_str() {
                "passed" => return "passed",
                "failed" | "gate-failed" => return "failed",
                _ => {}
            }
        }
    }
    task_tab_word(state)
}

fn exit_code_pill(run: &Run, step: &StepView, task: Option<u32>) -> Option<AnyElement> {
    let code = evidence_for(run, &step.id, task).and_then(|evidence| evidence.exit_code)?;
    let passed = code == 0;
    let label = format!("exit {code}");
    Some(
        div()
            .id("flow-record-gate-exit")
            .debug_selector(|| "flow-record-gate-exit".into())
            .role(Role::Status)
            .aria_label(label.clone())
            .test_support()
            .flex_shrink_0()
            .rounded_full()
            .bg(if passed {
                theme::ok_bg()
            } else {
                theme::danger_bg()
            })
            .px(px(8.))
            .py(px(1.))
            .text_size(px(theme::font_micro()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if passed { theme::ADD } else { theme::DANGER })
            .child(label)
            .into_any_element(),
    )
}

fn session_report_artifact(data: &RecordData) -> Option<&RecordArtifact> {
    data.artifacts
        .iter()
        .find(|artifact| artifact.is_session && artifact.body.is_some())
}

fn record_diff_files(data: Option<&RecordData>) -> &[warp_flow_core::diff::FileChange] {
    data.and_then(|data| data.task.as_ref())
        .and_then(|read| read.as_ref().ok())
        .map(|read| read.diff.files.as_slice())
        .unwrap_or(&[])
}

fn record_tabs(
    _run: &Run,
    step: &StepView,
    selection: &Selection,
    data: Option<&RecordData>,
) -> Vec<RecordTabItem> {
    if step.kind == Some(StepKind::Gate) {
        let mut tabs = vec![
            RecordTabItem {
                tab: RecordOutputTab::GateOutput,
                selector: "flow-record-tab-output",
                label: "Output".to_owned(),
            },
            RecordTabItem {
                tab: RecordOutputTab::History,
                selector: "flow-record-tab-history",
                label: "History".to_owned(),
            },
        ];
        if data.is_some_and(|data| {
            !data.artifacts.is_empty()
                || !data.run_artifacts.is_empty()
                || !data.primary_missing.is_empty()
        }) {
            tabs.push(RecordTabItem {
                tab: RecordOutputTab::Artifacts,
                selector: "flow-record-tab-artifacts",
                label: "Artifacts".to_owned(),
            });
        }
        return tabs;
    }

    let has_primary_doc = data.is_some_and(|data| !data.primary.is_empty());
    let has_primary_slot = data.is_some_and(|data| {
        !data.primary.is_empty() || !data.primary_missing.is_empty() || data.folder_error.is_some()
    });
    let has_report = data.and_then(session_report_artifact).is_some();
    let file_count = record_diff_files(data).len();
    let mut tabs = Vec::new();
    if has_primary_slot {
        let label = data
            .and_then(|data| data.primary.first())
            .map(|document| primary_kicker(step, &document.relative))
            .unwrap_or("Document");
        tabs.push(RecordTabItem {
            tab: RecordOutputTab::Doc,
            selector: "flow-record-tab-doc",
            label: label.to_owned(),
        });
    }
    if has_report {
        tabs.push(RecordTabItem {
            tab: RecordOutputTab::Report,
            selector: "flow-record-tab-report",
            label: "Agent report".to_owned(),
        });
    }
    if step.per_task && selection.task.is_some() {
        tabs.push(RecordTabItem {
            tab: RecordOutputTab::Diff,
            selector: "flow-record-tab-diff",
            label: format!("Diff · {file_count}"),
        });
    }
    if !has_primary_doc && !has_report && file_count == 0 {
        tabs.push(RecordTabItem {
            tab: RecordOutputTab::Overview,
            selector: "flow-record-tab-overview",
            label: "Status".to_owned(),
        });
    }
    tabs.push(RecordTabItem {
        tab: RecordOutputTab::Artifacts,
        selector: "flow-record-tab-artifacts",
        label: "Artifacts".to_owned(),
    });
    tabs.push(RecordTabItem {
        tab: RecordOutputTab::History,
        selector: "flow-record-tab-history",
        label: "History".to_owned(),
    });
    tabs
}

fn preferred_tab(
    run: &Run,
    step: &StepView,
    selection: &Selection,
    data: &RecordData,
    tabs: &[RecordTabItem],
) -> RecordOutputTab {
    let has = |tab: RecordOutputTab| tabs.iter().any(|item| item.tab == tab);
    let has_primary_doc = !data.primary.is_empty();
    let has_report = session_report_artifact(data).is_some();
    let files = record_diff_files(Some(data));
    if scoped_state(run, step, selection.task) == StepState::Failed {
        if has_report && has(RecordOutputTab::Report) {
            return RecordOutputTab::Report;
        }
        if has_primary_doc && has(RecordOutputTab::Doc) {
            return RecordOutputTab::Doc;
        }
        if has(RecordOutputTab::Overview) {
            return RecordOutputTab::Overview;
        }
        if has(RecordOutputTab::History) {
            return RecordOutputTab::History;
        }
    }
    if has_primary_doc && has(RecordOutputTab::Doc) {
        return RecordOutputTab::Doc;
    }
    if has_report && has(RecordOutputTab::Report) {
        return RecordOutputTab::Report;
    }
    // A live step with no document or session report yet shows its running
    // output directly instead of resting on a static Status paragraph.
    if scoped_state(run, step, selection.task) == StepState::Running
        && !has_primary_doc
        && data.primary_missing.is_empty()
        && data.folder_error.is_none()
        && !has_report
        && has(RecordOutputTab::History)
    {
        return RecordOutputTab::History;
    }
    if step.per_task && selection.task.is_some() && !files.is_empty() && has(RecordOutputTab::Diff)
    {
        return RecordOutputTab::Diff;
    }
    if has(RecordOutputTab::Overview) {
        return RecordOutputTab::Overview;
    }
    tabs.first()
        .map_or(RecordOutputTab::Overview, |item| item.tab)
}

/// The latest recorded evidence for one step/task, if the run has any.
fn evidence_for<'a>(run: &'a Run, step_id: &str, task: Option<u32>) -> Option<&'a StepEvidence> {
    run.evidence
        .iter()
        .filter(|evidence| evidence.step == step_id && evidence.task == task)
        .max_by(|left, right| {
            left.attempt
                .cmp(&right.attempt)
                .then_with(|| left.started.cmp(&right.started))
                .then_with(|| left.finished.cmp(&right.finished))
        })
}

/// The newest repair's own sentence, else a failed session's last line, else
/// the newest failed log row: all scoped to the selected step/task.
fn scoped_failure(run: &Run, step: &StepView, task: Option<u32>) -> Option<String> {
    if let Some(repair) =
        run.repairs.iter().rev().find(|repair| {
            repair.step == step.id && task_field_matches(repair.task.as_deref(), task)
        })
    {
        let summary = repair.summary.trim();
        if !summary.is_empty() {
            return Some(format!(
                "{} attempt {}: {summary}",
                repair.step, repair.attempt
            ));
        }
    }
    let session_line = run
        .sessions
        .iter()
        .rev()
        .filter(|session| {
            session.step == step.id
                && task_field_matches(session.task.as_deref(), task)
                && matches!(session.status.as_str(), "failed" | "timed-out")
        })
        .find_map(|session| {
            session
                .text
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty() && !is_session_placeholder(line))
                .map(|line| line.trim().to_owned())
        });
    if session_line.is_some() {
        return session_line;
    }
    latest_row(run, &step.id, task)
        .filter(|row| outcome_state(&row.outcome) == StepState::Failed)
        .map(|row| {
            format!(
                "{} · task {} · attempt {} · {} · {}",
                row.step, row.task, row.attempt, row.outcome, row.at
            )
        })
}

fn log_row_label(row: &RunRow, task: Option<u32>) -> String {
    match task {
        Some(number) => format!(
            "task {number:02} · attempt {} · {} · {}",
            row.attempt, row.outcome, row.at
        ),
        None => format!("attempt {} · {} · {}", row.attempt, row.outcome, row.at),
    }
}

fn live_line_in_scope(line: &str, step_id: &str, task: Option<u32>, per_task: bool) -> bool {
    match (per_task, task) {
        (true, Some(number)) => {
            let prefix = format!("{step_id}/{number:02}");
            line.strip_prefix(&prefix)
                .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with(':'))
        }
        (true, None) => false,
        (false, _) => line
            .strip_prefix(step_id)
            .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with(':')),
    }
}

// ---- the shared readers' answer --------------------------------------------

fn build_record_data(
    scope: &RecordScope,
    run: &Run,
    folder: FolderRead,
    task: Option<Result<TaskRead, String>>,
    rerun_eligibility: Result<RerunFromStepEligibility, String>,
) -> RecordData {
    let folder_error = folder.error.clone();
    let step = run.steps.iter().find(|step| step.id == scope.step);
    let state = step.map(|step| scoped_state(run, step, scope.task));
    let active = !matches!(state, Some(StepState::Idle | StepState::Skipped));
    let mut seen_primary: BTreeSet<String> = BTreeSet::new();
    let mut primary: Vec<RecordPrimary> = Vec::new();
    let mut missing: Vec<RecordMissing> = Vec::new();

    let mut declared: Vec<String> = Vec::new();
    if let Some(step) = step
        && let Some(graph) = run.graph.as_ref()
        && let Some(graph_step) = graph.step(&step.id)
        && let Some(produces) = graph_step
            .produces
            .as_deref()
            .filter(|produces| !produces.trim().is_empty())
    {
        if step.per_task {
            if let Some(number) = scope.task {
                declared.push(task_variant(produces, number));
            }
        } else {
            declared.push(produces.to_owned());
        }
    }
    for target in &declared {
        if let Some(document) = folder.files.iter().find(|doc| doc.relative == *target) {
            add_primary(document, &mut primary, &mut seen_primary);
        } else if active {
            missing.push(RecordMissing {
                relative: target.clone(),
                key: artifact_key(target),
            });
        }
    }

    // A question step's primary evidence is chosen by gate kind: the result
    // gate is the `summary.md` it asks a person to accept; the plan gate is
    // the plan it asked about, else the specification it was planned from.
    // The planning inputs and the question files themselves are artifacts
    // beside it, as the design places them.
    if let Some(step) = step.filter(|step| step.kind == Some(StepKind::Question)) {
        let document = match step.id.as_str() {
            "approve-result" => folder.files.iter().find(|doc| doc.relative == "summary.md"),
            _ => {
                let plan = folder.files.iter().find(|doc| {
                    doc.kind == DocumentKind::Produced
                        && Path::new(&doc.relative)
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            == Some("plan")
                });
                let spec = folder
                    .files
                    .iter()
                    .find(|doc| doc.kind == DocumentKind::Spec);
                plan.or(spec)
            }
        };
        if let Some(document) = document {
            add_primary(document, &mut primary, &mut seen_primary);
        }
    }

    // A produced document named for the step (or its task) is also a real
    // existing artifact, even when the graph did not declare `produces`.
    let expected_stem = match (scope.per_task, scope.task) {
        (true, Some(number)) => Some(format!("{}-{number:02}", scope.step)),
        (false, _) | (true, None) => Some(scope.step.clone()),
    };
    if let Some(expected_stem) = expected_stem {
        for document in folder
            .files
            .iter()
            .filter(|doc| doc.kind == DocumentKind::Produced)
        {
            if Path::new(&document.relative)
                .file_stem()
                .and_then(|stem| stem.to_str())
                == Some(expected_stem.as_str())
            {
                add_primary(document, &mut primary, &mut seen_primary);
            }
        }
    }

    let mut artifacts: Vec<RecordArtifact> = Vec::new();
    let mut seen: BTreeSet<String> = seen_primary.clone();

    // The selected task's file comes from the shared reader's own body/path;
    // the folder listing supplies its label when it is there.
    if let Some(Ok(read)) = &task
        && let Some(relative) = &read.file
    {
        let folder_doc = folder.files.iter().find(|doc| doc.relative == *relative);
        let path = folder_doc
            .map(|doc| doc.path.clone())
            .unwrap_or_else(|| run.dir.join(relative));
        if seen.insert(relative.clone()) {
            let (label, description) = folder_doc
                .map(|doc| (doc.label.clone(), doc.description.clone()))
                .unwrap_or_else(|| {
                    (
                        format!("Task {:02}", scope.task.unwrap_or(0)),
                        "the task, as planned".to_owned(),
                    )
                });
            let body = read.body.as_ref().map(|text| parse_document(text).0);
            let note = body
                .is_none()
                .then(|| format!("The task file {relative} is not in this issue folder."));
            artifacts.push(RecordArtifact {
                path,
                relative: relative.clone(),
                key: artifact_key(relative),
                label,
                description,
                body,
                note,
                is_session: false,
            });
        }
    }

    let session_rels: BTreeSet<String> = run
        .sessions
        .iter()
        .filter(|session| {
            session.step == scope.step && task_field_matches(session.task.as_deref(), scope.task)
        })
        .filter_map(|session| relative_path(&run.dir, &session.path))
        .collect();
    let repair_rels: BTreeSet<String> = run
        .repairs
        .iter()
        .filter(|repair| {
            repair.step == scope.step && task_field_matches(repair.task.as_deref(), scope.task)
        })
        .filter_map(|repair| relative_path(&run.dir, &repair.path))
        .collect();

    for document in &folder.files {
        if seen.contains(&document.relative) {
            continue;
        }
        let include = match document.kind {
            DocumentKind::Task => {
                scope.task.is_some() && task_number_from_relative(&document.relative) == scope.task
            }
            DocumentKind::Session => session_rels.contains(&document.relative),
            DocumentKind::Repair => repair_rels.contains(&document.relative),
            DocumentKind::Question | DocumentKind::Produced => {
                let (front_step, front_task) = front_step_and_task(&document.text);
                front_step.as_deref() == Some(scope.step.as_str())
                    && task_field_matches(front_task.as_deref(), scope.task)
            }
            DocumentKind::Spec | DocumentKind::Tasks => {
                step.is_some_and(|step| step.kind == Some(StepKind::Question))
            }
            DocumentKind::Run => false,
        };
        if include {
            add_artifact_doc(document, &mut artifacts, &mut seen);
        }
    }

    // A session or repair named by the scanned run but gone from the folder is
    // explained in one line, never dropped silently.
    for session in run.sessions.iter().filter(|session| {
        session.step == scope.step && task_field_matches(session.task.as_deref(), scope.task)
    }) {
        let Some(relative) = relative_path(&run.dir, &session.path) else {
            continue;
        };
        if seen.insert(relative.clone()) {
            artifacts.push(RecordArtifact {
                path: session.path.clone(),
                key: artifact_key(&relative),
                relative: relative.clone(),
                label: format!(
                    "Session {}{}",
                    session.step,
                    session
                        .task
                        .as_deref()
                        .map(|task| format!(" · task {task}"))
                        .unwrap_or_default()
                ),
                description: format!("attempt {} · {}", session.attempt, session.status),
                body: None,
                is_session: true,
                note: Some(format!(
                    "The session file {relative} is not in this issue folder."
                )),
            });
        }
    }
    for repair in run.repairs.iter().filter(|repair| {
        repair.step == scope.step && task_field_matches(repair.task.as_deref(), scope.task)
    }) {
        let Some(relative) = relative_path(&run.dir, &repair.path) else {
            continue;
        };
        if seen.insert(relative.clone()) {
            artifacts.push(RecordArtifact {
                path: repair.path.clone(),
                key: artifact_key(&relative),
                relative: relative.clone(),
                label: format!("Repair {}", file_stem(&repair.path)),
                description: format!(
                    "{} attempt {} · {}",
                    repair.step, repair.attempt, repair.outcome
                ),
                body: None,
                is_session: false,
                note: Some(format!(
                    "The repair file {relative} is not in this issue folder."
                )),
            });
        }
    }

    // The selected task's source diff is its real work; the `.scratch/`
    // paths the same branch touched are run bookkeeping and go in their own
    // Run artifacts section. A gate step has no branch of its own to list.
    let mut run_artifacts: Vec<RecordRunArtifact> = Vec::new();
    let task_with_diff = task
        .as_ref()
        .and_then(|task| task.as_ref().ok())
        .filter(|_| step.is_none_or(|step| step.kind != Some(StepKind::Gate)));
    if let Some(read) = task_with_diff {
        for relative in &read.diff.artifacts {
            // The folder reader lists the issue folder's own relative paths
            // (`notes.md` for a bookkeeping file the task branch added), while
            // the diff names the repository path (`.scratch/<id>/notes.md`).
            // Match by the absolute path they both resolve to, so the real
            // document wins and the "not in this issue folder" note stays for
            // files that are genuinely missing.
            let absolute = run.key.repo.join(relative);
            let folder_doc = folder
                .files
                .iter()
                .find(|document| document.relative == *relative || document.path == absolute);
            let path = folder_doc
                .map(|document| document.path.clone())
                .unwrap_or_else(|| run.key.repo.join(relative));
            let (label, body, note) = match folder_doc {
                Some(document) => (
                    document.label.clone(),
                    Some(parse_document(&document.text).0),
                    None,
                ),
                None => (
                    format!("Run artifact {}", file_stem(Path::new(relative))),
                    None,
                    Some(format!(
                        "The artifact {relative} is not in this issue folder."
                    )),
                ),
            };
            run_artifacts.push(RecordRunArtifact {
                path,
                relative: relative.clone(),
                key: artifact_key(relative),
                label,
                body,
                note,
            });
        }
    }

    // A gate attempt's full log is read here, on the background executor that
    // built the record, so the screen never touches the filesystem in a frame.
    let gate_log = step
        .filter(|step| step.kind == Some(StepKind::Gate))
        .and_then(|_| {
            run.evidence
                .iter()
                .rev()
                .find(|evidence| {
                    evidence.step == scope.step
                        && evidence.task == scope.task
                        && evidence.kind == "gate"
                })
                .or_else(|| {
                    run.evidence
                        .iter()
                        .rev()
                        .find(|evidence| evidence.step == scope.step && evidence.kind == "gate")
                })
        })
        .and_then(|evidence| {
            evidence
                .full_log
                .as_deref()
                .map(|relative| (evidence, relative))
        })
        .map(|(evidence, relative)| {
            let relative = relative.trim().to_owned();
            let path = run.dir.join(&relative);
            let (text, note) = match std::fs::read_to_string(&path) {
                Ok(text) => (Some(text), None),
                Err(error) => (
                    None,
                    Some(format!(
                        "The full gate log {relative} could not be read: {error}"
                    )),
                ),
            };
            GateLog {
                path,
                relative,
                text,
                note,
                truncated: evidence.output_truncated,
            }
        });

    RecordData {
        scope: scope.clone(),
        folder_error,
        primary,
        primary_missing: missing,
        artifacts,
        run_artifacts,
        task,
        gate_log,
        rerun_eligibility,
    }
}

fn add_artifact_doc(
    document: &document::Document,
    artifacts: &mut Vec<RecordArtifact>,
    seen: &mut BTreeSet<String>,
) {
    if !seen.insert(document.relative.clone()) {
        return;
    }
    let (body, _) = parse_document(&document.text);
    artifacts.push(RecordArtifact {
        path: document.path.clone(),
        relative: document.relative.clone(),
        key: artifact_key(&document.relative),
        label: document.label.clone(),
        description: document.description.clone(),
        body: Some(body),
        note: None,
        is_session: matches!(document.kind, DocumentKind::Session),
    });
}

fn add_primary(
    document: &document::Document,
    primary: &mut Vec<RecordPrimary>,
    seen: &mut BTreeSet<String>,
) {
    if !seen.insert(document.relative.clone()) {
        return;
    }
    let (body, verdict) = parse_document(&document.text);
    primary.push(RecordPrimary {
        path: document.path.clone(),
        relative: document.relative.clone(),
        key: artifact_key(&document.relative),
        body,
        verdict,
    });
}

fn parse_document(text: &str) -> (String, Option<String>) {
    match ArtifactDocument::parse(text) {
        Ok(document) => {
            let verdict = document
                .front
                .get("verdict")
                .map(str::trim)
                .filter(|verdict| !verdict.is_empty())
                .map(str::to_owned);
            (document.body, verdict)
        }
        Err(_) => (text.to_owned(), None),
    }
}

fn front_step_and_task(text: &str) -> (Option<String>, Option<String>) {
    let Ok(document) = ArtifactDocument::parse(text) else {
        return (None, None);
    };
    let step = document
        .front
        .get("step")
        .or_else(|| document.front.get("asked_by"))
        .map(str::to_owned);
    let task = document.front.get("task").map(str::to_owned);
    (step, task)
}

fn task_variant(produces: &str, number: u32) -> String {
    let path = Path::new(produces);
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return produces.to_owned();
    };
    let named = match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!("{stem}-{number:02}.{extension}"),
        None => format!("{stem}-{number:02}"),
    };
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(named).to_string_lossy().into_owned(),
        None => named,
    }
}

fn task_number_from_relative(relative: &str) -> Option<u32> {
    let name = Path::new(relative).file_name()?.to_str()?;
    name.split('-').next()?.parse().ok()
}

fn relative_path(issue: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(issue)
        .ok()
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A stable selector fragment for a real relative path.
fn artifact_key(relative: &str) -> String {
    relative
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

// ---- rendering helpers -----------------------------------------------------

/// The kicker a primary document carries, named for what the file is. Known
/// file names win over the step kind so a fallback `spec.md` under
/// `approve-plan` is still called a specification, not a plan.
fn primary_kicker(step: &StepView, relative: &str) -> &'static str {
    let name = Path::new(relative)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(relative);
    if name == "spec.md" {
        "Specification"
    } else if name == "plan.md" {
        "Plan"
    } else if name == "summary.md" {
        "Summary"
    } else if name.starts_with("review-") {
        "Review document"
    } else {
        match step.id.as_str() {
            "analyze" => "Specification",
            "approve-plan" => "Plan",
            "review" => "Review document",
            "summary" | "approve-result" => "Summary",
            _ => "Document",
        }
    }
}

fn record_section(title: &str, selector: &'static str, framed: bool) -> gpui::Div {
    record_section_text(title.to_owned(), selector, framed)
}

/// The soft group surface of one record section. The E2 workspace alternates
/// the band tones so each group reads without a rounded card or an outer border.
fn record_section_bg(selector: &str) -> gpui::Rgba {
    match selector {
        "flow-record-changed-files" | "flow-record-run-artifacts" | "flow-record-attempts" => {
            theme::surface()
        }
        "flow-record-artifacts" | "flow-record-log" | "flow-record-primary" => {
            theme::window_chrome()
        }
        _ => theme::well(),
    }
}

fn record_section_text(title: String, selector: &'static str, _framed: bool) -> gpui::Div {
    let (label, detail) = match title.split_once(" · ") {
        Some((label, detail)) => (label.to_owned(), Some(detail.to_owned())),
        None => (title.clone(), None),
    };
    let mut heading = div()
        .id(SharedString::from(format!("{selector}-heading")))
        .role(Role::Heading)
        .aria_label(title.clone())
        .test_support()
        .flex()
        .items_center()
        .gap(px(8.))
        .w_full()
        .min_h(px(theme::scaled(36.)))
        .px(px(theme::scaled(20.)))
        .pt(px(theme::scaled(10.)))
        .pb(px(theme::scaled(6.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(label.to_uppercase()),
        );
    if let Some(detail) = detail {
        heading = heading.child(
            div()
                .flex_shrink_0()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(detail),
        );
    }
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .w_full()
        .bg(record_section_bg(selector))
        .border_b_1()
        .border_color(theme::hairline())
        .child(heading)
}

/// The Changed files section with its one labelled head action: the shared
/// heading row plus the action at its right edge.
fn record_section_action(title: &str, selector: &'static str, action: AnyElement) -> gpui::Div {
    let (label, detail) = match title.split_once(" · ") {
        Some((label, detail)) => (label.to_owned(), Some(detail.to_owned())),
        None => (title.to_owned(), None),
    };
    let mut heading = div()
        .id(SharedString::from(format!("{selector}-heading")))
        .role(Role::Heading)
        .aria_label(title.to_owned())
        .test_support()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(label.to_uppercase()),
        );
    if let Some(detail) = detail {
        heading = heading.child(
            div()
                .flex_shrink_0()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(detail),
        );
    }
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .w_full()
        .bg(record_section_bg(selector))
        .border_b_1()
        .border_color(theme::hairline())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .min_h(px(theme::scaled(36.)))
                .px(px(theme::scaled(20.)))
                .pt(px(theme::scaled(10.)))
                .pb(px(theme::scaled(6.)))
                .child(heading)
                .child(action),
        )
}

/// A quiet head action: no fill until hovered, the accent glyph in front of
/// its short word. The same shape a step row uses for its lanes.
fn record_action(
    selector: &'static str,
    label: &'static str,
    a11y_label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("{selector}-button")))
        .debug_selector(move || selector.into())
        .a11y_button(a11y_label.to_owned())
        .test_support()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(theme::scaled(28.)))
        .px(px(8.))
        .rounded(px(6.))
        .cursor_pointer()
        .tab_index(0)
        .text_size(px(theme::font_sub()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_dim())
        .focus_visible(|style| style.bg(theme::raised()))
        .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
        .on_click(on_click)
        .child(icon(
            "icons/icon-arrow-right.svg",
            px(theme::icon_tiny()),
            theme::accent(),
        ))
        .child(label)
        .into_any_element()
}

fn record_status(selector: &'static str, text: String, visible: String) -> AnyElement {
    div()
        .id(SharedString::from(selector))
        .debug_selector(move || selector.into())
        .role(Role::Status)
        .aria_label(text)
        .test_support()
        .flex_shrink_0()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_dim())
        .child(visible)
        .into_any_element()
}

fn record_meta(selector: &'static str, accessible: String, visible: String) -> AnyElement {
    div()
        .id(SharedString::from(selector))
        .debug_selector(move || selector.into())
        .role(Role::Status)
        .aria_label(accessible)
        .test_support()
        .flex_shrink_0()
        .text_size(px(theme::font_micro()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .child(visible)
        .into_any_element()
}

fn meta_dot() -> AnyElement {
    div()
        .flex_shrink_0()
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .child("·")
        .into_any_element()
}

fn status_text(selector: String, text: String) -> AnyElement {
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(Role::Status)
        .aria_label(text.clone())
        .test_support()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_dim())
        .child(text)
        .into_any_element()
}

/// Pinned horizontal scrollbar footer under the record's kit diff body,
/// outside the kit's vertical viewport (`changes.rs`'s pattern).
fn record_diff_scrollbars(handles: &DiffScrollHandles) -> AnyElement {
    let split = handles.effective_mode() == DiffMode::Split;
    let bar = |handle: &ScrollHandle, id: &str| {
        let selector = id.to_owned();
        let element_id: SharedString = id.into();
        div()
            .debug_selector(move || selector.clone())
            .flex_1()
            .min_w_0()
            .relative()
            .child(
                Scrollbar::horizontal(handle)
                    .id(element_id)
                    .mode(ScrollbarMode::Always)
                    .viewport_from_layout(),
            )
    };
    let mut footer = div()
        .id("flow-record-diff-scrollbars")
        .debug_selector(|| "flow-record-diff-scrollbars".into())
        .flex_shrink_0()
        .w_full()
        .h(px(16.))
        .px_1()
        .flex()
        .flex_row()
        .bg(theme::well())
        .border_t_1()
        .border_color(theme::hairline());
    footer = if split {
        footer
            .child(bar(&handles.left, "flow-record-diff-scrollbar-left"))
            .child(div().flex_shrink_0().w(px(1.)).bg(theme::hairline()))
            .child(bar(&handles.right, "flow-record-diff-scrollbar-right"))
    } else {
        footer.child(bar(&handles.unified, "flow-record-diff-scrollbar-unified"))
    };
    footer.into_any_element()
}

fn ensure_record_slot(
    slots: &mut BTreeMap<PathBuf, Option<DocSlot>>,
    key: &RunKey,
    issue_dir: &Path,
    path: &Path,
    body: &str,
    window: &mut Window,
    cx: &mut Context<FlowApp>,
) {
    let base_dir = Some(issue_dir.to_path_buf());
    let current = slots
        .get(path)
        .and_then(|slot| slot.as_ref())
        .is_some_and(|slot| slot.shows(key, body, base_dir.as_deref()));
    if current {
        return;
    }
    let slot = slots.entry(path.to_path_buf()).or_insert(None);
    ensure_document(slot, key, body.to_owned(), base_dir, window, cx);
}

/// Short, readable label for the compact step bar; the full engine sentence
/// stays on the element's accessible label.
fn short_rerun_reason(reason: &str) -> &'static str {
    if reason.contains("closed") {
        "Closed run"
    } else if reason.contains("already landed") {
        "Already merged"
    } else if reason.contains("live") || reason.contains("driver") {
        "Live run"
    } else {
        "Unavailable"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_lines_are_scoped_by_step_and_task_prefix() {
        assert!(live_line_in_scope(
            "code/01 attempt 1: running",
            "code",
            Some(1),
            true
        ));
        assert!(!live_line_in_scope(
            "code/02 attempt 1: running",
            "code",
            Some(1),
            true
        ));
        assert!(!live_line_in_scope(
            "code attempt 1: running",
            "code",
            Some(1),
            true
        ));
        assert!(!live_line_in_scope("run blocked", "code", Some(1), true));
        assert!(live_line_in_scope(
            "work attempt 1: done",
            "work",
            None,
            false
        ));
        assert!(!live_line_in_scope(
            "worker attempt 1: done",
            "work",
            None,
            false
        ));
        assert!(live_line_in_scope(
            "work: waiting for the door",
            "work",
            None,
            false
        ));
        assert!(!live_line_in_scope(
            "work/01 attempt 1: done",
            "work",
            None,
            false
        ));
    }

    #[test]
    fn the_task_variant_matches_the_engines_artifact_naming() {
        assert_eq!(task_variant("review.md", 1), "review-01.md");
        assert_eq!(task_variant("notes/review.md", 12), "notes/review-12.md");
        assert_eq!(task_variant("report", 3), "report-03");
    }

    #[test]
    fn selector_keys_are_stable_for_real_paths() {
        assert_eq!(
            artifact_key("sessions/code-task-02.md"),
            "sessions-code-task-02-md"
        );
        assert_eq!(artifact_key("src/lib.rs"), "src-lib-rs");
        assert_eq!(artifact_key("issues/01-task.md"), "issues-01-task-md");
    }

    #[test]
    fn short_rerun_reason_keeps_labels_scannable() {
        assert_eq!(
            short_rerun_reason("`run-1` is closed (done); rerun is refused on a closed record."),
            "Closed run"
        );
        assert_eq!(
            short_rerun_reason("task 1 already landed on main; rerun is refused"),
            "Already merged"
        );
        assert_eq!(
            short_rerun_reason("A live driver holds the run lock."),
            "Live run"
        );
        assert_eq!(short_rerun_reason("other refusal detail"), "Unavailable");
    }
}
