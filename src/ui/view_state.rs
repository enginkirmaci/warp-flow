//! Pure, memory-only view state for the Runs pages.
//!
//! The window owns one [`ViewState`] for the session. It holds the selections
//! one run remembers while it is open — the selected step, the selected task
//! (per step and per run), the selected file and document, the rail's
//! Steps/Workflow view, and what is expanded — keyed by [`RunKey`], beside the
//! choices that are the same for every run: the rail fraction, whether the
//! rail is collapsed, and the selected Run tab. A run that has never been
//! opened reads as [`RunSelection::default`]; nothing is persisted and this
//! module never touches the filesystem.
//!
//! Selections are fixed ids, but the record can change under them. The
//! `resolve_*` helpers are the one fallback rule: a stored selection is kept
//! while it is still among the available ids; otherwise the run's current
//! value wins when it is available (the current step or task), and otherwise
//! the first available id. For a task inside one step the chain is the step's
//! own task, the run's selected task, the current task, then the first. A
//! resolution never rewrites the stored preference, so an id that is only
//! temporarily missing comes back when it reappears. Empty candidate lists
//! resolve to `None` and an invalid selection never panics.
//!
//! Reset is explicit: [`RunSelection::reset`] / [`ViewState::reset_run`]
//! forget one run's selections while keeping the session-global choices, and
//! [`ViewState::reset`] returns the whole state to its defaults. There is no
//! `impl Default` hook that clears state behind the window's back, and no
//! `save`/`load`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::store::RunKey;

/// The rail's default fraction of the Run detail's width.
pub const RAIL_RATIO_DEFAULT: f32 = 0.40;
/// The narrowest rail fraction a drag or key may set.
pub const RAIL_RATIO_MIN: f32 = 0.25;
/// The widest rail fraction a drag or key may set.
pub const RAIL_RATIO_MAX: f32 = 0.60;

/// The Run page's tabs, in the strip's order.
///
/// This is the one three-tab vocabulary from the Runs spec: Run, Changes and
/// Documents. The detail route maps each tab to its screen in
/// `ui::screens`, so history and the pure view state never keep a second tab
/// vocabulary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RunTab {
    /// What the engine is doing, the waiting question and the selected record.
    #[default]
    Run,
    /// The task rail, the review bar and the selected task's files and diffs.
    Changes,
    /// The issue folder's real documents.
    Documents,
}

impl RunTab {
    /// Every tab, in the strip's order.
    pub const ALL: [Self; 3] = [Self::Run, Self::Changes, Self::Documents];

    /// A stable key for debug selectors, history state and probes.
    pub fn key(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Changes => "changes",
            Self::Documents => "documents",
        }
    }

    /// The tab's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::Run => "Run",
            Self::Changes => "Changes",
            Self::Documents => "Documents",
        }
    }
}

/// Which picture the Run tab's rail shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RailView {
    /// The pinned workflow's steps, grouped.
    #[default]
    Steps,
    /// The pinned workflow's graph, read-only.
    Workflow,
    /// The derived chronological ledger of the run: items, waits, gate
    /// outcomes, questions, edge rounds and merges, built only from the
    /// record and the pinned graph.
    Timeline,
}

impl RailView {
    /// Every rail view, in the header toggle's order.
    pub const ALL: [Self; 3] = [Self::Steps, Self::Workflow, Self::Timeline];

    /// A stable key for debug selectors and history state.
    pub fn key(self) -> &'static str {
        match self {
            Self::Steps => "steps",
            Self::Workflow => "workflow",
            Self::Timeline => "timeline",
        }
    }

    /// The toggle's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::Steps => "Steps",
            Self::Workflow => "Flow",
            Self::Timeline => "Timeline",
        }
    }
}

/// How the Timeline rail presents the run's derived events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TimelineMode {
    /// Every derived event in chronological order.
    #[default]
    Timeline,
    /// The run condensed by step and round: one row per step with its
    /// recorded attempts, outcome and recorded work.
    Compact,
    /// The record's own log rows, raw.
    Raw,
}

impl TimelineMode {
    /// Every mode, in the sub-toggle's order.
    pub const ALL: [Self; 3] = [Self::Timeline, Self::Compact, Self::Raw];

    /// A stable key for debug selectors and history state.
    pub fn key(self) -> &'static str {
        match self {
            Self::Timeline => "timeline",
            Self::Compact => "compact",
            Self::Raw => "raw",
        }
    }

    /// The sub-toggle's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::Timeline => "Timeline",
            Self::Compact => "Compact",
            Self::Raw => "Raw",
        }
    }
}

/// What one run remembers while the app is open.
///
/// Every field defaults to no selection or a collapsed expansion, so a run
/// that has never been opened cannot inherit another run's choices. See the
/// module docs for the fallback rule and the explicit reset.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunSelection {
    /// The rail row or the run's current step.
    selected_step: Option<String>,
    /// The task selected for the run: Changes' task rail and the fallback for
    /// a per-task step that has no selection of its own.
    selected_task: Option<u32>,
    /// The task selected inside one step's task selector.
    step_tasks: BTreeMap<String, u32>,
    /// The branch path selected in Changes.
    selected_file: Option<String>,
    /// The issue-folder document selected in Documents.
    selected_document: Option<PathBuf>,
    /// The rail header's Steps/Workflow/Timeline choice.
    rail_view: RailView,
    /// The Timeline rail's presentation mode.
    timeline_mode: TimelineMode,
    /// The step groups whose rows are open.
    expanded_groups: BTreeSet<String>,
    /// The per-task steps whose task-lane rows a person explicitly opened or
    /// closed. A step with no entry follows its state: open while running,
    /// closed once it has finished.
    step_lanes: BTreeMap<String, bool>,
    /// The changed files whose diffs are open inline.
    expanded_files: BTreeSet<String>,
    /// The artifacts/sessions open inline in the step record.
    expanded_artifacts: BTreeSet<PathBuf>,
}

impl RunSelection {
    /// Forget everything this run selected and expanded.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The stored selected step, before fallback.
    pub fn selected_step(&self) -> Option<&str> {
        self.selected_step.as_deref()
    }

    /// Select a step for the run.
    pub fn select_step(&mut self, step: impl Into<String>) {
        self.selected_step = Some(step.into());
    }

    /// The stored task selected for the run, before fallback.
    pub fn selected_task(&self) -> Option<u32> {
        self.selected_task
    }

    /// Select a task for the run (Changes and per-task fallback).
    pub fn select_task(&mut self, task: u32) {
        self.selected_task = Some(task);
    }

    /// The stored task selected inside `step`, before fallback.
    pub fn selected_task_for_step(&self, step: &str) -> Option<u32> {
        self.step_tasks.get(step).copied()
    }

    /// Select a task inside one step's task selector.
    pub fn select_task_for_step(&mut self, step: impl Into<String>, task: u32) {
        self.step_tasks.insert(step.into(), task);
    }

    /// The stored branch path selected in Changes, before fallback.
    pub fn selected_file(&self) -> Option<&str> {
        self.selected_file.as_deref()
    }

    /// Select a branch path in Changes.
    pub fn select_file(&mut self, path: impl Into<String>) {
        self.selected_file = Some(path.into());
    }

    /// The stored issue-folder document, before fallback.
    pub fn selected_document(&self) -> Option<&Path> {
        self.selected_document.as_deref()
    }

    /// Select an issue-folder document in Documents.
    pub fn select_document(&mut self, path: impl Into<PathBuf>) {
        self.selected_document = Some(path.into());
    }

    /// The rail view selected for this run.
    pub fn rail_view(&self) -> RailView {
        self.rail_view
    }

    /// Switch the rail between Steps, Workflow and Timeline for this run.
    pub fn set_rail_view(&mut self, view: RailView) {
        self.rail_view = view;
    }

    /// The Timeline rail's presentation mode for this run.
    pub fn timeline_mode(&self) -> TimelineMode {
        self.timeline_mode
    }

    /// Set the Timeline rail's presentation mode for this run.
    pub fn set_timeline_mode(&mut self, mode: TimelineMode) {
        self.timeline_mode = mode;
    }

    /// Whether the step group is expanded.
    pub fn group_expanded(&self, group: &str) -> bool {
        self.expanded_groups.contains(group)
    }

    /// Set whether a step group is expanded.
    pub fn set_group_expanded(&mut self, group: impl Into<String>, expanded: bool) {
        let group = group.into();
        if expanded {
            self.expanded_groups.insert(group);
        } else {
            self.expanded_groups.remove(&group);
        }
    }

    /// Fold or unfold a step group.
    pub fn toggle_group(&mut self, group: impl Into<String>) {
        let group = group.into();
        if !self.expanded_groups.remove(&group) {
            self.expanded_groups.insert(group);
        }
    }

    /// Whether a per-task step's lane rows were explicitly opened or closed.
    pub fn step_lanes_chosen(&self, step: &str) -> Option<bool> {
        self.step_lanes.get(step).copied()
    }

    /// Whether the changed file's diff is open inline.
    pub fn file_expanded(&self, path: &str) -> bool {
        self.expanded_files.contains(path)
    }

    /// Set whether a changed file's diff is open inline.
    pub fn set_file_expanded(&mut self, path: impl Into<String>, expanded: bool) {
        let path = path.into();
        if expanded {
            self.expanded_files.insert(path);
        } else {
            self.expanded_files.remove(&path);
        }
    }

    /// Expand or collapse a changed file's diff.
    pub fn toggle_file(&mut self, path: impl Into<String>) {
        let path = path.into();
        if !self.expanded_files.remove(&path) {
            self.expanded_files.insert(path);
        }
    }

    /// Whether the artifact is open inline in the step record.
    pub fn artifact_expanded(&self, path: &Path) -> bool {
        self.expanded_artifacts.contains(path)
    }

    /// Set whether an artifact is open inline in the step record.
    pub fn set_artifact_expanded(&mut self, path: impl Into<PathBuf>, expanded: bool) {
        let path = path.into();
        if expanded {
            self.expanded_artifacts.insert(path);
        } else {
            self.expanded_artifacts.remove(&path);
        }
    }

    /// Expand or collapse an artifact inline.
    pub fn toggle_artifact(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        if !self.expanded_artifacts.remove(&path) {
            self.expanded_artifacts.insert(path);
        }
    }
}

/// The session's view state: per-run selections and the session-global rail
/// and Run-tab choices.
///
/// See the module docs for the fallback and reset rules. Equality includes the
/// stored preferences, so a snapshot can compare two states directly.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewState {
    runs: BTreeMap<RunKey, RunSelection>,
    selected_tab: RunTab,
    rail_ratio: f32,
    rail_collapsed: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            runs: BTreeMap::new(),
            selected_tab: RunTab::Run,
            rail_ratio: RAIL_RATIO_DEFAULT,
            rail_collapsed: false,
        }
    }
}

impl ViewState {
    /// A fresh session: Run tab, Steps rail, 0.40 rail fraction, not collapsed
    /// and no run selections.
    pub fn new() -> Self {
        Self::default()
    }

    /// The selected Run tab; session-global.
    pub fn selected_tab(&self) -> RunTab {
        self.selected_tab
    }

    /// Select a Run tab.
    pub fn set_selected_tab(&mut self, tab: RunTab) {
        self.selected_tab = tab;
    }

    /// The rail fraction; clamped to the default range by [`ViewState::set_rail_ratio`].
    pub fn rail_ratio(&self) -> f32 {
        self.rail_ratio
    }

    /// Set the rail fraction, clamped to 0.25–0.60. A non-finite value resets
    /// to the 0.40 default so a broken drag cannot poison the layout.
    pub fn set_rail_ratio(&mut self, ratio: f32) {
        self.rail_ratio = if ratio.is_nan() {
            RAIL_RATIO_DEFAULT
        } else {
            ratio.clamp(RAIL_RATIO_MIN, RAIL_RATIO_MAX)
        };
    }

    /// Whether the rail is collapsed; session-global.
    pub fn rail_collapsed(&self) -> bool {
        self.rail_collapsed
    }

    /// Collapse or restore the rail.
    pub fn set_rail_collapsed(&mut self, collapsed: bool) {
        self.rail_collapsed = collapsed;
    }

    /// One run's stored selections, when it has been touched.
    pub fn run(&self, key: &RunKey) -> Option<&RunSelection> {
        self.runs.get(key)
    }

    /// One run's selections, starting it fresh when it has none yet.
    pub fn run_mut(&mut self, key: &RunKey) -> &mut RunSelection {
        self.runs.entry(key.clone()).or_default()
    }

    /// The stored selected step, before fallback.
    pub fn selected_step(&self, key: &RunKey) -> Option<&str> {
        self.run(key).and_then(RunSelection::selected_step)
    }

    /// Select a step for one run.
    pub fn select_step(&mut self, key: &RunKey, step: impl Into<String>) {
        self.run_mut(key).select_step(step);
    }

    /// The stored task selected for one run, before fallback.
    pub fn selected_task(&self, key: &RunKey) -> Option<u32> {
        self.run(key).and_then(RunSelection::selected_task)
    }

    /// Select a task for one run.
    pub fn select_task(&mut self, key: &RunKey, task: u32) {
        self.run_mut(key).select_task(task);
    }

    /// The stored task selected inside one step, before fallback.
    pub fn selected_task_for_step(&self, key: &RunKey, step: &str) -> Option<u32> {
        self.run(key)
            .and_then(|run| run.selected_task_for_step(step))
    }

    /// Select a task inside one step's task selector.
    pub fn select_task_for_step(&mut self, key: &RunKey, step: impl Into<String>, task: u32) {
        self.run_mut(key).select_task_for_step(step, task);
    }

    /// The stored branch path selected in Changes, before fallback.
    pub fn selected_file(&self, key: &RunKey) -> Option<&str> {
        self.run(key).and_then(RunSelection::selected_file)
    }

    /// Select a branch path in Changes.
    pub fn select_file(&mut self, key: &RunKey, path: impl Into<String>) {
        self.run_mut(key).select_file(path);
    }

    /// The stored issue-folder document, before fallback.
    pub fn selected_document(&self, key: &RunKey) -> Option<&Path> {
        self.run(key).and_then(RunSelection::selected_document)
    }

    /// Select an issue-folder document in Documents.
    pub fn select_document(&mut self, key: &RunKey, path: impl Into<PathBuf>) {
        self.run_mut(key).select_document(path);
    }

    /// The rail view selected for one run.
    pub fn rail_view(&self, key: &RunKey) -> RailView {
        self.run(key)
            .map(RunSelection::rail_view)
            .unwrap_or_default()
    }

    /// Switch the rail between Steps, Workflow and Timeline for one run.
    pub fn set_rail_view(&mut self, key: &RunKey, view: RailView) {
        self.run_mut(key).set_rail_view(view);
    }

    /// The Timeline rail's presentation mode for one run.
    pub fn timeline_mode(&self, key: &RunKey) -> TimelineMode {
        self.run(key)
            .map(RunSelection::timeline_mode)
            .unwrap_or_default()
    }

    /// Set the Timeline rail's presentation mode for one run.
    pub fn set_timeline_mode(&mut self, key: &RunKey, mode: TimelineMode) {
        self.run_mut(key).set_timeline_mode(mode);
    }

    /// Whether a step group is expanded in one run.
    pub fn group_expanded(&self, key: &RunKey, group: &str) -> bool {
        self.run(key).is_some_and(|run| run.group_expanded(group))
    }

    /// Set whether a step group is expanded in one run.
    pub fn set_group_expanded(&mut self, key: &RunKey, group: impl Into<String>, expanded: bool) {
        self.run_mut(key).set_group_expanded(group, expanded);
    }

    /// Fold or unfold a step group in one run.
    pub fn toggle_group(&mut self, key: &RunKey, group: impl Into<String>) {
        self.run_mut(key).toggle_group(group);
    }

    /// Whether a per-task step's lane rows are open in one run: the person's
    /// own choice when they made one, else the step's state — open while it
    /// runs, closed once it is over.
    pub fn step_lanes_open(&self, key: &RunKey, step: &str, default_open: bool) -> bool {
        self.run(key)
            .and_then(|run| run.step_lanes_chosen(step))
            .unwrap_or(default_open)
    }

    /// Fold or unfold one per-task step's lane rows in one run, recording the
    /// choice against what was on screen.
    pub fn toggle_step_lanes(&mut self, key: &RunKey, step: &str, currently_open: bool) {
        self.run_mut(key)
            .step_lanes
            .insert(step.to_owned(), !currently_open);
    }

    /// Set whether one per-task step's lane rows are open in one run.
    pub fn set_step_lanes(&mut self, key: &RunKey, step: impl Into<String>, open: bool) {
        self.run_mut(key).step_lanes.insert(step.into(), open);
    }

    /// Whether a changed file's diff is open inline in one run.
    pub fn file_expanded(&self, key: &RunKey, path: &str) -> bool {
        self.run(key).is_some_and(|run| run.file_expanded(path))
    }

    /// Set whether a changed file's diff is open inline in one run.
    pub fn set_file_expanded(&mut self, key: &RunKey, path: impl Into<String>, expanded: bool) {
        self.run_mut(key).set_file_expanded(path, expanded);
    }

    /// Expand or collapse a changed file's diff in one run.
    pub fn toggle_file(&mut self, key: &RunKey, path: impl Into<String>) {
        self.run_mut(key).toggle_file(path);
    }

    /// Whether an artifact is open inline in one run's step record.
    pub fn artifact_expanded(&self, key: &RunKey, path: &Path) -> bool {
        self.run(key).is_some_and(|run| run.artifact_expanded(path))
    }

    /// Set whether an artifact is open inline in one run's step record.
    pub fn set_artifact_expanded(
        &mut self,
        key: &RunKey,
        path: impl Into<PathBuf>,
        expanded: bool,
    ) {
        self.run_mut(key).set_artifact_expanded(path, expanded);
    }

    /// Expand or collapse an artifact inline in one run.
    pub fn toggle_artifact(&mut self, key: &RunKey, path: impl Into<PathBuf>) {
        self.run_mut(key).toggle_artifact(path);
    }

    /// Resolve one run's selected step against the steps the record still has.
    ///
    /// The stored step wins while it is in `steps`; otherwise `current` wins
    /// when it is in `steps`; otherwise the first step is used. The stored
    /// preference is not rewritten.
    pub fn resolve_step<I, S>(
        &self,
        key: &RunKey,
        steps: I,
        current: Option<&str>,
    ) -> Option<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let steps: Vec<String> = steps
            .into_iter()
            .map(|step| step.as_ref().to_owned())
            .collect();
        let stored = self.selected_step(key);
        if let Some(step) = stored.and_then(|selected| {
            steps
                .iter()
                .find(|candidate| candidate.as_str() == selected)
        }) {
            return Some(step.clone());
        }
        if let Some(step) =
            current.and_then(|current| steps.iter().find(|candidate| candidate.as_str() == current))
        {
            return Some(step.clone());
        }
        steps.first().cloned()
    }

    /// Resolve one run's selected task against the tasks that still exist.
    ///
    /// The stored task wins while it is in `tasks`; otherwise `current` wins
    /// when it is in `tasks`; otherwise the first task is used.
    pub fn resolve_task<I>(&self, key: &RunKey, tasks: I, current: Option<u32>) -> Option<u32>
    where
        I: IntoIterator<Item = u32>,
    {
        let tasks: Vec<u32> = tasks.into_iter().collect();
        if let Some(task) = self.selected_task(key).filter(|task| tasks.contains(task)) {
            return Some(task);
        }
        if let Some(task) = current.filter(|task| tasks.contains(task)) {
            return Some(task);
        }
        tasks.first().copied()
    }

    /// Resolve the task selected inside one step.
    ///
    /// The step's own task wins, then the run's selected task, then `current`,
    /// then the first of `tasks`; each is used only while it is in `tasks`.
    pub fn resolve_step_task<I>(
        &self,
        key: &RunKey,
        step: &str,
        tasks: I,
        current: Option<u32>,
    ) -> Option<u32>
    where
        I: IntoIterator<Item = u32>,
    {
        let tasks: Vec<u32> = tasks.into_iter().collect();
        let selection = self.run(key);
        if let Some(task) = selection
            .and_then(|run| run.selected_task_for_step(step))
            .filter(|task| tasks.contains(task))
        {
            return Some(task);
        }
        if let Some(task) = selection
            .and_then(RunSelection::selected_task)
            .filter(|task| tasks.contains(task))
        {
            return Some(task);
        }
        if let Some(task) = current.filter(|task| tasks.contains(task)) {
            return Some(task);
        }
        tasks.first().copied()
    }

    /// Resolve one run's selected file against the files that still exist.
    ///
    /// The stored file wins while it is in `files`; otherwise the first file
    /// is used.
    pub fn resolve_file<I, S>(&self, key: &RunKey, files: I) -> Option<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let files: Vec<String> = files
            .into_iter()
            .map(|file| file.as_ref().to_owned())
            .collect();
        if let Some(file) = self
            .selected_file(key)
            .filter(|selected| files.iter().any(|file| file.as_str() == *selected))
        {
            return Some(file.to_owned());
        }
        files.first().cloned()
    }

    /// Resolve one run's selected document against the documents that exist.
    ///
    /// The stored document wins while it is in `documents`; otherwise the
    /// first document is used.
    pub fn resolve_document<I, S>(&self, key: &RunKey, documents: I) -> Option<PathBuf>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<Path>,
    {
        let documents: Vec<PathBuf> = documents
            .into_iter()
            .map(|document| document.as_ref().to_owned())
            .collect();
        if let Some(document) = self.selected_document(key).filter(|selected| {
            documents
                .iter()
                .any(|document| document.as_path() == *selected)
        }) {
            return Some(document.to_owned());
        }
        documents.first().cloned()
    }

    /// Forget one run's selections; the session-global rail and tab choices
    /// stay where they are.
    pub fn reset_run(&mut self, key: &RunKey) {
        self.runs.remove(key);
    }

    /// Return the whole state to its defaults, session-global choices included.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::store::RunKey;

    use super::*;

    fn key(repo: &str, id: &str) -> RunKey {
        RunKey {
            repo: PathBuf::from(repo),
            id: id.to_owned(),
        }
    }

    #[test]
    fn defaults_are_run_tab_steps_rail_040_and_uncollapsed() {
        let state = ViewState::new();
        assert_eq!(state.selected_tab(), RunTab::Run);
        assert_eq!(state.rail_ratio(), 0.40);
        assert!(!state.rail_collapsed());

        let run = key("/tmp/repo", "demo");
        assert_eq!(state.rail_view(&run), RailView::Steps);
        assert_eq!(state.selected_step(&run), None);
        assert_eq!(state.selected_task(&run), None);
        assert_eq!(state.selected_file(&run), None);
        assert_eq!(state.selected_document(&run), None);
        assert!(state.run(&run).is_none());
        assert_eq!(state, ViewState::default());
    }

    #[test]
    fn rail_ratio_clamps_between_25_and_60_percent() {
        let mut state = ViewState::new();
        for (input, expected) in [
            (-1.0, 0.25),
            (0.0, 0.25),
            (0.10, 0.25),
            (0.25, 0.25),
            (0.40, 0.40),
            (0.52, 0.52),
            (0.60, 0.60),
            (0.95, 0.60),
            (f32::INFINITY, 0.60),
            (f32::NEG_INFINITY, 0.25),
        ] {
            state.set_rail_ratio(input);
            assert_eq!(state.rail_ratio(), expected, "rail ratio for {input}");
        }
        state.set_rail_ratio(f32::NAN);
        assert_eq!(state.rail_ratio(), 0.40, "NaN cannot break the split");
    }

    #[test]
    fn run_tabs_and_rail_views_carry_their_contract_labels() {
        assert_eq!(
            RunTab::ALL,
            [RunTab::Run, RunTab::Changes, RunTab::Documents]
        );
        assert_eq!(
            RunTab::ALL.map(RunTab::label),
            ["Run", "Changes", "Documents"]
        );
        assert_eq!(
            RunTab::ALL.map(RunTab::key),
            ["run", "changes", "documents"]
        );
        assert_eq!(RunTab::default(), RunTab::Run);

        assert_eq!(
            RailView::ALL,
            [RailView::Steps, RailView::Workflow, RailView::Timeline]
        );
        assert_eq!(
            RailView::ALL.map(RailView::label),
            ["Steps", "Flow", "Timeline"]
        );
        assert_eq!(
            RailView::ALL.map(RailView::key),
            ["steps", "workflow", "timeline"]
        );
        assert_eq!(RailView::default(), RailView::Steps);
        assert_eq!(
            TimelineMode::ALL,
            [
                TimelineMode::Timeline,
                TimelineMode::Compact,
                TimelineMode::Raw
            ]
        );
        assert_eq!(
            TimelineMode::ALL.map(TimelineMode::label),
            ["Timeline", "Compact", "Raw"]
        );
        assert_eq!(
            TimelineMode::ALL.map(TimelineMode::key),
            ["timeline", "compact", "raw"]
        );
        assert_eq!(TimelineMode::default(), TimelineMode::Timeline);
    }

    #[test]
    fn missing_step_falls_back_to_current_then_first() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        let steps = ["analyze", "plan", "build"];

        assert_eq!(
            state.resolve_step(&run, steps, Some("plan")),
            Some("plan".to_owned())
        );
        assert_eq!(
            state.resolve_step(&run, steps, Some("removed")),
            Some("analyze".to_owned())
        );
        assert_eq!(
            state.resolve_step(&run, steps, None),
            Some("analyze".to_owned())
        );

        state.select_step(&run, "build");
        assert_eq!(
            state.resolve_step(&run, steps, Some("plan")),
            Some("build".to_owned()),
            "a still-available selection wins over the current step"
        );
        assert_eq!(
            state.resolve_step(&run, ["analyze", "plan"], Some("plan")),
            Some("plan".to_owned()),
            "a removed selection falls back to the current step"
        );
        assert_eq!(
            state.resolve_step(&run, [] as [&str; 0], Some("plan")),
            None,
            "no steps resolve to no selection without panicking"
        );
    }

    #[test]
    fn missing_task_falls_back_to_current_then_first() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        let tasks = [1, 2, 3];

        assert_eq!(state.resolve_task(&run, tasks, Some(2)), Some(2));
        assert_eq!(state.resolve_task(&run, tasks, Some(9)), Some(1));
        assert_eq!(state.resolve_task(&run, tasks, None), Some(1));

        state.select_task(&run, 3);
        assert_eq!(state.resolve_task(&run, tasks, Some(2)), Some(3));
        assert_eq!(state.resolve_task(&run, [1, 2], Some(2)), Some(2));
        assert_eq!(state.resolve_task(&run, [] as [u32; 0], Some(2)), None);
    }

    #[test]
    fn missing_per_step_task_falls_back_through_run_current_and_first() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        let tasks = [1, 2, 3];

        // No run or step task: the current task, then the first.
        assert_eq!(
            state.resolve_step_task(&run, "review", tasks, Some(2)),
            Some(2)
        );
        assert_eq!(
            state.resolve_step_task(&run, "review", tasks, Some(9)),
            Some(1)
        );

        // A run task selects every per-task step without its own choice.
        state.select_task(&run, 2);
        assert_eq!(
            state.resolve_step_task(&run, "review", tasks, Some(1)),
            Some(2)
        );
        assert_eq!(
            state.resolve_step_task(&run, "build", tasks, Some(1)),
            Some(2)
        );

        // A step's own task wins for that step only.
        state.select_task_for_step(&run, "review", 3);
        assert_eq!(
            state.resolve_step_task(&run, "review", tasks, Some(1)),
            Some(3)
        );
        assert_eq!(
            state.resolve_step_task(&run, "build", tasks, Some(1)),
            Some(2)
        );
        assert_eq!(state.selected_task_for_step(&run, "review"), Some(3));
        assert_eq!(state.selected_task_for_step(&run, "build"), None);

        // A removed step task falls back to the run task, not its stale value.
        assert_eq!(
            state.resolve_step_task(&run, "review", [1, 2], Some(1)),
            Some(2)
        );

        // A removed run task falls back to the current task, then first.
        state.reset_run(&run);
        assert_eq!(
            state.resolve_step_task(&run, "review", tasks, Some(2)),
            Some(2)
        );
        assert_eq!(
            state.resolve_step_task(&run, "review", tasks, None),
            Some(1)
        );
        assert_eq!(
            state.resolve_step_task(&run, "review", [] as [u32; 0], Some(2)),
            None
        );
    }

    #[test]
    fn missing_file_and_document_selections_fall_back_to_the_first_available() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        let files = ["src/a.rs", "src/b.rs"];
        let documents = ["spec.md", "tasks.md"];

        assert_eq!(state.resolve_file(&run, files), Some("src/a.rs".to_owned()));
        assert_eq!(
            state.resolve_document(&run, documents),
            Some(PathBuf::from("spec.md"))
        );

        state.select_file(&run, "src/b.rs");
        state.select_document(&run, "tasks.md");
        assert_eq!(state.resolve_file(&run, files), Some("src/b.rs".to_owned()));
        assert_eq!(
            state.resolve_document(&run, documents),
            Some(PathBuf::from("tasks.md"))
        );

        // A file or document that left the scan or folder falls back to first.
        assert_eq!(
            state.resolve_file(&run, ["src/c.rs"]),
            Some("src/c.rs".to_owned())
        );
        assert_eq!(
            state.resolve_document(&run, ["run.md"]),
            Some(PathBuf::from("run.md"))
        );

        assert_eq!(state.resolve_file(&run, [] as [&str; 0]), None);
        assert_eq!(state.resolve_document(&run, [] as [&str; 0]), None);
    }

    #[test]
    fn selections_and_expansions_are_kept_per_run() {
        let a = key("/tmp/repo-a", "alpha");
        let b = key("/tmp/repo-b", "beta");
        let mut state = ViewState::new();

        state.select_step(&a, "analyze");
        state.select_task(&a, 2);
        state.select_task_for_step(&a, "review", 3);
        state.select_file(&a, "src/a.rs");
        state.select_document(&a, "spec.md");
        state.set_rail_view(&a, RailView::Workflow);
        state.set_group_expanded(&a, "Build", true);
        state.set_file_expanded(&a, "src/a.rs", true);
        state.set_artifact_expanded(&a, "sessions/analyze.md", true);

        assert_eq!(state.selected_step(&a), Some("analyze"));
        assert_eq!(state.selected_task(&a), Some(2));
        assert_eq!(state.selected_task_for_step(&a, "review"), Some(3));
        assert_eq!(state.selected_file(&a), Some("src/a.rs"));
        assert_eq!(state.selected_document(&a), Some(Path::new("spec.md")));
        assert_eq!(state.rail_view(&a), RailView::Workflow);
        assert!(state.group_expanded(&a, "Build"));
        assert!(state.file_expanded(&a, "src/a.rs"));
        assert!(state.artifact_expanded(&a, Path::new("sessions/analyze.md")));

        // The other run has none of it.
        assert_eq!(state.selected_step(&b), None);
        assert_eq!(state.selected_task(&b), None);
        assert_eq!(state.selected_task_for_step(&b, "review"), None);
        assert_eq!(state.selected_file(&b), None);
        assert_eq!(state.selected_document(&b), None);
        assert_eq!(state.rail_view(&b), RailView::Steps);
        assert!(!state.group_expanded(&b, "Build"));
        assert!(!state.file_expanded(&b, "src/a.rs"));
        assert!(!state.artifact_expanded(&b, Path::new("sessions/analyze.md")));
    }

    #[test]
    fn rail_ratio_collapse_and_tab_survive_step_and_tab_switches() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        state.set_rail_ratio(0.33);
        state.set_rail_collapsed(true);
        state.set_selected_tab(RunTab::Changes);
        state.select_step(&run, "analyze");
        state.select_task(&run, 2);
        state.select_file(&run, "src/lib.rs");

        state.select_step(&run, "review");
        state.set_rail_view(&run, RailView::Workflow);
        state.set_selected_tab(RunTab::Run);

        assert_eq!(state.rail_ratio(), 0.33);
        assert!(state.rail_collapsed());
        assert_eq!(state.selected_tab(), RunTab::Run);
        assert_eq!(state.selected_step(&run), Some("review"));
        assert_eq!(state.selected_task(&run), Some(2));
        assert_eq!(state.selected_file(&run), Some("src/lib.rs"));
    }

    #[test]
    fn a_run_switch_starts_the_new_run_fresh_and_keeps_the_earlier_runs_selection() {
        let a = key("/tmp/repo", "alpha");
        let b = key("/tmp/repo", "beta");
        let mut state = ViewState::new();
        state.select_step(&a, "analyze");
        state.select_file(&a, "src/a.rs");
        state.set_rail_view(&a, RailView::Workflow);
        state.set_selected_tab(RunTab::Documents);
        state.set_rail_ratio(0.55);
        state.set_rail_collapsed(true);

        // Opening b without a history restore starts b at its current step and
        // Steps rail; the session's tab, ratio and collapse are unchanged.
        assert_eq!(state.selected_step(&b), None);
        assert_eq!(state.rail_view(&b), RailView::Steps);
        assert_eq!(
            state.resolve_step(&b, ["plan", "build"], Some("plan")),
            Some("plan".to_owned())
        );
        assert_eq!(state.resolve_task(&b, [1, 2, 3], Some(2)), Some(2));
        assert_eq!(
            state.resolve_file(&b, ["src/b.rs"]),
            Some("src/b.rs".to_owned())
        );
        assert_eq!(state.selected_document(&b), None);

        // a's own selection did not move.
        assert_eq!(state.selected_step(&a), Some("analyze"));
        assert_eq!(state.selected_file(&a), Some("src/a.rs"));
        assert_eq!(state.rail_view(&a), RailView::Workflow);

        // Session-global choices are shared by both runs.
        assert_eq!(state.selected_tab(), RunTab::Documents);
        assert_eq!(state.rail_ratio(), 0.55);
        assert!(state.rail_collapsed());
    }

    #[test]
    fn reset_run_forgets_one_runs_selections_but_keeps_session_globals() {
        let a = key("/tmp/repo", "alpha");
        let b = key("/tmp/repo", "beta");
        let mut state = ViewState::new();
        state.select_step(&a, "review");
        state.select_task(&a, 2);
        state.set_rail_view(&a, RailView::Workflow);
        state.set_group_expanded(&a, "Verify", true);
        state.select_step(&b, "build");
        state.set_selected_tab(RunTab::Changes);
        state.set_rail_ratio(0.58);
        state.set_rail_collapsed(true);

        state.reset_run(&a);

        assert!(state.run(&a).is_none());
        assert_eq!(
            state.resolve_step(&a, ["analyze", "review"], Some("review")),
            Some("review".to_owned())
        );
        assert_eq!(state.resolve_task(&a, [1, 2], Some(2)), Some(2));
        assert_eq!(state.rail_view(&a), RailView::Steps);
        assert!(!state.group_expanded(&a, "Verify"));
        assert_eq!(state.selected_step(&b), Some("build"));
        assert_eq!(state.selected_tab(), RunTab::Changes);
        assert_eq!(state.rail_ratio(), 0.58);
        assert!(state.rail_collapsed());
    }

    #[test]
    fn a_runs_selection_can_be_reset_without_forgetting_the_run() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        state.select_step(&run, "review");
        state.select_file(&run, "src/lib.rs");
        state.set_rail_view(&run, RailView::Workflow);

        state.run_mut(&run).reset();

        assert_eq!(state.run(&run), Some(&RunSelection::default()));
        assert_eq!(state.selected_step(&run), None);
        assert_eq!(state.selected_file(&run), None);
        assert_eq!(state.rail_view(&run), RailView::Steps);
    }

    #[test]
    fn reset_returns_every_choice_to_its_default() {
        let run = key("/tmp/repo", "demo");
        let mut state = ViewState::new();
        state.select_step(&run, "review");
        state.select_file(&run, "src/lib.rs");
        state.set_rail_view(&run, RailView::Workflow);
        state.set_selected_tab(RunTab::Documents);
        state.set_rail_ratio(0.5);
        state.set_rail_collapsed(true);

        state.reset();

        assert_eq!(state, ViewState::default());
        assert_eq!(state.selected_tab(), RunTab::Run);
        assert_eq!(state.rail_ratio(), 0.40);
        assert!(!state.rail_collapsed());
        assert!(state.run(&run).is_none());
    }

    #[test]
    fn expansions_toggle_independently() {
        let run = key("/tmp/repo", "demo");
        let other = key("/tmp/repo", "other");
        let mut state = ViewState::new();

        assert!(!state.group_expanded(&run, "Build"));
        state.toggle_group(&run, "Build");
        assert!(state.group_expanded(&run, "Build"));
        state.toggle_group(&run, "Build");
        assert!(!state.group_expanded(&run, "Build"));
        state.set_group_expanded(&run, "Build", true);
        state.set_group_expanded(&run, "Verify", true);
        state.set_group_expanded(&run, "Build", false);
        assert!(!state.group_expanded(&run, "Build"));
        assert!(state.group_expanded(&run, "Verify"));
        assert!(!state.group_expanded(&other, "Verify"));

        state.toggle_file(&run, "src/lib.rs");
        assert!(state.file_expanded(&run, "src/lib.rs"));
        assert!(!state.file_expanded(&run, "src/main.rs"));
        state.toggle_file(&run, "src/lib.rs");
        assert!(!state.file_expanded(&run, "src/lib.rs"));
        state.set_file_expanded(&run, "src/lib.rs", true);
        assert!(state.file_expanded(&run, "src/lib.rs"));
        assert!(!state.file_expanded(&other, "src/lib.rs"));

        state.toggle_artifact(&run, "sessions/analyze.md");
        assert!(state.artifact_expanded(&run, Path::new("sessions/analyze.md")));
        state.toggle_artifact(&run, "sessions/analyze.md");
        assert!(!state.artifact_expanded(&run, Path::new("sessions/analyze.md")));
        state.set_artifact_expanded(&run, "sessions/analyze.md", true);
        assert!(state.artifact_expanded(&run, Path::new("sessions/analyze.md")));
        assert!(!state.artifact_expanded(&other, Path::new("sessions/analyze.md")));
    }

    #[test]
    fn selections_are_memory_only_and_need_no_run_folder() {
        let run = key("/warp-flow-test/does-not-exist/repo", "never");
        let mut state = ViewState::new();
        state.select_step(&run, "analyze");
        state.select_document(&run, "/warp-flow-test/does-not-exist/spec.md");
        assert_eq!(
            state.resolve_step(&run, ["analyze", "plan"], Some("plan")),
            Some("analyze".to_owned())
        );
        assert_eq!(
            state.resolve_document(&run, ["/warp-flow-test/does-not-exist/spec.md"]),
            Some(PathBuf::from("/warp-flow-test/does-not-exist/spec.md"))
        );
    }
}
