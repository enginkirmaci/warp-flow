//! Changes: the task rail above one task's file list and diff.
//!
//! The layout is the Changes desk of the design: a horizontal task rail of real
//! cards at the top (number, title, intent, foundation progress and per-task
//! file count/diffstat), the selected task's review bar (carrying a quiet
//! last-review note only when an archived review exists), the selected task's
//! head with its branch facts, and the two-column body — a 320 changes rail
//! (220 under a 1500-wide window) whose groups are **Conflicts first, then
//! Changed**, each a 34-high row with its status letter, name, folder and
//! `+/−`, beside the path bar and the `warpui-kit-diff` renderer. Attempt
//! history sits as one collapsed summary row above that body, expanding only
//! on request so the code diff leads the screen.
//!
//! The screen is read-only. The selected task's branch diff and conflict record
//! are read through the shared [`task_read`] loader on the background executor
//! with a [`ReadGeneration`] token, so a slow answer for an old task is dropped
//! instead of painted. Non-selected tasks' cards get their file count and
//! diffstat from the same reader off the UI thread; until that answer lands a
//! card shows `—`. Selecting a task or file tells the window so it can push the
//! view being left through the Task 09 history seam.
//!
//! The conflict block is the one shape the app's data can only approximate: the
//! engine aborts a conflicted merge, so no marker text is kept — the block draws
//! each side of the file's change from the branch's patch, marked `ours` (the
//! base) and `theirs` (the run's branch), under the design's danger frame.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Bounds, ClipboardItem, Context, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, Render, Role, ScrollHandle, SharedString, WeakEntity, Window,
    anchored, deferred, div, point, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::menu::ContextMenuExt as _;
use warp_flow_core::artifact::Status;
use warp_flow_core::diff::{BASE_BRANCH, FileChange, FileStatus, TaskDiff};
use warpui_kit_core::controls;
use warpui_kit_core::list_nav::{self, ListKey};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, icon, motion, palette, shell, text_menu};
use warpui_kit_diff::{DiffMode, DiffOptions, DiffScrollHandles, render_diff_with_scroll};

use crate::host::{ApproveHeldResultEligibility, Host, ReviewEligibility};
use crate::store::{RunState, TaskProgress, TaskRow};
use crate::theme;
use crate::ui::changes_model::{
    self, AttemptCompare, AttemptRecord, AttemptStep, BarAction, EmptyState, Finding, ReviewAction,
    ReviewBar, ReviewBarState, ReviewDelta, TaskBranch, TaskCard, TaskStats,
};
use crate::ui::review_modal::{ReviewModalRequest, review_button_action};
use crate::ui::task_read::{
    self, PatchKind, PatchLine, ReadGeneration, ReadToken, parse_patch_section, patch_section,
};
use crate::ui::window::FlowApp;

use super::ScreenRun;

/// One changes-rail row, and one changes group header.
const RAIL_ROW_HEIGHT: f32 = 34.;
const RAIL_GROUP_HEIGHT: f32 = 34.;

/// The diff's path bar and the conflict bar under the cards.
const PATH_BAR_HEIGHT: f32 = 44.;
const CONFLICT_BAR_HEIGHT: f32 = 44.;

/// The `Unified | Split` segment trough in the path bar (kit 34/28 standard).
const TOGGLE_HEIGHT: f32 = 34.;
/// One segment's height inside the 34-high trough (kit segment metric).
const SEGMENT_HEIGHT: f32 = 28.;

/// One task-rail card and the rail's own padding.
const TASK_CARD_WIDTH: f32 = 272.;
const TASK_CARD_HEIGHT: f32 = 112.;

/// One findings-rail row: a metadata line and up to two lines of note.
const FINDING_ROW_HEIGHT: f32 = 58.;

/// The conflict block's own cap: a long file still scrolls inside its frame.
const CONFLICT_BLOCK_MAX_HEIGHT: f32 = 420.;

/// The conflict block's line pitch (mono 13 / 21) and its two gutter cells.
const CONFLICT_LINE_HEIGHT: f32 = 21.;
const CONFLICT_GUTTER_WIDTH: f32 = 48.;
const CONFLICT_MARKER_WIDTH: f32 = 18.;

/// One row of the changes rail. A conflict the branch's diff does not carry is
/// still a row — the record is the engine's, not the branch's.
struct RailRow {
    path: String,
    /// The index into `TaskDiff::files`, when the row comes from the branch.
    file_index: Option<usize>,
    letter: &'static str,
    added: usize,
    removed: usize,
    binary: bool,
}

/// The facts a task diff/eligibility read depends on. A host or scan poll
/// whose update changes none of these keeps the loaded diff on screen instead
/// of re-reading the branch and flashing a spinner.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ChangesLoadKey {
    run_dir: PathBuf,
    task: u32,
    scan_stamp: u64,
    driving: bool,
    status: RunState,
    held_result: bool,
    branch: Option<String>,
    task_status: Option<Status>,
    open_questions: Vec<PathBuf>,
}

fn changes_load_key(run: &ScreenRun, task: u32) -> ChangesLoadKey {
    let row = run.run.task_rows.iter().find(|row| row.number == task);
    ChangesLoadKey {
        run_dir: run.run.dir.clone(),
        task,
        scan_stamp: run.run.scan_stamp,
        driving: run.driving,
        status: run.run.status,
        held_result: run.run.held_result,
        branch: row.and_then(|row| row.branch.clone()),
        task_status: row.map(|row| row.status),
        open_questions: run
            .run
            .open_questions
            .iter()
            .map(|question| question.path.clone())
            .collect(),
    }
}

fn changes_need_reload(last: Option<&ChangesLoadKey>, next: &ChangesLoadKey) -> bool {
    last != Some(next)
}

/// The Changes desk: the task rail, one task's file list and its diff.
pub struct ChangesScreen {
    /// The run this screen shows; `None` until the window opens it.
    run: Option<ScreenRun>,
    /// The engine host whose read-only eligibility query decides which review
    /// actions apply. It is queried off the UI thread with the task read.
    host: Arc<Host>,
    /// The window's back-reference, so a task or file click can push history
    /// through the Task 09 navigation seam. `None` when a probe builds the
    /// screen on its own.
    app: Option<WeakEntity<FlowApp>>,
    /// The selected task's number, from the scan's `task_rows`.
    cursor: Option<u32>,
    /// The selected task's branch and file, once the background read is done.
    diff: Option<TaskDiff>,
    /// Why the last load failed, in one line.
    error: Option<String>,
    /// Whether a background load is in flight.
    loading: bool,
    /// Stamped on every load, so a slow answer for an older task is dropped.
    generation: ReadGeneration,
    /// The load key the most recent `load` was started for; compared against
    /// the current run/task key on `show_with_selection`.
    last_load_key: Option<ChangesLoadKey>,
    /// Loaded task stats for the rail cards. A task missing here shows `—`.
    stats: BTreeMap<u32, TaskStats>,
    /// The recorded branches and worktrees the loaded task diffs carry, for
    /// the result/cleanup scope of the confirmation.
    branches: BTreeMap<u32, TaskBranch>,
    /// The host's task-scoped review eligibility for `eligibility_task`.
    eligibility: Option<Result<ReviewEligibility, String>>,
    eligibility_task: Option<u32>,
    /// The host's run-scoped held-result eligibility.
    held_eligibility: Option<Result<ApproveHeldResultEligibility, String>>,
    /// The open result question this screen just answered, until the scan
    /// closes it: keeps Approve result from being offered twice.
    answered_gate: Option<PathBuf>,
    /// Whether this screen just sent the held approval, until the scan shows
    /// the durable marker cleared.
    held_approved: bool,
    /// A confirmation the screen asked the window to open; drained on the next
    /// frame, where the window owns the history push and focus.
    pending_modal: Option<ReviewModalRequest>,
    /// Whether the review bar's overflow menu is open, and where its trigger
    /// painted last frame so the deferred menu sits under it.
    overflow_open: bool,
    overflow_anchor: Rc<RefCell<Option<Bounds<gpui::Pixels>>>>,
    /// The tasks whose summary read has been requested for the current run.
    summary_requested: BTreeSet<u32>,
    /// Monotonic token for the current run's summary reads.
    summary_generation: ReadGeneration,
    /// The token of the current run's summary batch, if one started.
    summary_token: Option<ReadToken>,
    /// The screen's own focus: the task rail's arrows belong to it.
    focus: FocusHandle,
    /// Whether the first frame after this screen appeared still has to take
    /// the keyboard, so the rail answers arrows without a click first.
    take_focus: bool,
    /// The diff's persistent scroll viewports.
    diff_scroll: DiffScrollHandles,
    /// The task rail's own horizontal scroll position.
    task_rail_scroll: ScrollHandle,
    /// The changes rail's own scroll position.
    files_scroll: ScrollHandle,
    /// The file the diff shows, by branch path. `None` means the whole patch.
    selected_file: Option<String>,
    /// The layout the path bar's Unified|Split chooses.
    mode: DiffMode,
    /// Whether long diff rows wrap. Kept on by default, as this screen shipped.
    wrap: bool,
    /// The paths the run's latest conflict record names for this task.
    conflicts: Vec<String>,
    /// Why a conflict record names no file.
    conflict_note: Option<String>,
    /// The review delta read from the newest archive under `attempts/`.
    delta: Option<ReviewDelta>,
    /// The findings rail, from `findings/NN.md` and review artifacts.
    findings: Vec<Finding>,
    /// Each per-task step's previous/current attempt evidence.
    attempts: BTreeMap<String, AttemptCompare>,
    /// The per-task step selector's options, in the pinned flow's order.
    attempt_steps: Vec<AttemptStep>,
    /// The selected step for attempt comparison.
    attempt_step: Option<String>,
    /// Whether the compact Attempt history row is expanded to show details.
    attempts_expanded: bool,
    /// Whether raw attempt output is revealed under the expanded records.
    attempt_output_open: bool,
    /// The file the keyboard cursor is on in the changes rail.
    file_cursor: Option<String>,
    /// A file selected by a finding or click, applied once the diff lands.
    pending_file: Option<String>,
    /// The changes rail's own focus stop for keyboard file selection.
    files_focus: FocusHandle,
    /// The review overflow trigger's focus handle.
    overflow_focus: FocusHandle,
    /// The keyboard cursor inside the review overflow menu.
    overflow_cursor: usize,
}

impl ChangesScreen {
    /// A screen with no run.
    ///
    /// The host is accepted so every screen has the same constructor; this
    /// screen is read-only and never calls it. `app` is the window's weak
    /// handle, used only to push task/file selection history.
    pub fn new(host: Arc<Host>, app: Option<WeakEntity<FlowApp>>, cx: &mut Context<Self>) -> Self {
        Self {
            run: None,
            host,
            app,
            cursor: None,
            diff: None,
            error: None,
            loading: false,
            generation: ReadGeneration::default(),
            last_load_key: None,
            stats: BTreeMap::new(),
            branches: BTreeMap::new(),
            eligibility: None,
            eligibility_task: None,
            held_eligibility: None,
            answered_gate: None,
            held_approved: false,
            pending_modal: None,
            overflow_open: false,
            overflow_anchor: Rc::new(RefCell::new(None)),
            summary_requested: BTreeSet::new(),
            summary_generation: ReadGeneration::default(),
            summary_token: None,
            focus: cx.focus_handle(),
            take_focus: true,
            diff_scroll: DiffScrollHandles::default(),
            task_rail_scroll: ScrollHandle::new(),
            files_scroll: ScrollHandle::new(),
            selected_file: None,
            mode: DiffMode::Unified,
            wrap: true,
            conflicts: Vec::new(),
            conflict_note: None,
            delta: None,
            findings: Vec::new(),
            attempts: BTreeMap::new(),
            attempt_steps: Vec::new(),
            attempt_step: None,
            attempts_expanded: false,
            attempt_output_open: false,
            file_cursor: None,
            pending_file: None,
            files_focus: cx.focus_handle(),
            overflow_focus: cx.focus_handle(),
            overflow_cursor: 0,
        }
    }

    /// Show `run` without a stored selection: a standalone probe's path.
    pub fn show(&mut self, run: ScreenRun, cx: &mut Context<Self>) {
        self.show_with_selection(run, None, None, cx);
    }

    /// Show `run` and resolve the task/file selection against the run's real
    /// tasks. The window passes the stored `ViewState` selection so Back, a tab
    /// switch and a poll all show the same task and file; a missing or invalid
    /// stored selection falls back to the current task and then the first task.
    pub fn show_with_selection(
        &mut self,
        run: ScreenRun,
        stored_task: Option<u32>,
        stored_file: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let switched = self
            .run
            .as_ref()
            .is_none_or(|current| current.run.dir != run.run.dir);
        let numbers: Vec<u32> = run.run.task_rows.iter().map(|task| task.number).collect();
        let current = run.run.current_step_and_task().1;
        let open_question_paths: Vec<PathBuf> = run
            .run
            .open_questions
            .iter()
            .map(|question| question.path.clone())
            .collect();
        let held = run.run.held_result;
        self.run = Some(run);
        if switched {
            self.cursor = None;
            self.clear_panel();
            self.stats.clear();
            self.branches.clear();
            self.held_eligibility = None;
            self.answered_gate = None;
            self.held_approved = false;
            self.overflow_open = false;
            self.pending_modal = None;
            self.summary_requested.clear();
            self.summary_token = Some(self.summary_generation.begin());
            self.task_rail_scroll = ScrollHandle::new();
            self.overflow_cursor = 0;
            self.pending_file = None;
        }
        if let Some(path) = &self.answered_gate
            && !open_question_paths.iter().any(|open| open == path)
        {
            self.answered_gate = None;
        }
        if !held {
            self.held_approved = false;
        }

        let resolved = changes_model::resolve_task_selection(&numbers, stored_task, current);
        if resolved != self.cursor {
            self.cursor = resolved;
            self.pending_file = None;
            self.clear_panel();
        }

        // A stored file is the restored selection; without one the rail opens
        // on the conflict-first default once the diff lands.
        match stored_file {
            Some(file) => {
                if self.selected_file.as_deref() != Some(file.as_str()) {
                    self.selected_file = Some(file);
                    self.diff_scroll = DiffScrollHandles::default();
                }
            }
            None => self.selected_file = None,
        }
        if self.diff.is_some() {
            self.select_default_file();
        }

        if let Some(number) = self.cursor {
            self.start_summary_loads(cx);
            let next_key = self.run.as_ref().map(|run| changes_load_key(run, number));
            if next_key
                .as_ref()
                .is_some_and(|key| changes_need_reload(self.last_load_key.as_ref(), key))
            {
                self.load(cx);
            }
        } else {
            self.loading = false;
            self.last_load_key = None;
            self.diff = None;
            self.error = None;
            self.conflicts.clear();
            self.conflict_note = None;
            self.selected_file = None;
            cx.notify();
        }
    }

    /// The selected task's number, for probes.
    pub fn cursor_for_probe(&self) -> Option<u32> {
        self.cursor
    }

    /// The last loaded task diff, for probes.
    pub fn diff_for_probe(&self) -> Option<&TaskDiff> {
        self.diff.as_ref()
    }

    /// The task-rail cards, for probes.
    pub fn cards_for_probe(&self) -> Vec<TaskCard> {
        self.cards()
    }

    /// The branch path the diff shows, for probes.
    pub fn selected_file_for_probe(&self) -> Option<&str> {
        self.selected_file.as_deref()
    }

    /// The empty state the screen currently shows, for probes.
    pub fn empty_state_for_probe(&self) -> Option<EmptyState> {
        self.empty_state()
    }

    /// The review delta banner's real reading, for probes.
    pub fn review_delta_for_probe(&self) -> Option<&ReviewDelta> {
        self.delta.as_ref()
    }

    /// The findings rail's rows, for probes.
    pub fn findings_for_probe(&self) -> &[Finding] {
        &self.findings
    }

    /// The selected step's previous/current attempt comparison, for probes.
    pub fn attempt_compare_for_probe(&self, step: Option<&str>) -> Option<&AttemptCompare> {
        let step = step.or(self.attempt_step.as_deref())?;
        self.attempts.get(step)
    }

    /// The step attempt comparison is currently showing, for probes.
    pub fn selected_attempt_step_for_probe(&self) -> Option<&str> {
        self.attempt_step.as_deref()
    }

    /// The result gate this screen just answered, until the scan closes it.
    pub(crate) fn note_gate_answered(&mut self, question: PathBuf, cx: &mut Context<Self>) {
        self.answered_gate = Some(question);
        cx.notify();
    }

    /// The held approval this screen just sent, until the scan shows it.
    pub(crate) fn note_held_approved(&mut self, cx: &mut Context<Self>) {
        self.held_approved = true;
        cx.notify();
    }

    /// The confirmation this screen asked the window to open, once.
    pub(crate) fn take_pending_modal(&mut self) -> Option<ReviewModalRequest> {
        self.pending_modal.take()
    }

    /// The changes-rail rows as drawn — path, status letter, added, removed —
    /// for probes.
    pub fn file_rows_for_probe(&self) -> Vec<(String, &'static str, usize, usize)> {
        let (conflicts, changed) = self.rail_rows();
        conflicts
            .into_iter()
            .chain(changed)
            .map(|row| (row.path, row.letter, row.added, row.removed))
            .collect()
    }

    /// The screen's own focus handle, for probes and for a host that opens it.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The changes rail's focus handle, for keyboard probes.
    pub fn files_focus_for_probe(&self) -> FocusHandle {
        self.files_focus.clone()
    }

    /// The review overflow trigger's focus handle, for keyboard probes.
    pub fn overflow_focus_for_probe(&self) -> FocusHandle {
        self.overflow_focus.clone()
    }

    /// The file the keyboard cursor is on, for probes.
    pub fn file_cursor_for_probe(&self) -> Option<&str> {
        self.file_cursor.as_deref()
    }

    /// Whether a review action is waiting for the window's confirmation seam,
    /// for probes.
    pub fn pending_modal_for_probe(&self) -> bool {
        self.pending_modal.is_some()
    }

    /// The task numbers the scan reported, in task order.
    fn task_numbers(&self) -> Vec<u32> {
        self.run
            .as_ref()
            .map(|run| run.run.task_rows.iter().map(|task| task.number).collect())
            .unwrap_or_default()
    }

    /// The task the rail has selected.
    fn selected_task(&self) -> Option<&TaskRow> {
        let run = self.run.as_ref()?;
        let number = self.cursor?;
        run.run.task_rows.iter().find(|task| task.number == number)
    }

    /// The task-rail cards, built from the run's real tasks and loaded stats.
    fn cards(&self) -> Vec<TaskCard> {
        self.run.as_ref().map_or_else(Vec::new, |run| {
            changes_model::task_cards(&run.run, self.cursor, &self.stats)
        })
    }

    /// The review bar, read from the scanned run and the host's eligibility
    /// verdicts for the selected task.
    fn review_bar(&self) -> ReviewBar {
        let Some(run) = self.run.as_ref() else {
            return ReviewBar {
                state: ReviewBarState::Unavailable,
                task: None,
                scope: None,
                helper: "No run is open.".to_owned(),
                actions: Vec::new(),
                overflow: Vec::new(),
            };
        };
        let eligibility = self
            .eligibility
            .as_ref()
            .filter(|_| self.eligibility_task == self.cursor);
        let gate_pending = self.answered_gate.as_ref().is_some_and(|path| {
            run.run
                .open_questions
                .iter()
                .any(|question| &question.path == path)
        });
        changes_model::review_bar(
            &run.run,
            self.cursor,
            eligibility,
            self.held_eligibility.as_ref(),
            gate_pending,
            self.held_approved,
        )
    }

    /// The empty state the diff body shows, when there is one.
    fn empty_state(&self) -> Option<EmptyState> {
        let run = self.run.as_ref()?;
        if run.run.task_rows.is_empty() {
            return Some(EmptyState::no_tasks());
        }
        let diff = self.diff.as_ref()?;
        let selected = self.selected_task()?;
        if diff.note.is_some() {
            // The note is drawn in the diff body instead of a generic
            // "nothing to review" state.
            return None;
        }
        if !diff.exists && selected.status == Status::Resolved {
            // A cleaned-up landed task has its own "This task landed" state.
            return None;
        }
        if !diff.diff_available || diff.files.is_empty() {
            let cards = self.cards();
            return Some(EmptyState::no_files(changes_model::planned_task_count(
                &cards,
            )));
        }
        None
    }

    /// Drop the selected task's loaded state before another one is read.
    fn clear_panel(&mut self) {
        self.diff = None;
        self.error = None;
        self.last_load_key = None;
        self.eligibility = None;
        self.eligibility_task = None;
        self.overflow_open = false;
        self.overflow_cursor = 0;
        self.conflicts.clear();
        self.conflict_note = None;
        self.selected_file = None;
        self.delta = None;
        self.findings.clear();
        self.attempts.clear();
        self.attempt_steps.clear();
        self.attempt_step = None;
        self.file_cursor = None;
        self.diff_scroll = DiffScrollHandles::default();
        self.files_scroll = ScrollHandle::new();
    }

    /// Move the selection to `number`, push the view being left through the
    /// window's history seam, and read the task's branch.
    fn select_task(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.cursor == Some(number) {
            return;
        }
        self.cursor = Some(number);
        self.pending_file = None;
        self.clear_panel();
        self.load(cx);
        if let Some(app) = self.app.clone() {
            let _ = app.update(cx, |app, cx| app.select_changes_task(number, cx));
        }
    }

    /// Select `path`, push the view being left through the history seam, and
    /// let the path bar and diff follow it.
    fn select_file(&mut self, path: String, cx: &mut Context<Self>) {
        if self.selected_file.as_deref() == Some(path.as_str()) {
            self.file_cursor = Some(path);
            return;
        }
        self.selected_file = Some(path.clone());
        self.file_cursor = Some(path.clone());
        self.diff_scroll = DiffScrollHandles::default();
        if let Some(app) = self.app.clone() {
            let _ = app.update(cx, |app, cx| app.select_changes_file(path, cx));
        }
        cx.notify();
    }

    /// Tell the window which file the rail resolved to so a history snapshot
    /// captures it, without pushing a navigation entry of its own.
    fn note_selected_file(&self, cx: &mut Context<Self>) {
        let (Some(app), Some(path)) = (self.app.clone(), self.selected_file.clone()) else {
            return;
        };
        let _ = app.update(cx, |app, cx| app.note_changes_file(path, cx));
    }

    /// Read the selected task's branch, conflict record and file list away from
    /// the frame. Starting a read stamps it, so a slow answer for an older
    /// selection is dropped.
    fn load(&mut self, cx: &mut Context<Self>) {
        let token = self.generation.begin();
        let (Some(run), Some(number)) = (self.run.clone(), self.cursor) else {
            self.loading = false;
            self.last_load_key = None;
            self.diff = None;
            self.error = None;
            cx.notify();
            return;
        };
        self.last_load_key = Some(changes_load_key(&run, number));
        let repo = run.repo.clone();
        let issue = run.run.dir.clone();
        let store_run = Arc::clone(&run.run);
        let host = Arc::clone(&self.host);
        // A background refresh over an already-shown diff never raises the
        // full-pane loading state; the old diff stays painted without a spinner.
        self.loading = self.diff.is_none();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let read = task_read::read_task(&repo, &issue, number, &store_run);
                    let desk = task_read::read_review_desk(&repo, &issue, number, &store_run);
                    let eligibility = host
                        .review_eligibility(&issue, number)
                        .map_err(|error| error.to_string());
                    let held = host
                        .held_result_eligibility(&issue)
                        .map_err(|error| error.to_string());
                    (read, desk, eligibility, held)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.generation.is_current(token) {
                    return;
                }
                this.loading = false;
                let (read, desk, eligibility, held) = loaded;
                let keep_step = this
                    .attempt_step
                    .as_ref()
                    .is_some_and(|step| desk.attempt_steps.iter().any(|option| &option.id == step));
                if !keep_step {
                    this.attempt_step = changes_model::default_attempt_step(&desk.attempt_steps);
                }
                this.delta = Some(desk.delta);
                this.findings = desk.findings;
                this.attempts = desk.attempts;
                this.attempt_steps = desk.attempt_steps;
                this.eligibility_task = Some(number);
                this.eligibility = Some(eligibility);
                this.held_eligibility = Some(held);
                match read {
                    Ok(loaded) => {
                        this.error = None;
                        this.stats
                            .insert(number, TaskStats::from_diff(&loaded.diff));
                        if loaded.diff.exists && !loaded.diff.branch.is_empty() {
                            this.branches.insert(
                                number,
                                TaskBranch {
                                    branch: loaded.diff.branch.clone(),
                                    worktree: loaded.diff.worktree.clone(),
                                },
                            );
                        } else {
                            this.branches.remove(&number);
                        }
                        this.conflicts = loaded.conflicts.paths;
                        this.conflict_note = loaded.conflicts.note;
                        this.diff = Some(loaded.diff);
                        this.select_default_file();
                        this.file_cursor = this.selected_file.clone();
                        this.note_selected_file(cx);
                    }
                    Err(error) => {
                        // A failed background refresh over a visible diff
                        // keeps that diff rather than blanking it.
                        if this.diff.is_none() {
                            this.error = Some(error);
                            this.conflicts.clear();
                            this.conflict_note = None;
                            this.selected_file = None;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Load the non-selected tasks' summaries off the UI thread. A task's read
    /// is requested once per run; its card shows `—` until the answer lands,
    /// and the selected task's own read always wins over a summary.
    fn start_summary_loads(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.run.clone() else {
            return;
        };
        let Some(token) = self.summary_token else {
            return;
        };
        let selected = self.cursor;
        let missing: Vec<u32> = run
            .run
            .task_rows
            .iter()
            .map(|task| task.number)
            .filter(|number| {
                Some(*number) != selected
                    && !self.stats.contains_key(number)
                    && !self.summary_requested.contains(number)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        self.summary_requested.extend(missing.iter().copied());
        let repo = run.repo.clone();
        let issue = run.run.dir.clone();
        let store_run = Arc::clone(&run.run);
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    missing
                        .into_iter()
                        .map(|number| {
                            let summary = task_read::read_task(&repo, &issue, number, &store_run)
                                .ok()
                                .map(|read| {
                                    let branch = (read.diff.exists && !read.diff.branch.is_empty())
                                        .then(|| TaskBranch {
                                            branch: read.diff.branch.clone(),
                                            worktree: read.diff.worktree.clone(),
                                        });
                                    (TaskStats::from_diff(&read.diff), branch)
                                });
                            (number, summary)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.summary_token != Some(token) {
                    return;
                }
                let selected = this.cursor;
                let mut changed = false;
                for (number, summary) in loaded {
                    // The selected task's own read has priority over a summary
                    // that started before the selection moved to it.
                    if Some(number) == selected {
                        continue;
                    }
                    if let Some((stats, branch)) = summary {
                        let previous = this.stats.insert(number, stats);
                        if previous != Some(stats) {
                            changed = true;
                        }
                        match branch {
                            Some(branch) => {
                                if this.branches.get(&number) != Some(&branch) {
                                    this.branches.insert(number, branch);
                                    changed = true;
                                }
                            }
                            None => {
                                if this.branches.remove(&number).is_some() {
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Pick the row the rail opens on: the first conflict when there is one,
    /// else the first changed file.
    fn select_default_file(&mut self) {
        let previous = self.selected_file.clone();
        let Some(diff) = &self.diff else {
            self.selected_file = None;
            return;
        };
        let paths: Vec<&String> = diff.files.iter().map(|file| &file.path).collect();
        if let Some(pending) = self.pending_file.take()
            && (paths.contains(&&pending)
                || self.conflicts.iter().any(|conflict| conflict == &pending))
        {
            self.selected_file = Some(pending);
            if self.selected_file != previous {
                self.diff_scroll = DiffScrollHandles::default();
            }
            return;
        }
        let keep = self.selected_file.as_ref().is_some_and(|path| {
            paths.contains(&path) || self.conflicts.iter().any(|conflict| conflict == path)
        });
        if !keep {
            self.selected_file = self
                .conflicts
                .iter()
                .find(|path| paths.contains(path) || !path.is_empty())
                .cloned()
                .or_else(|| paths.first().map(|path| (*path).clone()));
        }
        if self.selected_file != previous {
            self.diff_scroll = DiffScrollHandles::default();
        }
    }

    /// Open one findings-rail row: select its task and file when they are in
    /// this run's diff, or its task when the finding names no diffable file.
    fn select_finding(&mut self, finding: Finding, cx: &mut Context<Self>) {
        let task = finding
            .task
            .filter(|number| self.task_numbers().contains(number));
        if let Some(task) = task
            && self.cursor != Some(task)
        {
            self.select_task(task, cx);
            self.pending_file = finding.file.clone();
            return;
        }
        if let Some(file) = finding.file.clone() {
            let available = self
                .diff
                .as_ref()
                .is_some_and(|diff| diff.files.iter().any(|changed| changed.path == file))
                || self.conflicts.iter().any(|conflict| conflict == &file);
            if available {
                self.select_file(file, cx);
                return;
            }
            if self.diff.is_none() {
                self.pending_file = Some(file);
            }
        }
        cx.notify();
    }

    /// The paths the changes rail currently draws, in rail order.
    fn file_paths(&self) -> Vec<String> {
        let (conflicts, changed) = self.rail_rows();
        conflicts
            .into_iter()
            .chain(changed)
            .map(|row| row.path)
            .collect()
    }

    /// The changes rail's keys: arrows move the file cursor, Enter/Space
    /// selects the file, Esc returns focus to the screen. A file is only
    /// selected on activation; moving the cursor does not change the diff.
    fn handle_files_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" {
            window.focus(&self.focus, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let paths = self.file_paths();
        if paths.is_empty() {
            return;
        }
        if event.keystroke.key == "space"
            && let Some(path) = self
                .file_cursor
                .clone()
                .or_else(|| self.selected_file.clone())
        {
            self.select_file(path, cx);
            cx.stop_propagation();
            return;
        }
        let Some(key) = list_nav::list_key(event) else {
            return;
        };
        if key == ListKey::Enter {
            if let Some(path) = self
                .file_cursor
                .clone()
                .or_else(|| self.selected_file.clone())
            {
                self.select_file(path, cx);
            }
            cx.stop_propagation();
            return;
        }
        if !key.moves() {
            return;
        }
        let current = self
            .file_cursor
            .as_ref()
            .or(self.selected_file.as_ref())
            .and_then(|path| paths.iter().position(|candidate| candidate == path));
        let Some(next) = list_nav::step(current, paths.len(), key, list_nav::DEFAULT_PAGE) else {
            return;
        };
        self.file_cursor = Some(paths[next].clone());
        cx.stop_propagation();
        cx.notify();
    }

    /// The overflow menu's actions as the current reading builds them.
    fn overflow_actions(&self) -> Vec<BarAction> {
        self.review_bar().overflow
    }

    fn open_overflow(&mut self, cx: &mut Context<Self>) {
        self.overflow_open = true;
        let actions = self.overflow_actions();
        self.overflow_cursor = actions
            .iter()
            .position(|action| action.enabled)
            .unwrap_or(0);
        cx.notify();
    }

    fn close_overflow(&mut self, cx: &mut Context<Self>) {
        self.overflow_open = false;
        cx.notify();
    }

    /// The review overflow trigger's keys: Enter/Space opens and activates,
    /// Up/Down walk the menu, Esc closes and returns focus to the trigger.
    fn handle_overflow_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.overflow_open {
                self.overflow_open = false;
                window.focus(&self.overflow_focus, cx);
            } else {
                window.focus(&self.focus, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if key == "tab" {
            if self.overflow_open {
                self.overflow_open = false;
                cx.notify();
            }
            return;
        }
        match key {
            "enter" | "space" => {
                if !self.overflow_open {
                    self.open_overflow(cx);
                } else {
                    let actions = self.overflow_actions();
                    if let Some(action) = actions
                        .get(self.overflow_cursor)
                        .filter(|action| action.enabled)
                    {
                        self.open_review_action(action.action.clone(), cx);
                    } else if self.overflow_cursor >= actions.len() {
                        self.overflow_cursor = 0;
                    }
                }
                cx.stop_propagation();
            }
            "down" | "right" | "up" | "left" | "home" | "end" => {
                if !self.overflow_open {
                    self.open_overflow(cx);
                } else {
                    let actions = self.overflow_actions();
                    if actions.is_empty() {
                        return;
                    }
                    self.overflow_cursor = match key {
                        "down" | "right" => (self.overflow_cursor + 1).min(actions.len() - 1),
                        "up" | "left" => self.overflow_cursor.saturating_sub(1),
                        "home" => 0,
                        "end" => actions.len() - 1,
                        _ => self.overflow_cursor,
                    };
                    cx.notify();
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// The task rail's keys: arrows step, Home/End jump. The screen owns them
    /// because it owns the rail's focus. The file rail and the review overflow
    /// trigger own their keys on their own focus handles and stop propagation.
    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.overflow_open {
            self.overflow_open = false;
            window.focus(&self.overflow_focus, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(key) = list_nav::list_key(event) else {
            return;
        };
        let numbers = self.task_numbers();
        let Some(last) = numbers.len().checked_sub(1) else {
            return;
        };
        let current = self
            .cursor
            .and_then(|number| numbers.iter().position(|candidate| *candidate == number))
            .unwrap_or(0);
        let next = match key {
            ListKey::Up | ListKey::Left => current.saturating_sub(1),
            ListKey::Down | ListKey::Right => (current + 1).min(last),
            ListKey::PageUp => current.saturating_sub(list_nav::DEFAULT_PAGE),
            ListKey::PageDown => (current + list_nav::DEFAULT_PAGE).min(last),
            ListKey::Home => 0,
            ListKey::End => last,
            // Nothing behind the cursor to open: the panel is already there.
            ListKey::Enter | ListKey::Menu => return,
        };
        if next != current {
            self.select_task(numbers[next], cx);
        }
        cx.stop_propagation();
    }

    /// The changes rail's two groups: the conflicts the run recorded, then the
    /// rest of the branch's files (§6: Conflicts first, then Changed).
    fn rail_rows(&self) -> (Vec<RailRow>, Vec<RailRow>) {
        let files: &[FileChange] = self.diff.as_ref().map_or(&[], |diff| &diff.files);
        let mut used: BTreeSet<usize> = BTreeSet::new();
        let mut conflicts = Vec::new();
        for path in &self.conflicts {
            match files.iter().position(|file| &file.path == path) {
                Some(index) => {
                    used.insert(index);
                    conflicts.push(self.rail_row(index, &files[index], "C"));
                }
                None => conflicts.push(RailRow {
                    path: path.clone(),
                    file_index: None,
                    letter: "C",
                    added: 0,
                    removed: 0,
                    binary: false,
                }),
            }
        }
        for (index, file) in files.iter().enumerate() {
            if file.status == FileStatus::Unmerged && !used.contains(&index) {
                used.insert(index);
                conflicts.push(self.rail_row(index, file, "U"));
            }
        }
        let changed = files
            .iter()
            .enumerate()
            .filter(|(index, _)| !used.contains(index))
            .map(|(index, file)| self.rail_row(index, file, file.status.letter()))
            .collect();
        (conflicts, changed)
    }

    fn rail_row(&self, index: usize, file: &FileChange, letter: &'static str) -> RailRow {
        RailRow {
            path: file.path.clone(),
            file_index: Some(index),
            letter,
            added: file.added,
            removed: file.removed,
            binary: file.binary,
        }
    }

    /// How many files conflict: the record's paths plus any unmerged file.
    fn conflict_count(&self) -> usize {
        let (conflicts, _) = self.rail_rows();
        conflicts.len()
    }

    // ---- rendering ---------------------------------------------------------

    fn render_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(run) = self.run.clone() else {
            return state_line("No run is open.", "flow-diff-no-run");
        };
        if run.run.task_rows.is_empty() {
            let empty = EmptyState::no_tasks();
            let bar = self.render_review_bar(cx);
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .min_h_0()
                .w_full()
                .child(bar)
                .child(empty_block(
                    "icons/icon-task.svg",
                    empty.title,
                    &empty.detail,
                    "flow-diff-empty-tasks",
                ))
                .into_any_element();
        }
        let narrow = f32::from(window.bounds().size.width) < theme::NARROW_WINDOW_WIDTH;
        let cards = self.cards();
        let task_rail = self.render_task_rail(&cards, cx);
        let review_bar = self.render_review_bar(cx);
        let attempt_compare = self.render_attempt_compare(cx);
        let head = self.render_head(&run, cx);
        let (conflicts, changed) = self.rail_rows();
        // A rail with nothing in it is a 320-px column saying what the path bar
        // already says; the diff takes the whole width until a file arrives.
        let rail_empty =
            conflicts.is_empty() && changed.is_empty() && self.findings.is_empty() && !self.loading;
        let rail = (!rail_empty).then(|| self.render_rail(narrow, cx));
        let bar = self.render_conflict_bar();
        let path_bar = self.render_path_bar(cx);
        let body = self.render_diff_body(window, cx);
        let pane = div()
            .id("flow-diff-pane")
            .debug_selector(|| "flow-diff-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(path_bar)
            .child(body);
        let mut row = div()
            .flex()
            .flex_row()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0();
        if let Some(rail) = rail {
            row = row.child(rail);
        }
        row = row.child(pane);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            .child(task_rail)
            .child(review_bar)
            .child(head)
            .children(bar)
            .children(attempt_compare)
            .child(row)
            .into_any_element()
    }

    /// The compact Attempt history strip: one quiet summary line by default
    /// so the diff leads the screen. Expanding reveals step chips (only for
    /// steps that have a record) and either a single latest-attempt summary
    /// or a previous/latest comparison, with raw output behind a toggle.
    fn render_attempt_compare(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let step_ids: Vec<String> = self
            .attempt_steps
            .iter()
            .filter(|step| step.has_record)
            .map(|step| step.id.clone())
            .collect();
        if step_ids.is_empty() {
            return None;
        }
        let selected = self
            .attempt_step
            .as_deref()
            .filter(|id| step_ids.iter().any(|candidate| candidate == id))
            .map(str::to_owned)
            .unwrap_or_else(|| step_ids[0].clone());
        let compare = self.attempts.get(&selected);
        let summary = compare
            .map(changes_model::attempt_summary_line)
            .unwrap_or_else(|| format!("{selected} · no attempt record"));
        let expanded = self.attempts_expanded;

        let toggle_label = if expanded {
            "Hide attempt history"
        } else {
            "Show attempt history"
        };
        let toggle_a11y = format!("{toggle_label}: {summary}");
        let header = div()
            .flex()
            .items_center()
            .min_w(px(0.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(5.))
            .child(
                div()
                    .id("flow-attempt-toggle")
                    .debug_selector(|| "flow-attempt-toggle".into())
                    .a11y_button(toggle_a11y)
                    .aria_expanded(expanded)
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .test_support()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .rounded(px(4.))
                    .hover(|style| style.bg(theme::raised()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.attempts_expanded = !this.attempts_expanded;
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.attempts_expanded = !this.attempts_expanded;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(10.))
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_muted())
                            .child(if expanded { "▾" } else { "▸" }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_label()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_dim())
                            .child("Attempt history"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_muted())
                            .child(summary),
                    ),
            );

        let mut root = div()
            .id("flow-attempt-compare")
            .debug_selector(|| "flow-attempt-compare".into())
            .flex_shrink_0()
            .w_full()
            .min_w(px(0.))
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::hairline())
            .flex()
            .flex_col()
            .child(header);

        if !expanded {
            return Some(root.into_any_element());
        }

        let mut chips = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w(px(0.))
            .flex_wrap();
        for id in &step_ids {
            let selector = format!("flow-attempt-step-{}", sanitize(id));
            let is_selected = selected == *id;
            let label = format!("Show attempt record for step {id}");
            let click_label = id.clone();
            let key_label = id.clone();
            chips = chips.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_button(label)
                    .aria_selected(is_selected)
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .test_support()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if is_selected {
                        theme::accent()
                    } else {
                        theme::hairline()
                    })
                    .when(is_selected, |chip| chip.bg(theme::raised()))
                    .when(!is_selected, |chip| {
                        chip.hover(|style| style.bg(theme::raised()))
                    })
                    .text_size(px(theme::font_row_meta()))
                    .text_color(if is_selected {
                        theme::text()
                    } else {
                        theme::text_muted()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.attempt_step = Some(click_label.clone());
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.attempt_step = Some(key_label.clone());
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(id.clone()),
            );
        }

        let has_output = compare
            .and_then(|compare| {
                compare
                    .previous
                    .record()
                    .into_iter()
                    .chain(compare.current.record())
                    .find(|record| {
                        record
                            .output
                            .as_deref()
                            .is_some_and(|out| !out.trim().is_empty())
                    })
                    .cloned()
            })
            .is_some();

        let body: AnyElement = match compare {
            Some(compare) => match (compare.previous.record(), compare.current.record()) {
                (Some(previous), Some(current)) => div()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    .min_w(px(0.))
                    .child(attempt_record_card(
                        "Previous attempt",
                        "flow-attempt-previous",
                        previous,
                        self.attempt_output_open,
                    ))
                    .child(attempt_record_card(
                        "Latest attempt",
                        "flow-attempt-current",
                        current,
                        self.attempt_output_open,
                    ))
                    .into_any_element(),
                (None, Some(current)) => attempt_record_card(
                    "Latest attempt",
                    "flow-attempt-current",
                    current,
                    self.attempt_output_open,
                ),
                (Some(previous), None) => attempt_record_card(
                    "Latest attempt",
                    "flow-attempt-current",
                    previous,
                    self.attempt_output_open,
                ),
                (None, None) => quiet_line("No attempt record for this step yet."),
            },
            None => quiet_line("No attempt record for this step yet."),
        };

        let mut details = div()
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pb(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(chips);
        if has_output {
            details = details.child(
                div()
                    .id("flow-attempt-output-toggle")
                    .debug_selector(|| "flow-attempt-output-toggle".into())
                    .a11y_button(if self.attempt_output_open {
                        "Hide output"
                    } else {
                        "Show output"
                    })
                    .aria_expanded(self.attempt_output_open)
                    .tab_index(0)
                    .test_support()
                    .flex_shrink_0()
                    .self_start()
                    .cursor_pointer()
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::accent_ink())
                    .hover(|style| style.text_color(theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.attempt_output_open = !this.attempt_output_open;
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.attempt_output_open = !this.attempt_output_open;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(if self.attempt_output_open {
                        "Hide output"
                    } else {
                        "Show output"
                    }),
            );
        }
        details = details.child(
            div()
                .id("flow-attempt-compare-body")
                .flex()
                .flex_col()
                .min_w(px(0.))
                .max_h(px(theme::scaled(240.)))
                .overflow_y_scroll()
                .child(body),
        );

        root = root.child(details);
        Some(root.into_any_element())
    }

    /// The horizontal task rail: one real card per task, above the selected
    /// task's head and the diff.
    fn render_task_rail(&self, cards: &[TaskCard], cx: &mut Context<Self>) -> AnyElement {
        let mut rail = div()
            .id("flow-changes-rail")
            .debug_selector(|| "flow-changes-rail".into())
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(10.))
            .overflow_x_scroll()
            .track_scroll(&self.task_rail_scroll)
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::hairline());
        for card in cards {
            rail = rail.child(self.render_task_card(card, cx));
        }
        rail.into_any_element()
    }

    /// One task card: number, title, progress, intent and file count/diffstat.
    fn render_task_card(&self, card: &TaskCard, cx: &mut Context<Self>) -> AnyElement {
        let number = card.number;
        let selector = format!("flow-changes-task-{number:02}");
        let progress_selector = format!("flow-changes-task-progress-{number:02}");
        let stats_selector = format!("flow-changes-task-stats-{number:02}");
        let selected = card.selected;
        let progress = card.progress_label();
        let stats = card.stats_label();
        let skipped = card.skipped.clone();
        let intent = skipped
            .clone()
            .map(|reason| format!("skipped: {reason}"))
            .or_else(|| card.intent.clone())
            .unwrap_or_else(|| "—".to_owned());
        let label = match &skipped {
            Some(reason) => format!(
                "task {number:02} {} ({progress}, {stats}, skipped: {reason})",
                card.title
            ),
            None => format!("task {number:02} {} ({progress}, {stats})", card.title),
        };
        let title = card.title.clone();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_option(label, selected)
            .flex_shrink_0()
            .cursor_pointer()
            .w(px(theme::scaled(TASK_CARD_WIDTH)))
            .h(px(theme::scaled(TASK_CARD_HEIGHT)))
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::hairline()
            })
            .when(selected, |card| card.bg(theme::raised()))
            .when(!selected, |card| {
                card.bg(theme::panel())
                    .hover(|style| style.bg(theme::raised()))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.select_task(number, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w(px(0.))
                    .gap(px(8.))
                    .child(task_chip(number, Some(card.status)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .debug_selector(move || progress_selector.clone())
                            .flex_shrink_0()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(progress_color(card.progress))
                            .child(progress),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .line_clamp(2)
                    .child(intent),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        div()
                            .debug_selector(move || stats_selector.clone())
                            .child(task_stats_text(card.stats)),
                    ),
            )
            .into_any_element()
    }

    /// The review bar beneath the task rail: the honest state, the host's
    /// eligibility-backed actions, the selected task's scope and one helper.
    fn render_review_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let bar = self.review_bar();
        let word = bar.state.word();
        let (hue, glyph) = match bar.state {
            ReviewBarState::Landed => (theme::ADD, "icons/icon-check.svg"),
            ReviewBarState::Closed => (theme::text_muted(), "icons/icon-minus.svg"),
            ReviewBarState::OpenResult | ReviewBarState::Held => {
                (theme::CHANGES, "icons/icon-shield.svg")
            }
            ReviewBarState::Review => (theme::accent_ink(), "icons/icon-arc.svg"),
            ReviewBarState::Waiting => (theme::CHANGES, "icons/icon-shield.svg"),
            ReviewBarState::Unavailable => (theme::DANGER, "icons/icon-help.svg"),
        };
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(glyph, px(theme::icon_small()), hue))
                    .child(
                        div()
                            .id("flow-review-state")
                            .debug_selector(|| "flow-review-state".into())
                            .role(Role::Status)
                            .aria_label(word)
                            .test_support()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hue)
                            .child(word),
                    ),
            )
            .child(div().flex_1());
        if let Some(scope) = &bar.scope {
            row = row.child(
                div()
                    .id("flow-review-scope")
                    .debug_selector(|| "flow-review-scope".into())
                    .role(Role::Status)
                    .aria_label(scope.clone())
                    .test_support()
                    .flex_shrink_0()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(scope.clone()),
            );
        }
        for action in &bar.actions {
            row = row.child(self.render_bar_action(action, cx));
        }
        if !bar.overflow.is_empty() {
            let was_open = self.overflow_open;
            let recorded = Rc::clone(&self.overflow_anchor);
            let trigger = div()
                .id("flow-review-overflow")
                .debug_selector(|| "flow-review-overflow".into())
                .role(Role::Button)
                .aria_label("More review actions")
                .aria_expanded(was_open)
                .aria_keyshortcuts("Enter Space")
                .test_support()
                .track_focus(&self.overflow_focus)
                .tab_stop(true)
                .focus_visible(|style| style.bg(theme::raised()))
                .flex_shrink_0()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .h(shell::control_height())
                .px(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::line_strong())
                .bg(theme::panel())
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .hover(|style| style.bg(theme::raised()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_prepaint(move |bounds, _, _| {
                    *recorded.borrow_mut() = Some(bounds);
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.overflow_open {
                        this.close_overflow(cx);
                    } else {
                        this.open_overflow(cx);
                    }
                    window.focus(&this.overflow_focus, cx);
                    cx.notify();
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.handle_overflow_key(event, window, cx);
                }))
                .child("⋯");
            let mut slot = div()
                .debug_selector(|| "flow-review-overflow-slot".into())
                .relative()
                .flex()
                .items_center()
                .child(trigger);
            let anchor = *self.overflow_anchor.borrow();
            if self.overflow_open
                && let Some(anchor) = anchor
            {
                let menu = self.render_overflow_menu(&bar.overflow, cx);
                slot = slot.child(
                    deferred(
                        anchored()
                            .anchor(Anchor::TopRight)
                            .position(point(
                                anchor.right(),
                                anchor.bottom() + px(theme::scaled(4.)),
                            ))
                            .snap_to_window_with_margin(px(theme::scaled(8.)))
                            .child(menu),
                    )
                    .with_priority(1),
                );
            }
            row = row.child(slot);
        }
        let mut bar_div = div()
            .id("flow-review-bar")
            .debug_selector(|| "flow-review-bar".into())
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(10.))
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::hairline())
            .child(row)
            .child(
                div()
                    .id("flow-review-helper")
                    .debug_selector(|| "flow-review-helper".into())
                    .role(Role::Status)
                    .aria_label(bar.helper.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child(bar.helper.clone()),
            );
        if let Some(note) = self.delta.as_ref().and_then(ReviewDelta::review_bar_note) {
            bar_div = bar_div.child(
                div()
                    .id("flow-review-delta-note")
                    .debug_selector(|| "flow-review-delta-note".into())
                    .role(Role::Status)
                    .aria_label(note.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.4))
                    .text_color(theme::text_dim())
                    .child(note),
            );
        }
        let reasons: Vec<String> = bar
            .actions
            .iter()
            .chain(bar.overflow.iter())
            .filter_map(|action| {
                action
                    .reason
                    .as_ref()
                    .map(|reason| format!("{} unavailable: {reason}", action.action.label()))
            })
            .collect();
        for (index, reason) in reasons.into_iter().enumerate() {
            let selector = format!("flow-review-reason-{index}");
            bar_div = bar_div.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .role(Role::Status)
                    .aria_label(reason.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_dim())
                    .child(reason),
            );
        }
        bar_div.into_any_element()
    }

    /// One bar button: a filled primary for Approve result, quiet chips for
    /// the task actions. A refused supported action stays disabled with the
    /// engine's reason in its tooltip and in the bar's reason lines.
    fn render_bar_action(&self, action: &BarAction, cx: &mut Context<Self>) -> AnyElement {
        let selector = match &action.action {
            ReviewAction::ApproveResultOpen { .. } | ReviewAction::ApproveResultHeld => {
                "flow-review-approve"
            }
            ReviewAction::HoldResultOpen { .. } => "flow-review-hold",
            ReviewAction::RequestChanges { .. } => "flow-review-request",
            ReviewAction::RestartFromCode { .. } => "flow-review-restart",
            ReviewAction::RestoreLastGood { .. } => "flow-review-restore",
            ReviewAction::SkipTask { .. } => "flow-review-skip",
            ReviewAction::RerunFromStep { .. } => "flow-review-rerun",
        };
        let enabled = action.enabled;
        let action_for_click = action.action.clone();
        let activate = cx.listener(move |this, _: &(), _window, cx| {
            if !enabled {
                return;
            }
            this.open_review_action(action_for_click.clone(), cx);
        });
        let mut wrapper = div()
            .id(selector)
            .debug_selector(move || selector.into())
            .flex_shrink_0()
            .child(review_button_action(
                format!("{selector}-button"),
                action.action.label(),
                action.action.is_approve().then(theme::accent),
                enabled,
                move |window, cx| {
                    activate(&(), window, cx);
                },
            ));
        if let Some(reason) = &action.reason {
            wrapper = wrapper.tooltip(tooltip_text(reason.clone()));
        }
        wrapper.into_any_element()
    }

    /// The overflow menu: Restore last good, enabled or disabled with the
    /// engine's reason.
    fn render_overflow_menu(
        &mut self,
        actions: &[BarAction],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cursor = self.overflow_cursor;
        let mut menu = controls::popover_card()
            .id("flow-review-overflow-menu")
            .debug_selector(|| "flow-review-overflow-menu".into())
            .role(Role::Menu)
            .aria_label("Review actions")
            .min_w(px(theme::scaled(240.)))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.overflow_open = false;
                cx.notify();
            }));
        for (index, action) in actions.iter().enumerate() {
            let selector = match &action.action {
                ReviewAction::RestoreLastGood { .. } => "flow-review-restore",
                ReviewAction::SkipTask { .. } => "flow-review-skip",
                ReviewAction::RerunFromStep { .. } => "flow-review-rerun",
                _ => "flow-review-more-action",
            };
            let enabled = action.enabled;
            let action_for_click = action.action.clone();
            let click = cx.listener(move |this, _, _window, cx| {
                this.overflow_cursor = index;
                if !enabled {
                    return;
                }
                this.overflow_open = false;
                this.open_review_action(action_for_click.clone(), cx);
            });
            let row = controls::menu_row(
                SharedString::from(format!("{selector}-row")),
                action.action.label(),
                None,
                false,
                theme::font_control(),
                click,
            );
            let selected = cursor == index;
            let accessible = match &action.reason {
                Some(_) if !enabled => {
                    // The reason is painted once below the label; do not
                    // repeat the paragraph in tooltip, name and description.
                    format!("{}, unavailable", action.action.label())
                }
                _ => action.action.label().to_owned(),
            };
            let mut item = div()
                .id(selector)
                .debug_selector(move || selector.into())
                .w_full()
                .role(Role::MenuItem)
                .aria_label(accessible)
                .aria_selected(selected)
                .test_support()
                .when(selected, |item| item.bg(theme::raised()))
                .child(row);
            if !enabled {
                item = item.opacity(0.55);
            }
            if let Some(reason) = &action.reason
                && !enabled
            {
                let reason_text = reason.clone();
                let reason_selector = format!("{selector}-reason");
                item = item.child(
                    div()
                        .id(SharedString::from(reason_selector.clone()))
                        .debug_selector(move || reason_selector.clone())
                        .role(Role::Status)
                        .aria_label(reason_text.clone())
                        .test_support()
                        .px(px(10.))
                        .pb(px(6.))
                        .text_size(px(theme::font_sub()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_muted())
                        .child(reason_text),
                );
            }
            menu = menu.child(item);
        }
        menu.into_any_element()
    }

    /// Build the shared confirmation request from the current reading.
    fn review_modal_request(&self, action: ReviewAction) -> Option<ReviewModalRequest> {
        let run = self.run.as_ref()?;
        Some(ReviewModalRequest {
            key: run.run.key.clone(),
            action,
            eligibility: self
                .eligibility
                .as_ref()
                .and_then(|result| result.as_ref().ok().cloned()),
            held_eligibility: self
                .held_eligibility
                .as_ref()
                .and_then(|result| result.as_ref().ok().cloned()),
            rerun_eligibility: None,
            stats: self.stats.clone(),
            branches: self.branches.clone(),
        })
    }

    /// Open the shared confirmation in the window for `action`.
    fn open_review_action(&mut self, action: ReviewAction, cx: &mut Context<Self>) {
        self.overflow_open = false;
        let Some(request) = self.review_modal_request(action) else {
            return;
        };
        // The window owns the history push and focus; it drains this on the
        // next frame, where it has both the real window and the scanned run.
        self.pending_modal = Some(request);
        cx.notify();
    }

    /// The 320 changes rail: Conflicts first, then Changed, each a group head
    /// and its 34-high rows.
    fn render_rail(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let (conflicts, changed) = self.rail_rows();
        let mut list = div().flex().flex_col().w_full().py(px(4.));
        let mut findings_section = div()
            .id("flow-findings-rail")
            .debug_selector(|| "flow-findings-rail".into())
            .flex()
            .flex_col()
            .w_full()
            .child(group_head(
                "Findings",
                self.findings.len(),
                theme::accent_ink(),
                theme::text_muted(),
                "flow-diff-group-findings",
            ));
        if self.findings.is_empty() {
            findings_section = findings_section.child(
                div()
                    .px(px(theme::scaled(shell::DETAIL_PADDING)))
                    .py(px(8.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(if self.delta.is_none() {
                        "Reading the review record…"
                    } else {
                        "No findings recorded in `findings/` or the review artifacts."
                    }),
            );
        } else {
            for finding in &self.findings {
                findings_section = findings_section.child(self.render_finding_row(finding, cx));
            }
        }
        list = list.child(findings_section);
        if !conflicts.is_empty() {
            list = list.child(group_head(
                "Conflicts",
                conflicts.len(),
                theme::DANGER,
                theme::DANGER,
                "flow-diff-group-conflicts",
            ));
            for row in &conflicts {
                list = list.child(self.render_rail_row(row, narrow, true, cx));
            }
        }
        if !changed.is_empty() {
            list = list.child(group_head(
                "Changed",
                changed.len(),
                theme::text_dim(),
                theme::text_muted(),
                "flow-diff-group-changed",
            ));
            for row in &changed {
                list = list.child(self.render_rail_row(row, narrow, false, cx));
            }
        }
        if conflicts.is_empty() && changed.is_empty() {
            list = list.child(
                div()
                    .px(px(theme::scaled(shell::DETAIL_PADDING)))
                    .py(px(10.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(if self.loading {
                        "Reading the branch…"
                    } else {
                        "No files changed"
                    }),
            );
        }
        div()
            .id("flow-diff-rail")
            .debug_selector(|| "flow-diff-rail".into())
            .flex_shrink_0()
            .w(px(theme::scaled(if narrow {
                theme::CHANGES_RAIL_NARROW
            } else {
                theme::CHANGES_RAIL_WIDTH
            })))
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .border_r_1()
            .border_color(theme::hairline())
            .track_focus(&self.files_focus)
            .tab_stop(true)
            .focus_visible(|style| style.border_color(theme::accent()))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_files_key(event, window, cx);
            }))
            .child(
                div()
                    .id("flow-diff-files")
                    .debug_selector(|| "flow-diff-files".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.files_scroll)
                    .child(list),
            )
            .into_any_element()
    }

    /// One findings-rail row: source metadata, file/line/round when the record
    /// has them, and the note text. Clicking opens its task and file/diff.
    fn render_finding_row(&self, finding: &Finding, cx: &mut Context<Self>) -> AnyElement {
        let selector = format!("flow-finding-{}", finding.id);
        let label = finding.label();
        let meta = finding.meta();
        let task = finding.task;
        let note = finding
            .note
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut meta_parts = Vec::new();
        meta_parts.push(finding.origin.word().to_owned());
        if let Some(round) = finding.round_label() {
            meta_parts.push(round);
        }
        if let Some(task) = task {
            meta_parts.push(format!("task {task:02}"));
        }
        if let Some(location) = finding.location() {
            meta_parts.push(location);
        }
        if let Some(disposition) = &finding.disposition {
            meta_parts.push(format!("recorded disposition: {disposition}"));
        }
        if !meta.is_empty() {
            meta_parts.push(meta);
        }
        let meta = meta_parts.join(" · ");
        let row_selector = selector.clone();
        let accessible = label.clone();
        let finding_for_click = finding.clone();
        let finding_for_key = finding.clone();
        let selected = finding
            .task
            .is_some_and(|number| self.cursor == Some(number))
            && finding
                .file
                .as_deref()
                .is_some_and(|path| self.selected_file.as_deref() == Some(path));
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || row_selector.clone())
            .a11y_button(accessible)
            .aria_selected(selected)
            .test_support()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .cursor_pointer()
            .w_full()
            .min_h(px(theme::scaled(FINDING_ROW_HEIGHT)))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(6.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.))
            .border_l_3()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::surface()
            })
            .when(selected, |row| row.bg(theme::raised()))
            .when(!selected, |row| row.hover(|style| style.bg(theme::panel())))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.files_focus, cx);
                this.select_finding(finding_for_click.clone(), cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.select_finding(finding_for_key.clone(), cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(theme::font_row_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if selected {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child(meta),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .line_clamp(2)
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child(if note.is_empty() {
                        format!("{} (no note text)", finding.origin.file())
                    } else {
                        note
                    }),
            )
            .into_any_element()
    }

    /// One 34-high changes row: status letter, name, folder, `+/−`.
    fn render_rail_row(
        &self,
        row: &RailRow,
        narrow: bool,
        conflict: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_file.as_deref() == Some(row.path.as_str());
        let cursor = self.file_cursor.as_deref() == Some(row.path.as_str());
        let selector = match (row.file_index, conflict) {
            (Some(index), _) => format!("flow-diff-file-{index}"),
            (None, true) => format!("flow-diff-conflict-{}", sanitize(&row.path)),
            (None, false) => format!("flow-diff-file-{}", sanitize(&row.path)),
        };
        let name = file_name(&row.path);
        let folder = folder_of(&row.path);
        let path = row.path.clone();
        let ink = if selected {
            theme::text()
        } else {
            theme::text_dim()
        };
        let mut line = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_button(format!(
                "{} {} +{} −{}",
                row.letter, row.path, row.added, row.removed
            ))
            .cursor_pointer()
            .w_full()
            .h(px(theme::scaled(RAIL_ROW_HEIGHT)))
            // the head's text sits at DETAIL_PADDING; the row's 3 px mark is
            // inside that edge, so the padding is three less
            .pl(px(theme::scaled(shell::DETAIL_PADDING - 3.)))
            .pr(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .border_l_3()
            .border_color(if selected {
                theme::accent()
            } else if cursor {
                theme::line_strong()
            } else {
                theme::surface()
            })
            .when(selected || cursor, |row| row.bg(theme::raised()))
            .when(!selected && !cursor, |row| {
                row.hover(|style| style.bg(theme::panel()))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.files_focus, cx);
                this.select_file(path.clone(), cx);
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(letter_color(row.letter))
                    .child(row.letter),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_control()))
                    .text_color(ink)
                    .child(name),
            );
        if !narrow && !folder.is_empty() {
            line = line.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::text_muted())
                    .child(folder),
            );
        }
        let mut counts = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .font_family(theme::code_font())
            .text_size(px(theme::font_mono_meta()))
            .font_weight(FontWeight::MEDIUM);
        if row.binary {
            counts = counts.child(div().text_color(theme::text_muted()).child("binary"));
        } else {
            if row.added > 0 {
                counts = counts.child(
                    div()
                        .text_color(theme::ADD)
                        .child(format!("+{}", row.added)),
                );
            }
            if row.removed > 0 {
                counts = counts.child(
                    div()
                        .text_color(theme::DANGER)
                        .child(format!("−{}", row.removed)),
                );
            }
        }
        line.child(div().flex_1()).child(counts).into_any_element()
    }

    /// The task column's head: the task chip, its title, the state pill,
    /// `Copy branch`, and the branch/sub counts under it.
    fn render_head(&self, run: &ScreenRun, cx: &mut Context<Self>) -> AnyElement {
        let task = self.selected_task();
        let number = self.cursor.unwrap_or(0);
        let title = task.map_or_else(|| "No task selected".to_owned(), |task| task.title.clone());
        let status = task.map(|task| task.status);
        let mut title_row = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(10.))
            .child(task_chip(number, status))
            .child(
                div()
                    .debug_selector(|| "flow-diff-title".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.3))
                    .text_color(theme::text())
                    .child(title),
            );
        if let Some(status) = status {
            title_row = title_row.child(state_pill(status));
        }
        if run.driving {
            title_row = title_row.child(
                div()
                    .id("flow-diff-driving")
                    .debug_selector(|| "flow-diff-driving".into())
                    .role(gpui::Role::Status)
                    .aria_label("The engine is driving this run")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(motion::spinner(
                        "flow-diff-driving-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::BEHIND,
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::BEHIND)
                            .child("Running"),
                    ),
            );
        }
        title_row = title_row.child(self.render_copy_branch(cx));
        if self.loading && self.diff.is_none() {
            title_row = title_row.child(spinner_line(
                "flow-diff-head-spinner",
                "Loading the task's branch…",
            ));
        }

        let sub = self.render_head_sub();
        div()
            .id("flow-diff-head")
            .debug_selector(|| "flow-diff-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .pb(px(12.))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline())
            .child(title_row)
            .child(sub)
            .into_any_element()
    }

    /// The head's sub line: `branch → base`, the counts and the files.
    fn render_head_sub(&self) -> AnyElement {
        let (branch, base, added, removed, files) = match &self.diff {
            Some(diff) => (
                diff.branch.clone(),
                diff.base.clone(),
                diff.files.iter().map(|file| file.added).sum::<usize>(),
                diff.files.iter().map(|file| file.removed).sum::<usize>(),
                diff.files.len(),
            ),
            None => ("—".to_owned(), BASE_BRANCH.to_owned(), 0, 0, 0),
        };
        let commits = self.diff.as_ref().map(|diff| diff.commits).unwrap_or(0);
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_muted())
            .child(
                div()
                    .id("flow-diff-branch-label")
                    .debug_selector(|| "flow-diff-branch".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::code_font())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_dim())
                    .tooltip(tooltip_text(branch.clone()))
                    .child(branch),
            )
            .child(div().text_color(theme::line_strong()).child("→"))
            .child(
                div()
                    .debug_selector(|| "flow-diff-base".into())
                    .font_family(theme::code_font())
                    .text_color(theme::text_dim())
                    .child(base),
            )
            .child(
                div()
                    .font_family(theme::code_font())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::ADD)
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .font_family(theme::code_font())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::DANGER)
                    .child(format!("−{removed}")),
            )
            .child(
                div()
                    .debug_selector(|| "flow-diff-task-file-count".into())
                    .child(crate::ui::plural(files, "file")),
            )
            .child(
                div()
                    .debug_selector(|| "flow-diff-commits".into())
                    .font_family(theme::code_font())
                    .child(crate::ui::plural(commits, "commit")),
            )
            .into_any_element()
    }

    /// `Copy branch`, the head's one plain action.
    fn render_copy_branch(&self, cx: &mut Context<Self>) -> AnyElement {
        let branch = self
            .diff
            .as_ref()
            .map(|diff| diff.branch.clone())
            .filter(|branch| !branch.is_empty());
        let copyable = branch.clone();
        div()
            .id("flow-diff-copy-branch")
            .debug_selector(|| "flow-diff-copy-branch".into())
            .a11y_button("Copy the branch name")
            .flex_shrink_0()
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(6.))
            .text_size(px(theme::font_control()))
            .text_color(theme::accent_ink())
            .when(branch.is_none(), |button| button.opacity(0.45))
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |_, _, _, cx| {
                if let Some(branch) = &copyable {
                    cx.write_to_clipboard(ClipboardItem::new_string(branch.clone()));
                }
            }))
            .child(icon(
                "icons/icon-branch.svg",
                px(theme::icon_small()),
                theme::accent_ink(),
            ))
            .child("Copy branch")
            .into_any_element()
    }

    /// The 44 conflict bar, under the cards and above the path bar, only when
    /// files conflict.
    fn render_conflict_bar(&self) -> Option<AnyElement> {
        let count = self.conflict_count();
        if count == 0 {
            return None;
        }
        let total = self.diff.as_ref().map_or(count, |diff| diff.files.len());
        let total = total.max(count);
        let base = self
            .diff
            .as_ref()
            .map_or_else(|| BASE_BRANCH.to_owned(), |diff| diff.base.clone());
        let line = if total == 1 {
            format!("1 of 1 file conflicts with {base}")
        } else {
            format!("{count} of {total} files conflict with {base}")
        };
        Some(
            div()
                .id("flow-diff-conflict-bar")
                .debug_selector(|| "flow-diff-conflict-bar".into())
                .flex_shrink_0()
                .h(px(theme::scaled(CONFLICT_BAR_HEIGHT)))
                .px(px(theme::scaled(shell::DETAIL_PADDING)))
                .flex()
                .items_center()
                .gap(px(10.))
                .border_t_1()
                .border_color(theme::hairline())
                .bg(palette::DIFF_DEL_BG)
                .child(icon(
                    "icons/icon-close.svg",
                    px(theme::icon_small()),
                    theme::DANGER,
                ))
                .child(
                    div()
                        .debug_selector(|| "flow-diff-conflict-count".into())
                        .text_size(px(theme::font_control()))
                        .text_color(theme::DANGER)
                        .child(line),
                )
                .child(div().flex_1())
                .child(icon(
                    "icons/icon-shield.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .debug_selector(|| "flow-diff-conflict-answer".into())
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_dim())
                        .child("Answer the run on the Run tab"),
                )
                .into_any_element(),
        )
    }

    /// The diff's 44 path bar: the selected file, its counts, Unified|Split and
    /// Wrap.
    fn render_path_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected_rail_row();
        let mut bar = div()
            .id("flow-diff-path-bar")
            .debug_selector(|| "flow-diff-path-bar".into())
            .flex_shrink_0()
            .h(px(theme::scaled(PATH_BAR_HEIGHT)))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .flex()
            .items_center()
            .gap(px(10.))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline());
        match selected {
            Some(row) => {
                bar = bar
                    .child(
                        div()
                            .debug_selector(|| "flow-diff-status".into())
                            .w(px(14.))
                            .flex_shrink_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(letter_color(row.letter))
                            .child(row.letter),
                    )
                    .child(
                        div()
                            .debug_selector(|| "flow-diff-path".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_dim())
                            .child(row.path.clone()),
                    );
                if !row.binary {
                    bar = bar
                        .child(
                            div()
                                .debug_selector(|| "flow-diff-adds".into())
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_mono_meta()))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ADD)
                                .child(format!("+{}", row.added)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "flow-diff-dels".into())
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_mono_meta()))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::DANGER)
                                .child(format!("−{}", row.removed)),
                        );
                }
            }
            None => {
                bar = bar.child(
                    div()
                        .debug_selector(|| "flow-diff-path".into())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text_muted())
                        .child("No files changed"),
                );
            }
        }
        if self.loading && self.diff.is_none() {
            bar = bar.child(spinner_line(
                "flow-diff-pane-spinner",
                "Reading the branch…",
            ));
        }
        bar.child(self.render_mode_toggle(cx))
            .child(self.render_wrap_toggle(cx))
            .into_any_element()
    }

    /// The 34-high `Unified | Split` segment trough.
    fn render_mode_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let split = self.mode == DiffMode::Split;
        div()
            .id("flow-diff-mode")
            .debug_selector(|| "flow-diff-mode".into())
            .flex_shrink_0()
            .h(px(shell::scaled(TOGGLE_HEIGHT)))
            .p(px(3.))
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded(px(8.))
            .bg(theme::well())
            .child(self.mode_segment(
                "Unified",
                !split,
                DiffMode::Unified,
                "flow-diff-mode-unified",
                cx,
            ))
            .child(self.mode_segment("Split", split, DiffMode::Split, "flow-diff-mode-split", cx))
            .into_any_element()
    }

    /// One segment of the layout toggle: picking it switches the kit's mode.
    fn mode_segment(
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
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .items_center()
            .h(px(SEGMENT_HEIGHT))
            .px(px(8.))
            .rounded(px(6.))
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
                this.set_mode(mode, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let target = match event.keystroke.key.as_str() {
                    "enter" | "space" | " " => Some(mode),
                    "left" => Some(DiffMode::Unified),
                    "right" => Some(DiffMode::Split),
                    _ => None,
                };
                if let Some(target) = target {
                    this.set_mode(target, cx);
                    cx.stop_propagation();
                }
            }))
            .child(label)
            .into_any_element()
    }

    fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.diff_scroll = DiffScrollHandles::default();
            cx.notify();
        }
    }

    fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        cx.notify();
    }

    /// The 28-high `Wrap` / `Wrap on` toggle, its pressed state announced.
    fn render_wrap_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let wrap = self.wrap;
        div()
            .id("flow-diff-wrap")
            .debug_selector(|| "flow-diff-wrap".into())
            .a11y_toggle("Wrap long diff lines", wrap)
            .tab_index(0)
            .flex_shrink_0()
            .cursor_pointer()
            .flex()
            .items_center()
            .h(px(SEGMENT_HEIGHT))
            .px(px(8.))
            .rounded(px(6.))
            .text_size(px(theme::font_row_meta()))
            .font_weight(FontWeight::MEDIUM)
            .focus_visible(|style| style.bg(theme::raised()).text_color(theme::text()))
            .when(wrap, |button| {
                button.bg(theme::raised()).text_color(theme::text())
            })
            .when(!wrap, |button| {
                button
                    .text_color(theme::text_dim())
                    .hover(|style| style.bg(theme::raised()))
            })
            .child(if wrap { "Wrap on" } else { "Wrap" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_wrap(cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.toggle_wrap(cx);
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }

    /// The diff itself: the conflict block for a conflicted file, else the
    /// kit's renderer for the selected file's patch.
    fn render_diff_body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(error) = &self.error {
            return error_line(error);
        }
        let Some(diff) = &self.diff else {
            return if self.loading {
                spinner_line("flow-diff-loading", "Loading the task's branch…")
            } else {
                quiet_center("No task selected.")
            };
        };
        if !diff.diff_available {
            if let Some(note) = diff.note.as_deref() {
                return state_line(note, "flow-diff-unavailable");
            }
            // A merged task's branch does not outlive the run: the cleanup
            // removes the worktree and deletes the branch (ADR-0021), so a done
            // task reads as landed-and-cleaned rather than as never having had
            // a branch.
            if self
                .selected_task()
                .is_some_and(|task| task.status == Status::Resolved)
            {
                return empty_block(
                    "icons/icon-check.svg",
                    "This task landed",
                    "The run's cleanup removed its worktree and deleted its branch; its commits \
                     are on the base branch.",
                    "flow-diff-branch-cleaned",
                );
            }
            let empty = EmptyState::no_files(changes_model::planned_task_count(&self.cards()));
            return empty_block(
                "icons/icon-file.svg",
                empty.title,
                &empty.detail,
                "flow-diff-empty-branch",
            );
        }
        if diff.files.is_empty() {
            if let Some(note) = diff.note.as_deref() {
                return state_line(note, "flow-diff-unavailable");
            }
            let empty = EmptyState::no_files(changes_model::planned_task_count(&self.cards()));
            return empty_block(
                "icons/icon-file.svg",
                empty.title,
                &empty.detail,
                "flow-diff-empty-changes",
            );
        }
        if diff.patch.is_empty() {
            return state_line("The branch changes no line.", "flow-diff-empty-patch");
        }
        let selected = self
            .selected_file
            .clone()
            .filter(|path| {
                diff.files.iter().any(|file| &file.path == path)
                    || self.conflicts.iter().any(|conflict| conflict == path)
            })
            .or_else(|| {
                self.conflicts
                    .first()
                    .cloned()
                    .or_else(|| diff.files.first().map(|file| file.path.clone()))
            });
        let section = selected
            .as_deref()
            .and_then(|path| patch_section(&diff.patch, path));
        if let Some(path) = &selected
            && self.conflicts.iter().any(|conflict| conflict == path)
        {
            return self.render_conflict_block(path, section.as_deref(), diff);
        }
        if selected.is_some()
            && section
                .as_deref()
                .is_none_or(|section| parse_patch_section(section).is_empty())
        {
            return state_line("This file changes no line.", "flow-diff-empty-patch");
        }
        let text = match (&section, &selected) {
            (Some(section), _) => section.as_str(),
            (None, _) => diff.patch.as_str(),
        };
        // `text_menu::attach` sizes its wrapper to content, which would
        // collapse the kit's scroller; use Station's `attach_filling` shape
        // (`ui/diff_controls.rs`): a flex-1 column carrying the menu directly.
        let menu_surface = div()
            .id("flow-diff-menu")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(render_diff_with_scroll(
                text,
                selected.as_deref(),
                DiffOptions {
                    mode: self.mode,
                    wrap: self.wrap,
                    search: None,
                },
                &self.diff_scroll,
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
        // Pinned horizontal bars live outside the kit's vertical viewport.
        // Split columns share one content width and mirror their offsets in
        // the kit, so their two bars stay in lockstep (`effective_mode` after
        // render reflects any kit fallback to unified).
        let bars = (!self.wrap).then(|| diff_scrollbars(&self.diff_scroll));
        div()
            .id("flow-diff-patch-scroll")
            .debug_selector(|| "flow-diff-patch".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(menu_surface)
            .children(bars)
            .into_any_element()
    }

    /// A conflicted file under the design's danger frame: the header, the
    /// `ours` tag over the base side's lines, the `=======` rule, then the
    /// `theirs` tag over the branch's lines.
    fn render_conflict_block(
        &self,
        path: &str,
        section: Option<&str>,
        diff: &TaskDiff,
    ) -> AnyElement {
        let lines = section.map(parse_patch_section).unwrap_or_default();
        let ours: Vec<&PatchLine> = lines
            .iter()
            .filter(|line| line.kind == PatchKind::Removed)
            .collect();
        let theirs: Vec<&PatchLine> = lines
            .iter()
            .filter(|line| line.kind == PatchKind::Added)
            .collect();
        let mut sides = div().flex().flex_col().w_full();
        for line in &ours {
            sides = sides.child(conflict_line(line.old_no, "−", &line.text, theme::DANGER));
        }
        sides = sides.child(conflict_rule());
        for line in &theirs {
            sides = sides.child(conflict_line(line.new_no, "+", &line.text, theme::ADD));
        }
        if ours.is_empty() && theirs.is_empty() {
            sides = sides.child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("The conflicting hunk is not in the branch's patch."),
            );
        }
        div()
            .id("flow-diff-conflict-block")
            .debug_selector(|| "flow-diff-conflict-block".into())
            .m(px(16.))
            .flex_1()
            .min_h_0()
            .max_h(px(theme::scaled(CONFLICT_BLOCK_MAX_HEIGHT)))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_l_3()
            .border_color(theme::DANGER)
            .bg(theme::surface())
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .bg(palette::DIFF_DEL_BG)
                    .child(icon(
                        "icons/icon-close.svg",
                        px(theme::icon_tiny()),
                        theme::DANGER,
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_label()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::DANGER)
                            .child("Merge conflict"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(path.to_owned()),
                    ),
            )
            .child(conflict_tag(
                "<<<<<<<",
                "ours",
                diff.base.clone(),
                "flow-diff-conflict-ours",
            ))
            .child(
                div()
                    .id("flow-diff-conflict-lines")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(sides),
            )
            .child(conflict_tag(
                ">>>>>>>",
                "theirs",
                diff.branch.clone(),
                "flow-diff-conflict-theirs",
            ))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(
                        "The engine aborted the merge at the conflict, so no marker text is kept: \
                         above is this file's change on the base and on the run's branch.",
                    ),
            )
            .into_any_element()
    }

    /// The rail row the path bar names, when there is one.
    fn selected_rail_row(&self) -> Option<RailRow> {
        let (conflicts, changed) = self.rail_rows();
        let selected = self.selected_file.as_ref()?;
        conflicts
            .into_iter()
            .chain(changed)
            .find(|row| &row.path == selected)
    }
}

impl Render for ChangesScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The screen is its own pane: the frame it first appears in takes the
        // keyboard, so the task rail's arrows work before the first click while
        // the keys still belong to the focused pane.
        if self.take_focus {
            self.take_focus = false;
            cx.defer_in(window, |this, window, cx| {
                window.focus(&this.focus, cx);
            });
        }
        div()
            .id("flow-diff")
            .debug_selector(|| "flow-diff".into())
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(theme::surface())
            .text_color(theme::text())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key(event, window, cx);
            }))
            .child(self.render_screen(window, cx))
    }
}

// ---- small helpers ---------------------------------------------------------

/// One changes group head: its word, its count and its hue.
fn group_head(
    label: &str,
    count: usize,
    label_color: gpui::Rgba,
    count_color: gpui::Rgba,
    selector: &'static str,
) -> AnyElement {
    div()
        .debug_selector(move || selector.to_owned())
        .flex_shrink_0()
        .h(px(theme::scaled(RAIL_GROUP_HEIGHT)))
        .pl(px(16.))
        .pr(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(theme::font_label()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(label_color)
                .child(label.to_owned()),
        )
        .child(div().flex_1())
        .child(
            div()
                .text_size(px(theme::font_row_meta()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(count_color)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// The hue a status letter takes: added/she landed take `add`, modified and
/// friends take `changes`, deleted and conflicts take `danger`.
fn letter_color(letter: &str) -> gpui::Rgba {
    match letter {
        "A" => theme::ADD,
        "M" | "R" | "T" | "?" => theme::CHANGES,
        "D" | "C" | "U" => theme::DANGER,
        _ => theme::text_muted(),
    }
}

/// The task-progress hue: planned reads as an open plan, done as landed, and
/// failed/waiting take the danger/attention colour.
fn progress_color(progress: Option<TaskProgress>) -> gpui::Rgba {
    match progress {
        Some(TaskProgress::Done) => theme::ADD,
        Some(TaskProgress::Running) => theme::BEHIND,
        Some(TaskProgress::Waiting) | Some(TaskProgress::Paused) => theme::CHANGES,
        Some(TaskProgress::Failed) => theme::DANGER,
        Some(TaskProgress::Planned) => theme::accent_ink(),
        Some(TaskProgress::Skipped) => theme::text_muted(),
        Some(TaskProgress::NotStarted) | None => theme::text_muted(),
    }
}

/// The card's real file count and `+/-` diffstat, or `—` until that task's
/// read has landed.
fn task_stats_text(stats: Option<TaskStats>) -> AnyElement {
    match stats {
        Some(stats) => div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .text_color(theme::text_dim())
                    .child(crate::ui::plural(stats.files, "file")),
            )
            .child(
                div()
                    .text_color(theme::ADD)
                    .child(format!("+{}", stats.added)),
            )
            .child(
                div()
                    .text_color(theme::DANGER)
                    .child(format!("−{}", stats.removed)),
            )
            .into_any_element(),
        None => div()
            .text_color(theme::text_muted())
            .child("—")
            .into_any_element(),
    }
}

/// The task chip: the number in mono at 12/500, its hue from the task's state.
fn task_chip(number: u32, status: Option<Status>) -> AnyElement {
    let ink = status.map_or(theme::text_dim(), task_status_color);
    div()
        .debug_selector(|| "flow-diff-task-chip".into())
        .flex_shrink_0()
        .h(px(theme::CHIP_HEIGHT))
        .min_w(px(26.))
        .px(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(theme::raised())
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .child(format!("{number:02}"))
        .into_any_element()
}

/// The task's state pill, at the head's 22 with the lane's word.
fn state_pill(status: Status) -> AnyElement {
    let hue = task_status_color(status);
    let glyph = match status {
        Status::Resolved => "icons/icon-check.svg",
        Status::Wontfix => "icons/icon-close.svg",
        Status::ReadyForAgent | Status::ReadyForHuman => "icons/icon-play.svg",
        Status::NeedsTriage | Status::NeedsInfo => "icons/icon-box.svg",
    };
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(theme::scaled(theme::PILL_HEIGHT)))
        .px(px(8.))
        .rounded_full()
        .bg(theme::tint(hue))
        .text_color(hue)
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::MEDIUM)
        .child(icon(glyph, px(theme::icon_tiny()), hue))
        .child(status.as_str().to_owned())
        .into_any_element()
}

/// The status colour the run screen's task strip uses.
fn task_status_color(status: Status) -> gpui::Rgba {
    match status {
        Status::Resolved => theme::ADD,
        Status::ReadyForAgent | Status::ReadyForHuman => theme::accent_ink(),
        Status::NeedsTriage | Status::NeedsInfo => theme::text_muted(),
        Status::Wontfix => theme::DANGER,
    }
}

/// One line of a conflict side: its number, its marker and its text.
fn conflict_line(
    number: Option<usize>,
    marker: &str,
    text: &str,
    marker_ink: gpui::Rgba,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .h(px(CONFLICT_LINE_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .child(
            div()
                .w(px(CONFLICT_GUTTER_WIDTH))
                .flex_shrink_0()
                .pr(px(10.))
                .text_right()
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(number.map(|number| number.to_string()).unwrap_or_default()),
        )
        .child(
            div()
                .w(px(CONFLICT_MARKER_WIDTH))
                .flex_shrink_0()
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(marker_ink)
                .child(marker.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .text_color(theme::text_dim())
                .child(text.to_owned()),
        )
        .into_any_element()
}

/// The 22-high `=======` rule between the two sides, on the well.
fn conflict_rule() -> AnyElement {
    div()
        .flex_shrink_0()
        .h(px(22.))
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::well())
        .border_t_1()
        .border_b_1()
        .border_color(theme::border_light())
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .text_color(theme::DANGER)
        .child("=======")
        .into_any_element()
}

/// One `<<<<<<<`/`>>>>>>>` tag: the marker, the side and the branch it names.
fn conflict_tag(
    glyph: &'static str,
    side: &'static str,
    branch: String,
    selector: &'static str,
) -> AnyElement {
    div()
        .debug_selector(move || selector.to_owned())
        .flex_shrink_0()
        .h(px(26.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(theme::DANGER)
                .opacity(0.85)
                .child(glyph),
        )
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(side),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(theme::code_font())
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child(branch),
        )
        .into_any_element()
}

/// The last path segment.
fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// The folder part of a branch path, with its trailing slash (`src/`), or an
/// empty string at the repository root.
fn folder_of(path: &str) -> String {
    match path.rfind('/') {
        Some(index) => path[..=index].to_owned(),
        None => String::new(),
    }
}

/// A path as a selector can hold it.
fn sanitize(path: &str) -> String {
    path.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect()
}

fn attempt_record_card(
    title: &'static str,
    selector: &'static str,
    record: &AttemptRecord,
    show_output: bool,
) -> AnyElement {
    let lines = changes_model::attempt_detail_lines(record);
    let mut accessible = format!("{title}: {}", lines.join(". "));
    let show_body_output = show_output
        && record
            .output
            .as_deref()
            .is_some_and(|out| !out.trim().is_empty());
    if show_body_output && let Some(output) = &record.output {
        accessible.push_str(&format!(". Output: {output}"));
    }
    let mut card = div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .role(Role::Status)
        .aria_label(accessible)
        .test_support()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .text_size(px(theme::font_row_meta()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(title),
        );
    for line in lines {
        card = card.child(
            div()
                .min_w(px(0.))
                .text_size(px(theme::font_row_meta()))
                .line_height(relative(1.4))
                .text_color(theme::text_dim())
                .child(line),
        );
    }
    if show_body_output && let Some(output) = &record.output {
        card = card.child(
            div()
                .mt(px(3.))
                .rounded(px(5.))
                .bg(theme::well())
                .px(px(8.))
                .py(px(6.))
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .line_height(relative(1.45))
                .text_color(theme::text_dim())
                .child(output.clone()),
        );
    }
    card.into_any_element()
}

/// The one quiet line a state shows, with its own debug selector.
fn state_line(message: &str, selector: &'static str) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .role(gpui::Role::Status)
        .aria_label(message.to_owned())
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(quiet_line(message))
        .into_any_element()
}

/// A centered empty state: a 28 glyph, a heading and one sentence.
fn empty_block(
    glyph: &'static str,
    title: &'static str,
    sentence: &str,
    selector: &'static str,
) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .role(gpui::Role::Status)
        .aria_label(title.to_owned())
        .flex()
        .flex_1()
        .min_h_0()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .p(px(24.))
        .child(icon(glyph, px(theme::scaled(28.)), theme::text_muted()))
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .child(
            div()
                .max_w(px(theme::scaled(420.)))
                .text_center()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(sentence.to_owned()),
        )
        .into_any_element()
}

/// The engine's or git's one line, never a panic.
fn error_line(error: &str) -> AnyElement {
    let line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("The branch could not be read.");
    div()
        .id("flow-diff-error")
        .debug_selector(|| "flow-diff-error".into())
        .role(gpui::Role::Status)
        .aria_label(line.to_owned())
        .m(px(12.))
        .rounded(px(6.))
        .bg(theme::tint(theme::DANGER))
        .px(px(10.))
        .py(px(8.))
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .text_color(theme::DANGER)
        .child(line.to_owned())
        .into_any_element()
}

/// A quiet line, for a state with nothing to draw.
fn quiet_line(message: &str) -> AnyElement {
    div()
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child(message.to_owned())
        .into_any_element()
}

/// A quiet line centered in the pane.
fn quiet_center(message: &str) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(quiet_line(message))
        .into_any_element()
}

/// A loading state: a spinner and a word, with an accessible name.
fn spinner_line(id: &'static str, message: &str) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(gpui::Role::Status)
        .aria_label(message.to_owned())
        .flex()
        .items_center()
        .gap(px(6.))
        .py(px(4.))
        .child(motion::spinner(
            id,
            "icons/icon-spinner.svg",
            px(theme::icon_small()),
            theme::accent_ink(),
        ))
        .child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(message.to_owned()),
        )
        .into_any_element()
}

/// Pinned horizontal scrollbar footer under the diff body, outside the kit's
/// vertical viewport (Station's `ui/diff_controls::scrollbars` pattern).
/// `Scrollbar` uses `viewport_from_layout` so the bar's own track width is the
/// viewport width; split draws left and right bars separated by a hairline.
fn diff_scrollbars(handles: &DiffScrollHandles) -> AnyElement {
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
        .id("flow-diff-scrollbars")
        .debug_selector(|| "flow-diff-scrollbars".into())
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
            .child(bar(&handles.left, "flow-diff-scrollbar-left"))
            .child(div().flex_shrink_0().w(px(1.)).bg(theme::hairline()))
            .child(bar(&handles.right, "flow-diff-scrollbar-right"))
    } else {
        footer.child(bar(&handles.unified, "flow-diff-scrollbar-unified"))
    };
    footer.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(task: u32) -> ChangesLoadKey {
        ChangesLoadKey {
            run_dir: PathBuf::from("/tmp/repo/.scratch/demo"),
            task,
            scan_stamp: 7,
            driving: false,
            status: RunState::Blocked,
            held_result: false,
            branch: Some("agent/01-demo".to_owned()),
            task_status: Some(Status::ReadyForAgent),
            open_questions: Vec::new(),
        }
    }

    #[test]
    fn unchanged_load_key_skips_reload_and_poll_stamps_reload() {
        let original = key(1);
        assert!(changes_need_reload(None, &original));
        assert!(
            !changes_need_reload(Some(&original), &original.clone()),
            "same task, scan stamp and status must not reload on host poll"
        );

        let mut next = key(1);
        next.task = 2;
        assert!(
            changes_need_reload(Some(&original), &next),
            "task switch reloads"
        );

        for changed in [
            ChangesLoadKey {
                scan_stamp: 8,
                ..key(1)
            },
            ChangesLoadKey {
                status: RunState::Running,
                ..key(1)
            },
            ChangesLoadKey {
                driving: true,
                ..key(1)
            },
            ChangesLoadKey {
                branch: Some("agent/01-renamed".to_owned()),
                ..key(1)
            },
        ] {
            assert!(changes_need_reload(Some(&original), &changed));
        }
    }
}
