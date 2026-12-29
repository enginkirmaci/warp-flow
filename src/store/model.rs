//! The store's vocabulary: the states, columns and view types the board
//! renders, and the records a scan fills them with.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use warp_flow_core::artifact::Status;
pub use warp_flow_core::evidence::StepEvidence;
use warp_flow_core::flows::{FlowEntry, FlowRef};
use warp_flow_core::graph::{StepKind, Workflow};
use warp_flow_core::layout;

use super::folder_name;

/// The state an issue folder is in, read from its `run.md`, else its
/// `spec.md`.
///
/// This is the one vocabulary the window, the door and the board compare
/// against. The file strings are the protocol's, so the variants keep them
/// exactly; a status this build does not know is [`RunState::Unknown`], which
/// takes the Triage lane rather than inventing a state.
///
/// It is not [`Column`]: seven lanes are the board's reading of a run; a
/// paused run has its own lane unless an open question outranks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    NeedsTriage,
    NeedsInfo,
    ReadyForAgent,
    ReadyForHuman,
    Running,
    Waiting,
    Paused,
    Blocked,
    Done,
    Merged,
    Abandoned,
    Wontfix,
    /// A status this build does not know. It is not an error: the file may be
    /// newer than the window, and Triage is where a person looks at it.
    Unknown,
}

impl RunState {
    /// The state a status string names.
    pub fn parse(text: &str) -> Self {
        match text {
            "needs-triage" => Self::NeedsTriage,
            "needs-info" => Self::NeedsInfo,
            "ready-for-agent" => Self::ReadyForAgent,
            "ready-for-human" => Self::ReadyForHuman,
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "paused" => Self::Paused,
            "blocked" => Self::Blocked,
            // The engine writes `closing` while a record's closing commit is
            // still owed (ADR-0032). It is not a finished run: show it in the
            // block lane until the retry lands the commit and the record says
            // `done`.
            "closing" => Self::Blocked,
            "done" => Self::Done,
            "merged" => Self::Merged,
            "abandoned" => Self::Abandoned,
            "wontfix" => Self::Wontfix,
            _ => Self::Unknown,
        }
    }

    /// The state a scan reads: `run.md`'s status, else `spec.md`'s, else the
    /// Triage it starts in. The one place the two file sources are combined.
    pub fn read(run_md: Option<&str>, spec_md: Option<&str>) -> Self {
        run_md
            .or(spec_md)
            .map(Self::parse)
            .unwrap_or(Self::NeedsTriage)
    }

    /// The string the protocol records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsTriage => "needs-triage",
            Self::NeedsInfo => "needs-info",
            Self::ReadyForAgent => "ready-for-agent",
            Self::ReadyForHuman => "ready-for-human",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Merged => "merged",
            Self::Abandoned => "abandoned",
            Self::Wontfix => "wontfix",
            Self::Unknown => "unknown",
        }
    }

    /// The word a state pill prints when the lane's word would hide the state.
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::ReadyForAgent | Self::ReadyForHuman => "ready",
            Self::NeedsTriage | Self::NeedsInfo | Self::Unknown => "triage",
            other => other.as_str(),
        }
    }

    /// A run that cannot advance without a person or a new run: nothing is
    /// offered but the record.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Merged | Self::Abandoned | Self::Wontfix
        )
    }

    /// The state the engine stops in because a person asked it to.
    pub fn is_paused(self) -> bool {
        self == Self::Paused
    }

    /// The state the record says while a worker is, or was, working.
    pub fn is_running(self) -> bool {
        self == Self::Running
    }

    /// The state a stopped run is in when no step can advance.
    pub fn is_blocked(self) -> bool {
        self == Self::Blocked
    }

    /// A run that has not started yet: starting it is a person's action.
    pub fn is_ready(self) -> bool {
        matches!(
            self,
            Self::NeedsTriage | Self::NeedsInfo | Self::ReadyForAgent | Self::ReadyForHuman
        )
    }

    /// The lane this state falls into. An open question outranks an open
    /// record while the run can still take the answer; a terminal run that
    /// left a question behind is not waiting on anyone. A paused run is its
    /// own lane unless a question outranks it.
    pub fn column(self, question_open: bool) -> Column {
        if question_open && !self.is_terminal() {
            return Column::Waiting;
        }
        match self {
            Self::NeedsTriage | Self::NeedsInfo | Self::Unknown => Column::Triage,
            Self::ReadyForAgent | Self::ReadyForHuman => Column::Ready,
            Self::Running => Column::Running,
            Self::Waiting => Column::Waiting,
            Self::Paused => Column::Paused,
            Self::Blocked | Self::Abandoned | Self::Wontfix => Column::Blocked,
            Self::Done | Self::Merged => Column::Merged,
        }
    }
}

impl std::fmt::Display for RunState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<warp_flow_core::run::RunStatus> for RunState {
    fn from(status: warp_flow_core::run::RunStatus) -> Self {
        use warp_flow_core::run::RunStatus;
        match status {
            RunStatus::Running => Self::Running,
            RunStatus::Waiting => Self::Waiting,
            RunStatus::Paused => Self::Paused,
            RunStatus::Abandoned => Self::Abandoned,
            RunStatus::Blocked => Self::Blocked,
            RunStatus::Done => Self::Done,
        }
    }
}

/// The board's seven lanes: the states the issue folders fall into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Column {
    Triage,
    Ready,
    Running,
    Waiting,
    Blocked,
    Paused,
    Merged,
}

impl Column {
    /// Every lane, left to right: the order the seven-column board lays them
    /// out, kept for the keys a probe reads.
    pub const ALL: [Self; 7] = [
        Self::Triage,
        Self::Ready,
        Self::Running,
        Self::Waiting,
        Self::Blocked,
        Self::Paused,
        Self::Merged,
    ];

    /// The lanes in the order summaries read: the two that need a person
    /// first, then the work in flight, what has not started, and the landed
    /// runs last.
    pub const BOARD: [Self; 7] = [
        Self::Waiting,
        Self::Blocked,
        Self::Running,
        Self::Paused,
        Self::Ready,
        Self::Triage,
        Self::Merged,
    ];

    /// A stable key for debug selectors and state.
    pub fn key(self) -> &'static str {
        match self {
            Self::Triage => "triage",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
            Self::Merged => "merged",
        }
    }

    /// The column head's label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Triage => "Triage",
            Self::Ready => "Ready",
            Self::Running => "Running",
            Self::Waiting => "Waiting on you",
            Self::Blocked => "Blocked",
            Self::Paused => "Paused",
            // the design's word: a run that landed, not a merged branch
            Self::Merged => "Landed",
        }
    }

    /// The lane band's dot and count take a hue only where a person is needed:
    /// Waiting on you takes `changes`, Blocked takes `danger`, and the rest stay
    /// quiet because they are not wrong, they only wait.
    pub fn is_attention(self) -> bool {
        matches!(self, Self::Waiting | Self::Blocked)
    }

    /// The lane's word when the state is named inside a sentence rather than
    /// as a heading: a stat line's `2 waiting on you`, or a run row's pill.
    ///
    /// [`Column::label`] is the heading (`Waiting on you`, capitalised); this
    /// is the same concept in running text, so it is lower case and looser —
    /// `triage` reads as a count, `in triage` only as a phrase. A column is one
    /// concept, so its word lives here and only here: a surface that spells a
    /// lane itself is a second vocabulary, and the two drift (`waiting` beside
    /// `waiting on you`).
    pub fn state_word(self) -> &'static str {
        match self {
            Self::Triage => "triage",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Waiting => "waiting on you",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
            Self::Merged => "landed",
        }
    }

    /// The lane a state falls into. Kept as a named helper because the board's
    /// key order and the state model meet here, and a reader looking for the
    /// mapping should find one function, not a `match` in every consumer.
    pub fn from_state(state: RunState, question_open: bool) -> Self {
        state.column(question_open)
    }
}

/// Which runs the run column shows. The design's filter menu: `All runs`,
/// `Needs you`, `Running`, `Landed`, and `Archived runs` (the archived lens),
/// plus a way back to all of them. Archived is not a workflow lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunFilter {
    #[default]
    All,
    Need,
    Running,
    Landed,
    /// The archived lens: only runs carrying the archive marker, in their own
    /// lanes. It is not a workflow lane; the ordinary filters leave archived
    /// runs out.
    Archived,
}

impl RunFilter {
    /// Every filter, in the menu's order.
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Need,
        Self::Running,
        Self::Landed,
        Self::Archived,
    ];

    /// A stable key for debug selectors and state.
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Need => "need",
            Self::Running => "running",
            Self::Landed => "landed",
            Self::Archived => "archived",
        }
    }

    /// The menu row's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All runs",
            Self::Need => "Needs you",
            Self::Running => "Running",
            Self::Landed => "Landed",
            Self::Archived => "Archived runs",
        }
    }

    /// Whether a run in `column` passes this filter. "Needs you" is the two
    /// lanes that take a hue.
    pub fn passes(self, column: Column) -> bool {
        match self {
            Self::All => true,
            Self::Need => column.is_attention(),
            Self::Running => column == Column::Running,
            Self::Landed => column == Column::Merged,
            // The archive lens has every lane open; `board_lens` decides
            // membership from the run's marker, not from its column.
            Self::Archived => true,
        }
    }
}

/// The Repositories list's filter chips, in the header's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoFilter {
    #[default]
    All,
    Attention,
    Favorites,
    Archive,
}

impl RepoFilter {
    /// Every filter, in the header's order.
    pub const ALL: [Self; 4] = [Self::All, Self::Attention, Self::Favorites, Self::Archive];

    /// A stable key for debug selectors and tests.
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Attention => "attention",
            Self::Favorites => "favorites",
            Self::Archive => "archive",
        }
    }

    /// The chip's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            // A repository count, not a run count: the run-attention
            // vocabulary is "needs you", so the repository scope names its
            // own population and unit (repos) instead of borrowing the run
            // word.
            Self::Attention => "Repos with work",
            Self::Favorites => "Favorites",
            Self::Archive => "Archive",
        }
    }
}

/// How the Repositories list orders its visible rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoSort {
    #[default]
    AttentionFirst,
    Updated,
    Name,
}

impl RepoSort {
    /// Every sort, in the menu's order.
    pub const ALL: [Self; 3] = [Self::AttentionFirst, Self::Updated, Self::Name];

    /// A stable key for debug selectors and tests.
    pub fn key(self) -> &'static str {
        match self {
            Self::AttentionFirst => "attention",
            Self::Updated => "updated",
            Self::Name => "name",
        }
    }

    /// The menu row's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::AttentionFirst => "Attention first",
            Self::Updated => "Updated",
            Self::Name => "Name",
        }
    }
}

/// One issue folder's identity: its repository and its folder slug.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct RunKey {
    pub repo: PathBuf,
    pub id: String,
}

impl std::fmt::Display for RunKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} · {}", folder_name(&self.repo), self.id)
    }
}

/// One attempt row from `run.md`'s log table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunRow {
    pub step: String,
    pub task: String,
    pub attempt: String,
    pub outcome: String,
    pub at: String,
}

/// One row of `run.md`'s log table, grouped by the step and task it belongs to,
/// oldest first. The group keeps the log's own order: a group appears where its
/// first row appeared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogGroup {
    pub step: String,
    pub task: String,
    pub rows: Vec<RunRow>,
}

/// One task file, as the run screen's workflow lanes and task strip need it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskRow {
    /// The number in the file name (`01` is 1).
    pub number: u32,
    pub title: String,
    /// The task's `**What to build:**` paragraph, when the file has one.
    pub intent: Option<String>,
    pub status: Status,
    /// The engine's `**Skipped:**` value when the task is a recorded skip.
    pub skipped: Option<String>,
    /// The numbers this task waits on before it may start.
    pub blocked_by: Vec<u32>,
    /// The branch the task file records (`**Branch:**`), when it has one.
    pub branch: Option<String>,
    /// The task's worktree folder, derived from the recorded branch and
    /// present on disk. `None` for a task with no branch or a worktree the
    /// cleanup already removed.
    pub worktree: Option<PathBuf>,
}

/// A task's progress through the run's per-task lanes, for the rail/card
/// vocabulary. It is a reading of the record, not a new engine state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskProgress {
    /// A plan question is open and no per-task work has started.
    Planned,
    NotStarted,
    Running,
    Waiting,
    Failed,
    Paused,
    Done,
    /// The engine recorded the task as skipped (wontfix with the engine's
    /// `**Skipped:**` marker): no work for per-task steps and never landed.
    Skipped,
}

impl TaskProgress {
    /// A stable key for debug selectors and serialised views.
    pub fn key(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::NotStarted => "not-started",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }

    /// The word a task card shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::NotStarted => "not started",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }
}

/// A step row's state, derived from `run.md`'s log and the task files. This is
/// the run screen's vocabulary; it is deliberately not the board's [`Column`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Done,
    Running,
    Failed,
    Waiting,
    Idle,
    /// The step never got a job: a merge's repair step the merge did not need,
    /// or a step the workflow has switched off. Not `Done` — nothing ran — and
    /// not `Idle` — nothing is going to.
    Skipped,
    /// The result gate was answered `no` and the engine durably held the
    /// result for a fresh approval. Neither `Done` (the gate is not approved)
    /// nor `Waiting` (no open question exists): a held state of its own, so
    /// the rail never counts it as done and the step's word says what it is.
    Held,
}

impl StepState {
    /// A stable key for debug selectors and state.
    pub fn key(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Idle => "idle",
            Self::Skipped => "skipped",
            Self::Held => "held",
        }
    }

    /// The row's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Waiting => "waiting on you",
            Self::Idle => "idle",
            Self::Skipped => "skipped",
            Self::Held => "result held",
        }
    }
}

/// One lane of a `per_task` step: a task's own run through that step.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LaneView {
    pub number: u32,
    pub title: String,
    pub state: StepState,
}

/// One workflow step, already ordered and expanded into the rows the run
/// screen draws. A `per_task` step carries one lane per task.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StepView {
    pub id: String,
    /// `None` when the workflow could not be read and the row comes from the
    /// log instead.
    pub kind: Option<StepKind>,
    /// What the step produces, gates or runs: `produces`, `gate`, `skill`.
    pub detail: String,
    pub per_task: bool,
    pub state: StepState,
    /// The gate's last outcome, or the question's open/answered state.
    pub note: Option<String>,
    pub lanes: Vec<LaneView>,
}

/// An open question in `questions/<NN>.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Question {
    /// The file the answer is written back into.
    pub path: PathBuf,
    pub kind: String,
    pub title: String,
    /// The full markdown body, rendered read-only on the run screen.
    pub body: String,
    pub asked_by: String,
    pub task: Option<String>,
    /// The comma-separated `options:` entries, split and trimmed.
    pub options: Vec<String>,
}

/// One issue folder, as the board and the detail pane show it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Run {
    pub key: RunKey,
    /// The issue folder, canonical so it compares with the host's snapshot
    /// without a filesystem call in a frame.
    pub dir: PathBuf,
    /// Whether `run.md` exists, which tells a run that can only be resumed
    /// from one that has never started.
    pub has_run: bool,
    pub title: String,
    /// The state the record names, from `run.md`, else `spec.md`. Typed, so
    /// every consumer compares one vocabulary instead of the file's strings.
    pub status: RunState,
    pub column: Column,
    /// The engine's durable `held_result: true` marker after an approve-result
    /// `no`; never inferred from prose.
    pub held_result: bool,
    /// The engine's durable `waiting_for: warp-agent` marker: the run is
    /// waiting for warp-agent's door, not for a person or a failing step.
    /// The scanner also reads the older record's stop sentence as a fallback.
    pub waiting_for_door: bool,
    /// `run.md`'s `step`, else the last log row's step.
    pub step: String,
    /// `workflow@revision` when both are recorded.
    pub workflow: String,
    /// How many attempts the log table records.
    pub attempts: usize,
    /// The attempt budget the run records in `run.md`'s `max_attempts` field,
    /// falling back to the newest repair's `of:` front matter for older
    /// records.
    ///
    /// `None` when an old record carries neither, so a card never invents a
    /// budget before anything spent one. This is the run's own budget, not the
    /// compile-time default: a run started with five attempts and three spent
    /// must not read "3 of 3".
    pub attempt_budget: Option<u32>,
    pub tasks_total: usize,
    pub tasks_done: usize,
    /// The tasks with their blockers, in task-number order.
    pub task_rows: Vec<TaskRow>,
    /// The task strip's levels: level 0 has no blockers, level N waits on a
    /// task at level N-1. Empty when there are no task files.
    pub task_levels: Vec<Vec<u32>>,
    /// The first open question; its presence puts the run in Waiting on you.
    pub question: Option<Question>,
    /// Every open question, in file-name order.
    pub open_questions: Vec<Question>,
    /// Every row of `run.md`'s log table, oldest first.
    pub rows: Vec<RunRow>,
    /// `run.md`'s `**Run stopped:**` line, the engine's own sentence about why
    /// a blocked run could not advance. Unlike the live log, it survives the
    /// app restarting.
    pub stop_reason: Option<String>,
    /// `workflow.toml`, whichever copy this run reads: its own, or the
    /// repository's template when the folder carries none.
    pub graph: Option<Workflow>,
    /// The file the graph was read from, so the screen names it.
    pub workflow_path: Option<PathBuf>,
    /// Why `workflow.toml` could not be read, for the run screen's one line.
    pub workflow_note: Option<String>,
    /// The workflow's steps in topological order, or the log's steps when the
    /// graph is missing or unreadable.
    pub steps: Vec<StepView>,
    /// `spec.md`'s body, rendered read-only in the detail pane.
    pub spec: String,
    /// `summary.md`'s body when the issue folder has one, read by the scan so
    /// the result gate can name and preview its evidence without a filesystem
    /// call in a frame. `None` when the folder has no readable summary.
    pub result_summary: Option<String>,
    /// `tasks.md` when the run has one, else a markdown summary built from
    /// `issues/<NN>-*.md`.
    pub tasks: String,
    /// The harness sessions the run's steps recorded, oldest first.
    pub sessions: Vec<Session>,
    /// The repair records the engine wrote, oldest first.
    pub repairs: Vec<Repair>,
    /// The latest attempt's step evidence read from `steps/*.md`, one per
    /// step/task. Not on the door wire: this window is its reader.
    #[serde(skip)]
    pub evidence: Vec<StepEvidence>,
    /// The first artifact problem found while scanning this folder.
    pub note: Option<String>,
    /// When `run.md` says the run started, in UTC. `None` for an older
    /// record without `started:`; a run that has not started has none either.
    pub started: Option<SystemTime>,
    /// Whether the issue folder carries the archive marker. An archived run
    /// still exists in the scan and in the board's archived lens; ordinary
    /// lanes and counts leave it out.
    pub archived: bool,
    /// When the folder last changed: the age the run row and the run strip
    /// show. `run.md`'s own timestamp when it exists, else the folder's.
    pub updated: Option<SystemTime>,
    /// A cheap stamp of the folder and template state this reading came from.
    /// The artifacts screen compares this instead of every transcript string.
    #[serde(skip)]
    pub scan_stamp: u64,
}

impl Run {
    /// The age of the run's newest write in the row's short form: `now`, `3m`,
    /// `2h`, `5d`. `None` when the folder's timestamp cannot be read.
    pub fn age(&self) -> Option<String> {
        age_words(self.updated)
    }

    /// Whether this run is in one of the two states that need a person.
    pub fn needs_attention(&self) -> bool {
        self.column.is_attention()
    }

    /// Whether this record is the engine's durable held-result state: a
    /// blocked, still-open run carrying `held_result: true` and no open
    /// question. The marker separates it from an ordinary block or a failed
    /// gate; a closed record and an open question keep their own states.
    pub fn is_held(&self) -> bool {
        self.held_result && self.status.is_blocked() && self.question.is_none()
    }

    /// The step and task a card's meta line names. `running:` may hold one or
    /// several `step@NN` entries; the first pair wins, then the newest log
    /// row, then the raw step with no task. Raw `step` stays untouched.
    pub fn current_step_and_task(&self) -> (String, Option<u32>) {
        let entries: Vec<&str> = self
            .step
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .collect();
        for entry in &entries {
            if let Some((step, task)) = entry.split_once('@')
                && !step.trim().is_empty()
                && let Ok(number) = task.trim().parse::<u32>()
            {
                return (step.trim().to_owned(), Some(number));
            }
        }
        if let Some(step) = entries.first().copied().filter(|step| *step != "—") {
            if let Some(row) = self.rows.iter().rev().find(|row| row.step == step)
                && let Ok(number) = row.task.trim().parse::<u32>()
            {
                return (step.to_owned(), Some(number));
            }
            return (step.to_owned(), None);
        }
        if let Some(row) = self.rows.last() {
            let task = row.task.trim().parse::<u32>().ok();
            return (row.step.clone(), task);
        }
        ("—".to_owned(), None)
    }

    /// A task's progress through the pinned workflow's per-task lanes. Unknown
    /// tasks have no progress. A plan question with no per-task work is
    /// `Planned`; `Done` requires every applicable per-task lane to be
    /// done/skipped with at least one done.
    pub fn task_progress(&self, number: u32) -> Option<TaskProgress> {
        let task = self.task_rows.iter().find(|task| task.number == number)?;
        if task.skipped.is_some() {
            return Some(TaskProgress::Skipped);
        }
        let lanes: Vec<&LaneView> = self
            .steps
            .iter()
            .filter(|step| step.per_task)
            .filter_map(|step| step.lanes.iter().find(|lane| lane.number == task.number))
            .collect();
        let started = lanes
            .iter()
            .any(|lane| !matches!(lane.state, StepState::Idle | StepState::Skipped));
        let any_done = lanes.iter().any(|lane| lane.state == StepState::Done);
        let all_complete = !lanes.is_empty()
            && lanes
                .iter()
                .all(|lane| matches!(lane.state, StepState::Done | StepState::Skipped))
            && any_done;

        if !started && self.at_question_step() {
            return Some(TaskProgress::Planned);
        }
        if lanes.iter().any(|lane| lane.state == StepState::Failed) {
            return Some(TaskProgress::Failed);
        }
        if lanes.iter().any(|lane| lane.state == StepState::Waiting) {
            return Some(TaskProgress::Waiting);
        }
        if lanes.iter().any(|lane| lane.state == StepState::Running) {
            return Some(TaskProgress::Running);
        }
        if self.status == RunState::Paused && started {
            return Some(TaskProgress::Paused);
        }
        if all_complete {
            return Some(TaskProgress::Done);
        }
        if started {
            Some(TaskProgress::Running)
        } else {
            Some(TaskProgress::NotStarted)
        }
    }

    /// Whether the open question belongs to a question step (the plan gate in
    /// the shipped template); a harness question is not a plan gate.
    fn at_question_step(&self) -> bool {
        self.question.as_ref().is_some_and(|question| {
            self.steps
                .iter()
                .any(|step| step.id == question.asked_by && step.kind == Some(StepKind::Question))
        })
    }
}

/// The UTC instant an RFC 3339 timestamp with second precision names.
///
/// `run.md` writes its `started:` in this dialect, the same second-precision
/// UTC shape the engine's own writer uses. Anything else is `None`: a
/// malformed or timezone-less stamp never becomes a made-up start for the
/// elapsed total.
pub fn parse_stamp(stamp: &str) -> Option<SystemTime> {
    let (date, rest) = stamp.trim().split_once('T')?;
    let rest = rest.strip_suffix('Z').unwrap_or(rest);
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    if date.next().is_some()
        || !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return None;
    }
    let mut clock = rest.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    if clock.next().is_some()
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..61).contains(&second)
    {
        return None;
    }
    let seconds = days_from_civil(year, month, day)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?;
    u64::try_from(seconds)
        .ok()
        .map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds))
}

/// Days since 1970-01-01 for a civil date, the inverse of the engine's own
/// civil-date conversion.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let month_prime = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * month_prime + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod stamp_tests {
    use super::*;

    #[test]
    fn a_normal_utc_stamp_keeps_its_instant() {
        assert_eq!(parse_stamp("1970-01-01T00:00:00Z"), Some(UNIX_EPOCH));
        assert_eq!(
            parse_stamp("2026-12-28T12:34:56Z"),
            Some(UNIX_EPOCH + Duration::from_secs(1_798_461_296))
        );
        assert_eq!(
            parse_stamp("2026-12-28T12:34:56"),
            parse_stamp("2026-12-28T12:34:56Z")
        );
        assert_eq!(parse_stamp("1969-12-31T23:59:59Z"), None);
    }

    #[test]
    fn an_out_of_range_or_huge_year_returns_none_without_panicking() {
        assert_eq!(parse_stamp("300000000000-05-01T00:00:00Z"), None);
        assert_eq!(parse_stamp("99999999999999999999-05-01T00:00:00Z"), None);
        assert_eq!(parse_stamp("0000-05-01T00:00:00Z"), None);
        assert_eq!(parse_stamp("-5-05-01T00:00:00Z"), None);
        assert_eq!(parse_stamp("10000-05-01T00:00:00Z"), None);
        assert!(parse_stamp("9999-12-31T23:59:59Z").is_some());
    }
}

/// A timestamp as a row shows it: `now`, `3m`, `2h`, `5d`.
pub fn age_words(at: Option<SystemTime>) -> Option<String> {
    let elapsed = at?.elapsed().ok()?;
    let seconds = elapsed.as_secs();
    Some(match seconds {
        0..=59 => "now".to_owned(),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    })
}

/// One harness session a step recorded, read from `sessions/<step>[-task-NN].md`.
///
/// The door is the only place that knows a session id, so the harness writes one
/// short markdown file per step and task: the id, what kind of session it was,
/// which attempt, how it ended, and the transcript the person actually wants to
/// read. The run screen shows them beside the engine's own log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Session {
    /// The session id the door named.
    pub session: String,
    /// The harness backend (`opencode`, `dsh`, …).
    pub harness: String,
    pub step: String,
    /// The task, when the step is per task.
    pub task: Option<String>,
    pub attempt: String,
    /// `done`, `failed` or `timed-out`.
    pub status: String,
    /// When the harness recorded it, as it wrote it.
    pub updated: String,
    /// The transcript's text.
    pub text: String,
    /// The file it was read from, so a screen can open exactly this session.
    ///
    /// Not on the wire: the door's document describes a session by its
    /// fields, and only this window has the folder it came from.
    #[serde(skip)]
    pub path: PathBuf,
}

/// One repair record in `repairs/<NN>.md`, oldest first on the run.
///
/// The engine writes one per failed attempt and its body is the reason the
/// step stopped. That reason is the only one that outlives the app: the host's
/// live log is per window, so a run opened after a restart has nothing else to
/// say why it is blocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Repair {
    /// The step that failed.
    pub step: String,
    /// The task, when the step is per task.
    pub task: Option<String>,
    /// The attempt number.
    pub attempt: String,
    /// The attempt budget that attempt was spent from.
    pub of: String,
    /// `blocked`, `failed` or `timed-out`.
    pub outcome: String,
    /// When it was written, RFC 3339 UTC.
    pub at: String,
    /// The body after the heading: the engine's one-line reason.
    pub summary: String,
    /// The file it was read from, for the screen that opens it.
    ///
    /// Not on the wire, as [`Session::path`].
    #[serde(skip)]
    pub path: PathBuf,
}

/// Which `.flow/` slot a repository flow occupies.
///
/// This is the store's serializable reading of the engine's
/// [`FlowRef`]: the legacy default slot (`workflow.toml`) or a named
/// (`<id>.toml`) flow. The engine still owns the path and identity rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FlowSource {
    /// The legacy `<repo>/.flow/workflow.toml` default.
    Legacy,
    /// An additional `<repo>/.flow/<id>.toml` flow.
    Named,
}

/// One repository flow, as the scan hands it to the UI.
///
/// The summary is built from the engine's [`warp_flow_core::flows::FlowSet`],
/// so the store never reimplements discovery, validation or the default rule.
/// A broken file is still a flow entry, with its [`FlowView::problem`], and not
/// a hidden file or a fabricated valid graph. `id` is `None` only for a legacy
/// file whose identity could not be read; a named flow always carries its file
/// id even when its contents are broken.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FlowView {
    /// The flow's identity: a named flow's id, or the legacy flow's embedded
    /// `Workflow.name`. `None` only when the legacy file could not be read.
    pub id: Option<String>,
    /// The `.flow/` slot the flow occupies.
    pub source: FlowSource,
    /// The flow file the summary was read from.
    pub path: PathBuf,
    /// The revision the file records, when its TOML was readable.
    pub revision: Option<u32>,
    /// The parsed and validated graph, present only for a usable flow.
    pub graph: Option<Workflow>,
    /// How many steps the parsed graph declares; zero when there is no graph.
    pub steps: usize,
    /// How many gate steps the parsed graph declares; zero without a graph.
    pub gates: usize,
    /// Why the flow cannot be used, or `None` when it is valid.
    pub problem: Option<String>,
}

impl FlowView {
    /// Whether the flow is valid and can be rendered or run.
    pub fn is_valid(&self) -> bool {
        self.problem.is_none() && self.graph.is_some()
    }

    /// A human label for the flow: its identity, or the unreadable legacy file
    /// name when the identity could not be read.
    pub fn label(&self) -> String {
        match &self.id {
            Some(id) => id.clone(),
            None => format!("{} (unreadable)", layout::file_name(&self.path)),
        }
    }

    /// The engine's slot reference for this flow, when its identity is known.
    pub fn flow_ref(&self) -> Option<FlowRef> {
        match self.source {
            FlowSource::Legacy => Some(FlowRef::Legacy),
            FlowSource::Named => self.id.clone().map(FlowRef::Named),
        }
    }
}

impl From<&FlowEntry> for FlowView {
    fn from(entry: &FlowEntry) -> Self {
        let source = match &entry.source {
            FlowRef::Legacy => FlowSource::Legacy,
            FlowRef::Named(_) => FlowSource::Named,
        };
        let (steps, gates) = entry.workflow.as_ref().map_or((0, 0), |workflow| {
            (
                workflow.steps.len(),
                workflow
                    .steps
                    .iter()
                    .filter(|step| step.kind == StepKind::Gate)
                    .count(),
            )
        });
        Self {
            id: entry.id.clone(),
            source,
            path: entry.path.clone(),
            revision: entry.revision,
            graph: entry.workflow.clone(),
            steps,
            gates,
            problem: entry.problem.clone(),
        }
    }
}

/// One configured repository.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RepoView {
    /// The configured path (absolute when it came through settings).
    pub path: PathBuf,
    /// The folder name the rail shows.
    pub name: String,
    /// Git's top level, when the path opened as a repository.
    pub root: Option<PathBuf>,
    /// Whether the working tree has uncommitted changes.
    pub dirty: bool,
    /// Why the repository or its `.scratch/` could not be read.
    pub note: Option<String>,
    /// How many gate steps the repository's legacy `.flow/workflow.toml`
    /// defines. Kept for existing consumers while the Repos list still reads
    /// the singular count; per-flow step and gate counts live on
    /// [`RepoView::flows`].
    pub gates: usize,
    /// Every flow file in the repository's `.flow/` folder: the legacy flow
    /// first, then named flows in id order, broken ones included with their
    /// problem. Empty when the repository has no flows or the flow set could
    /// not be discovered ([`RepoView::flows_problem`] then says why).
    ///
    /// Not on the board door: warp-flow's protocol-1 `runs` payload keeps its
    /// existing schema and field shape, so the window's snapshot is this
    /// field's only reader.
    #[serde(skip)]
    pub flows: Vec<FlowView>,
    /// Why the repository's flow set could not be discovered, for example two
    /// files claiming one identity. `None` when discovery succeeded, even when
    /// individual flows are broken. Not on the board door, as `flows`.
    #[serde(skip)]
    pub flows_problem: Option<String>,
    /// The owner of the repository's live run lock when some warp-flow
    /// process is driving a run here right now (`pid N · warp-flow V · since
    /// …`), or `None` when no driver holds it. Read from the OS lock, so a
    /// stale file left by a crash is not a driver. Not on the board door.
    #[serde(skip)]
    pub driver: Option<String>,
    pub runs: Vec<Run>,
}

impl RepoView {
    /// How many flows the repository has, broken ones included: the count the
    /// Repos list shows once it reads flow summaries.
    pub fn flow_count(&self) -> usize {
        self.flows.len()
    }

    /// The runs the ordinary lists and counts leave in: archived runs are
    /// hidden from them until restored, and stay reachable through the board's
    /// Archived lens (not through this reading).
    pub fn active_runs(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|run| !run.archived)
    }

    /// Runs per state in the design's summary order: attention first, then
    /// work in flight, quiet lanes, and landed last.
    pub fn state_counts(&self) -> Vec<(Column, usize)> {
        Column::BOARD
            .into_iter()
            .map(|column| {
                let count = self
                    .active_runs()
                    .filter(|run| run.column == column)
                    .count();
                (column, count)
            })
            .filter(|(_, count)| *count > 0)
            .collect()
    }

    /// How many runs in this repository need a person.
    pub fn needs_attention(&self) -> usize {
        self.active_runs()
            .filter(|run| run.needs_attention())
            .count()
    }

    /// Whether this repository wants a person: a waiting/blocked run or an
    /// uncommitted working tree. The list's attention filter and its summary
    /// both read this one definition.
    pub fn wants_attention(&self) -> bool {
        self.dirty || self.needs_attention() > 0
    }

    /// The newest run write, for ordering the rows.
    pub fn newest_updated(&self) -> Option<SystemTime> {
        self.active_runs().filter_map(|run| run.updated).max()
    }

    /// The age of this repository's newest run, for the row's right edge.
    pub fn newest_age(&self) -> Option<String> {
        self.newest_updated().and_then(|at| age_words(Some(at)))
    }
}

/// One scan of every configured repository. Equality is what keeps an
/// unchanged poll from repainting the window.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Snapshot {
    pub repos: Vec<RepoView>,
}

/// One scope's counts: the single reading every surface that numbers a scope
/// shows — the Runs list sentence, the board's stat line, the title bar and
/// the rail pip — so the same screen cannot count three populations.
///
/// `attention` is **Waiting + Blocked only**: a paused run is a stop a person
/// chose and a triage run is one waiting for a spec, so neither needs anyone.
/// `dirty` is a repository fact reported beside the runs and never added to
/// `attention`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ScopeCounts {
    pub attention: usize,
    pub waiting: usize,
    pub blocked: usize,
    pub running: usize,
    pub paused: usize,
    pub triage: usize,
    pub ready: usize,
    /// [`Column::Merged`]: a run that landed.
    pub landed: usize,
    pub total: usize,
    pub dirty: usize,
}

impl ScopeCounts {
    /// Count `runs` lane by lane; `dirty` is passed in because it is a fact
    /// about the repositories in scope, not about any run.
    pub fn from_runs<'a>(runs: impl Iterator<Item = &'a Run>, dirty: usize) -> Self {
        let mut counts = Self {
            dirty,
            ..Self::default()
        };
        for run in runs {
            counts.total += 1;
            match run.column {
                Column::Triage => counts.triage += 1,
                Column::Ready => counts.ready += 1,
                Column::Running => counts.running += 1,
                Column::Waiting => counts.waiting += 1,
                Column::Blocked => counts.blocked += 1,
                Column::Paused => counts.paused += 1,
                Column::Merged => counts.landed += 1,
            }
        }
        counts.attention = counts.waiting + counts.blocked;
        counts
    }
}

impl Snapshot {
    /// Every run, in repository order then issue-folder order.
    pub fn runs(&self) -> impl Iterator<Item = &Run> {
        self.repos.iter().flat_map(|repo| repo.runs.iter())
    }

    /// Every run the ordinary counts and lists read: archived runs are still
    /// in the snapshot for the archived lens and for an open detail, but they
    /// leave the global counts until restored.
    pub fn active_runs(&self) -> impl Iterator<Item = &Run> {
        self.runs().filter(|run| !run.archived)
    }

    /// The runs for one repository, or every run when `repo` is `None`.
    pub fn runs_for(&self, repo: Option<&Path>) -> impl Iterator<Item = &Run> {
        self.repos
            .iter()
            .filter(move |view| repo.is_none_or(|path| view.path == path))
            .flat_map(|view| view.runs.iter())
    }

    /// [`Snapshot::runs_for`] without archived runs.
    pub fn active_runs_for(&self, repo: Option<&Path>) -> impl Iterator<Item = &Run> {
        self.runs_for(repo).filter(|run| !run.archived)
    }

    /// Every lane's count across the whole board, in workflow order, zeros
    /// included. The title bar, board header and list summaries all read this
    /// one vocabulary.
    pub fn lane_counts(&self) -> Vec<(Column, usize)> {
        Column::ALL
            .into_iter()
            .map(|column| {
                let count = self
                    .active_runs()
                    .filter(|run| run.column == column)
                    .count();
                (column, count)
            })
            .collect()
    }

    /// The run with `key`, if the snapshot still holds it.
    pub fn find(&self, key: &RunKey) -> Option<&Run> {
        self.runs().find(|run| &run.key == key)
    }

    /// How many runs the selected scope holds.
    pub fn run_count(&self, repo: Option<&Path>) -> usize {
        self.active_runs_for(repo).count()
    }

    /// How many runs in the selected scope wait on a person.
    pub fn waiting_count(&self, repo: Option<&Path>) -> usize {
        self.active_runs_for(repo)
            .filter(|run| run.column == Column::Waiting)
            .count()
    }

    /// How many runs in the selected scope are running right now.
    pub fn running_count(&self, repo: Option<&Path>) -> usize {
        self.active_runs_for(repo)
            .filter(|run| run.column == Column::Running)
            .count()
    }

    /// How many runs in the selected scope landed.
    pub fn landed_count(&self, repo: Option<&Path>) -> usize {
        self.active_runs_for(repo)
            .filter(|run| run.column == Column::Merged)
            .count()
    }

    /// The selected scope's counts: every run's lane, and how many of that
    /// scope's repositories have an uncommitted tree.
    pub fn scope_counts(&self, repo: Option<&Path>) -> ScopeCounts {
        let dirty = self
            .repos
            .iter()
            .filter(|view| repo.is_none_or(|path| view.path == path))
            .filter(|view| view.dirty)
            .count();
        ScopeCounts::from_runs(self.active_runs_for(repo), dirty)
    }

    /// How many runs in the selected scope need a person: waiting on you or
    /// blocked, the two lanes that take a hue. The same predicate the list
    /// sentence reads, because both read [`Snapshot::scope_counts`].
    pub fn need_you_count(&self, repo: Option<&Path>) -> usize {
        self.scope_counts(repo).attention
    }

    /// The repository view for `path`.
    pub fn repo(&self, path: &Path) -> Option<&RepoView> {
        self.repos.iter().find(|repo| repo.path == path)
    }
}
