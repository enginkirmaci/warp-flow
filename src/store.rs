//! The store: settings and the scanned snapshot the board renders.
//!
//! The issue folder is the protocol (ADR-0009), so the store reads markdown and
//! derives everything else. It holds no gpui types: the window runs [`scan`]
//! on the background executor and only adopts a snapshot that differs from the
//! one it already shows.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use warp_flow_core::artifact::{Document, Issue, Status, Task};
use warp_flow_core::graph::{Step, StepKind, Workflow};
use warp_flow_core::layout;
use warp_flow_core::worktree::Repo;
use warpui_kit_platform::config::Store;
use warpui_kit_platform::paths;

use crate::paths::AppPaths;

/// How often the UI re-reads the engine's files while the app runs.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// `~/.warp/flow/settings.json`: the remembered repositories. The platform
/// store adds `schema_version`; this is the whole typed document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Repositories the app shows, in the order the owner added them.
    pub repos: Vec<PathBuf>,
    /// The settings screen's reduce-motion switch: the family's motion is on
    /// unless a person (or the desktop) turns it off. Additive, so an older
    /// document without the key reads as `false`.
    pub reduce_motion: bool,
    /// Repositories the owner starred. The list shows them in a Favorites band
    /// above the rest, and nothing else changes: a favorite is a shortcut, not
    /// a filter.
    pub favorites: Vec<PathBuf>,
    /// The list pane's dragged width, when the owner moved it. `None` is the
    /// design's 432; the shell clamps whatever is stored.
    pub list_width: Option<f32>,
    /// The door's catalog as it last answered: the harnesses, their models and
    /// each model's effort variants. The workflow editor offers these as
    /// choices, and caching them means the editor still works with the door
    /// closed — a stale list is better than an empty one.
    pub catalog: Vec<CatalogEntry>,
    /// Which run events the window announces, and whether the desktop hears
    /// about them too. Additive, so an older document reads the defaults.
    pub notifications: Notifications,
}

/// Serializes this process's read-modify-write updates. The kit's typed
/// `Store::update` locks only its write, so the app holds one lock across the
/// whole load, mutation and save.
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

fn settings_guard() -> MutexGuard<'static, ()> {
    SETTINGS_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which run events the window announces, and where.
///
/// An enabled event always draws the window's own card; `desktop` adds the OS
/// notification for a person who is in another window. It is off by default:
/// the window's card is enough until someone asks for the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// A run stopped to ask a person a question.
    pub waiting: bool,
    /// A run blocked.
    pub blocked: bool,
    /// A run finished.
    pub finished: bool,
    /// Send an enabled event to the desktop too.
    pub desktop: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            waiting: true,
            blocked: true,
            finished: true,
            desktop: false,
        }
    }
}

/// One harness in the cached catalog.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogEntry {
    /// The harness's id, such as `dsh`.
    pub id: String,
    /// The harness's label, for a person.
    pub label: String,
    /// The models this harness publishes.
    pub models: Vec<CatalogModelEntry>,
}

/// One model in the cached catalog.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogModelEntry {
    /// The model's key, which is what a step names.
    pub key: String,
    /// The reasoning efforts this model offers.
    pub variants: Vec<String>,
}

impl Settings {
    /// The one store over `~/.warp/flow/settings.json`, serialized for writes.
    fn store() -> Store<Self> {
        Store::<Self>::new(AppPaths::settings_file())
            .preserving_unknown()
            .with_lock()
    }

    /// Read the settings; a missing or unreadable file is the defaults.
    pub fn load() -> Self {
        Self::store().load().unwrap_or_default()
    }

    /// Write the settings back, best effort. The document is small and this
    /// runs on launch, never in a frame.
    pub fn save(&self) {
        let _guard = settings_guard();
        let _ = Self::store().save(self);
    }

    /// Change one field against the document on disk, best effort.
    ///
    /// Screens keep snapshots for rendering; persisting a whole stale snapshot
    /// would silently revert another screen's field (the window's repositories
    /// against Settings' motion switch, for example). Every mutation names the
    /// field it owns and lets the store read-modify-write the rest.
    pub fn update(mutate: impl FnOnce(&mut Self)) {
        let _guard = settings_guard();
        let store = Self::store();
        let mut mutate = Some(mutate);
        let mut applied = false;
        let result = store.update(|saved| {
            applied = true;
            if let Some(mutate) = mutate.take() {
                mutate(saved);
            }
        });
        if result.is_err() && !applied {
            // `Store::load` refuses a corrupt, unversioned or older document.
            // Settings are a best-effort cache of the user's choices: start
            // from defaults, apply this field, and repair the file. A newer
            // schema is still protected by `Store::save`'s `ensure_writable`.
            let mut fresh = Self::default();
            if let Some(mutate) = mutate.take() {
                mutate(&mut fresh);
            }
            let _ = store.save(&fresh);
        }
    }

    /// Remember the `--repo` arguments, keeping the existing order and adding
    /// new paths at the end. Returns whether anything changed.
    pub fn remember(&mut self, paths: &[PathBuf]) -> bool {
        let mut changed = false;
        for path in paths {
            let path = absolute(path);
            if !self.repos.contains(&path) {
                self.repos.push(path);
                changed = true;
            }
        }
        changed
    }

    /// Whether `path` is starred.
    pub fn is_favorite(&self, path: &Path) -> bool {
        self.favorites.iter().any(|favorite| favorite == path)
    }

    /// Star or unstar `path`. Returns whether the document changed.
    pub fn toggle_favorite(&mut self, path: &Path) -> bool {
        let path = absolute(path);
        match self.favorites.iter().position(|favorite| *favorite == path) {
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(path),
        }
        true
    }

    /// Forget a repository, dropping its star with it.
    pub fn forget(&mut self, path: &Path) {
        self.repos.retain(|repo| repo != path);
        self.favorites.retain(|favorite| favorite != path);
    }
}

/// Resolve a relative repository argument against the launch directory, so a
/// remembered path survives a later launch from another directory.
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// The state an issue folder is in, read from its `run.md`, else its
/// `spec.md`.
///
/// This is the one vocabulary the window, the door and the board compare
/// against. The file strings are the protocol's, so the variants keep them
/// exactly; a status this build does not know is [`RunState::Unknown`], which
/// takes the Triage lane rather than inventing a state.
///
/// It is not [`Column`]: six lanes are the board's reading of a run, and a
/// paused run and a fresh one may share a lane while needing different words
/// and different actions.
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

    /// A run that has not started yet: the queue may pick it up.
    pub fn is_ready(self) -> bool {
        matches!(
            self,
            Self::NeedsTriage | Self::NeedsInfo | Self::ReadyForAgent | Self::ReadyForHuman
        )
    }

    /// The lane this state falls into. An open question outranks the record
    /// while the run can still take the answer; a terminal run that left a
    /// question behind is not waiting on anyone.
    pub fn column(self, question_open: bool) -> Column {
        if question_open && !self.is_terminal() {
            return Column::Waiting;
        }
        match self {
            Self::NeedsTriage | Self::NeedsInfo | Self::Unknown => Column::Triage,
            Self::ReadyForAgent | Self::ReadyForHuman => Column::Ready,
            Self::Running => Column::Running,
            Self::Waiting | Self::Paused => Column::Waiting,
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

/// The board's six lanes: the states the issue folders fall into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Column {
    Triage,
    Ready,
    Running,
    Waiting,
    Blocked,
    Merged,
}

impl Column {
    /// Every lane, left to right: the order the six-column board laid them
    /// out, kept for the keys a probe reads.
    pub const ALL: [Self; 6] = [
        Self::Triage,
        Self::Ready,
        Self::Running,
        Self::Waiting,
        Self::Blocked,
        Self::Merged,
    ];

    /// The lanes in the order the runs list stacks them: the two that need a
    /// person first, then the work in flight, what has not started, and the
    /// landed runs last.
    pub const BOARD: [Self; 6] = [
        Self::Waiting,
        Self::Blocked,
        Self::Running,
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
/// `Needs you`, `Running`, `Landed`, and a way back to all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunFilter {
    #[default]
    All,
    Need,
    Running,
    Landed,
}

impl RunFilter {
    /// Every filter, in the menu's order.
    pub const ALL: [Self; 4] = [Self::All, Self::Need, Self::Running, Self::Landed];

    /// A stable key for debug selectors and state.
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Need => "need",
            Self::Running => "running",
            Self::Landed => "landed",
        }
    }

    /// The menu row's word.
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All runs",
            Self::Need => "Needs you",
            Self::Running => "Running",
            Self::Landed => "Landed",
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
    pub status: Status,
    /// The numbers this task waits on before it may start.
    pub blocked_by: Vec<u32>,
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
    /// `run.md`'s `step`, else the last log row's step.
    pub step: String,
    /// `workflow@revision` when both are recorded.
    pub workflow: String,
    /// How many attempts the log table records.
    pub attempts: usize,
    /// The attempt budget the run's repairs were written against, from the
    /// newest repair's `of:` front matter.
    ///
    /// `None` when the run has written no repair, so a card never invents a
    /// budget before anything spent one. This is the run's own `--max-attempts`,
    /// not the compile-time default: a run started with five attempts and three
    /// spent must not read "3 of 3".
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
    /// `tasks.md` when the run has one, else a markdown summary built from
    /// `issues/<NN>-*.md`.
    pub tasks: String,
    /// The harness sessions the run's steps recorded, oldest first.
    pub sessions: Vec<Session>,
    /// The repair records the engine wrote, oldest first.
    pub repairs: Vec<Repair>,
    /// The first artifact problem found while scanning this folder.
    pub note: Option<String>,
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
    /// How many gate steps the repository's `.flow/workflow.toml` defines. The
    /// Repos list counts them the way a person reads the file, without opening
    /// it.
    pub gates: usize,
    pub runs: Vec<Run>,
}

impl RepoView {
    /// Runs per state in the design's summary order: the two that need a
    /// person first, then running, landed, and the quiet lanes last.
    pub fn state_counts(&self) -> Vec<(Column, usize)> {
        const ORDER: [Column; 6] = [
            Column::Waiting,
            Column::Blocked,
            Column::Running,
            Column::Merged,
            Column::Ready,
            Column::Triage,
        ];
        ORDER
            .into_iter()
            .map(|column| {
                let count = self.runs.iter().filter(|run| run.column == column).count();
                (column, count)
            })
            .filter(|(_, count)| *count > 0)
            .collect()
    }

    /// How many runs in this repository need a person.
    pub fn needs_attention(&self) -> usize {
        self.runs.iter().filter(|run| run.needs_attention()).count()
    }

    /// The age of this repository's newest run, for the row's right edge.
    pub fn newest_age(&self) -> Option<String> {
        self.runs
            .iter()
            .filter_map(|run| run.updated)
            .max()
            .and_then(|at| age_words(Some(at)))
    }
}

/// One scan of every configured repository. Equality is what keeps an
/// unchanged poll from repainting the window.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Snapshot {
    pub repos: Vec<RepoView>,
}

impl Snapshot {
    /// Every run, in repository order then issue-folder order.
    pub fn runs(&self) -> impl Iterator<Item = &Run> {
        self.repos.iter().flat_map(|repo| repo.runs.iter())
    }

    /// The runs for one repository, or every run when `repo` is `None`.
    pub fn runs_for(&self, repo: Option<&Path>) -> impl Iterator<Item = &Run> {
        self.repos
            .iter()
            .filter(move |view| repo.is_none_or(|path| view.path == path))
            .flat_map(|view| view.runs.iter())
    }

    /// The run with `key`, if the snapshot still holds it.
    pub fn find(&self, key: &RunKey) -> Option<&Run> {
        self.runs().find(|run| &run.key == key)
    }

    /// How many runs the selected scope holds.
    pub fn run_count(&self, repo: Option<&Path>) -> usize {
        self.runs_for(repo).count()
    }

    /// How many runs in the selected scope wait on a person.
    pub fn waiting_count(&self, repo: Option<&Path>) -> usize {
        self.runs_for(repo)
            .filter(|run| run.column == Column::Waiting)
            .count()
    }

    /// How many runs in the selected scope are running right now.
    pub fn running_count(&self, repo: Option<&Path>) -> usize {
        self.runs_for(repo)
            .filter(|run| run.column == Column::Running)
            .count()
    }

    /// How many runs in the selected scope landed.
    pub fn landed_count(&self, repo: Option<&Path>) -> usize {
        self.runs_for(repo)
            .filter(|run| run.column == Column::Merged)
            .count()
    }

    /// How many runs in the selected scope need a person: waiting on you or
    /// blocked, the two lanes that take a hue.
    pub fn need_you_count(&self, repo: Option<&Path>) -> usize {
        self.runs_for(repo)
            .filter(|run| run.needs_attention())
            .count()
    }

    /// The repository view for `path`.
    pub fn repo(&self, path: &Path) -> Option<&RepoView> {
        self.repos.iter().find(|repo| repo.path == path)
    }
}

/// How long a repository's dirty mark is reused. `git status` is the scan's
/// most expensive child, and a ten-second-old dot is not a wrong answer for a
/// board read every two seconds.
const DIRTY_TTL: Duration = Duration::from_secs(10);

/// The metadata of one file, as the cache compares it.
type FileStamp = Option<(u64, Option<SystemTime>)>;

/// The filesystem facts that decide what `Repo::open` would answer, without
/// running git to ask it.
///
/// A folder is inside a checkout when it or one of its ancestors holds a
/// `.git` entry, and which root git reports depends on the highest such
/// ancestor (a worktree's `.git` is a file naming a git dir, a checkout's is a
/// directory). `Repo::open` answers both with one `git rev-parse`, but running
/// it per repository per two-second poll is still a process per repository
/// every poll for an answer that only moves with the checkout's topology, so
/// this stamp reads the same facts more cheaply: the folder's own identity and
/// the identity of the `.git` entry the nearest ancestor holds.
///
/// A `.git` entry that appears, disappears or is replaced moves the stamp, so
/// the cached root is dropped exactly when it could be wrong. Nothing inside
/// `.git/` is inspected: its own files change constantly and none of them
/// changes the root.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RepoStamp {
    /// The configured folder's own identity, so a replaced folder re-opens.
    folder: FileStamp,
    /// The nearest ancestor holding `.git`, with that entry's identity.
    marker: Option<(PathBuf, FileStamp)>,
}

impl RepoStamp {
    /// The stamp for `folder` as the filesystem has it now.
    fn of(folder: &Path) -> Self {
        Self {
            folder: fs::metadata(folder)
                .ok()
                .map(|meta| (meta.len(), meta.modified().ok())),
            marker: folder
                .ancestors()
                .find(|dir| dir.join(".git").exists())
                .map(|dir| {
                    let stamp = fs::metadata(dir.join(".git"))
                        .ok()
                        .map(|meta| (meta.len(), meta.modified().ok()));
                    (dir.to_path_buf(), stamp)
                }),
        }
    }
}

/// One issue folder's last reading, and the fingerprint it was read from.
struct CachedRun {
    fingerprint: u64,
    note: Option<String>,
    /// The configured repository path and resolved root this reading came from.
    /// Two configured spellings of one checkout (root and subfolder) keep their
    /// own `Run.key.repo` instead of sharing a key.
    repo_path: PathBuf,
    repo_root: Option<PathBuf>,
    /// The repository template's stamp, for a run whose folder carries no pinned
    /// copy: editing the template changes the graph such a run reads.
    template: FileStamp,
    run: Run,
}

/// One repository's slow answers: its dirty mark and its gate count.
#[derive(Default)]
struct CachedRepo {
    /// The root `Repo::open` resolved for this configured folder, and the
    /// folder's git topology it was resolved from.
    ///
    /// Opening a repository is two `git rev-parse` children — the kit's
    /// `toplevel` call failing into the `is_repository` fallback — and the
    /// answer only changes when the folder stops or starts being a checkout,
    /// which is exactly what [`RepoStamp`] observes.
    opened: Option<(RepoStamp, PathBuf)>,
    /// Why the folder did not open as a repository, with the topology it was
    /// asked under and when.
    ///
    /// A refusal is also cached, but only for [`DIRTY_TTL`]: "not a git
    /// repository" is a fact the next poll can reach with local metadata, while
    /// "git could not run" is transient and must not stick until someone runs
    /// `git init`.
    open_failed: Option<(RepoStamp, Instant, String)>,
    dirty: Option<(Instant, bool)>,
    gates: Option<(FileStamp, usize)>,
}

/// A scan that remembers what it read, so a poll that changed nothing does not
/// parse the same folders again.
///
/// The window owns one for its lifetime. An issue folder is fingerprinted by
/// its files' names, sizes and mtimes; an unchanged folder reuses the `Run`
/// it produced last time. The repository's gate count is cached by the
/// workflow file's metadata, and its dirty mark by a short timeout: those are
/// the two answers that cost a process or a parse on every scan, and neither
/// is a live-updating value on the board.
pub struct Scanner {
    runs: HashMap<(PathBuf, PathBuf), CachedRun>,
    repos: HashMap<PathBuf, CachedRepo>,
}

impl Scanner {
    /// A scanner with no memory.
    pub fn new() -> Self {
        Self {
            runs: HashMap::new(),
            repos: HashMap::new(),
        }
    }

    /// Read every configured repository. This touches the filesystem, so the
    /// window calls it on the background executor, never inside a frame.
    pub fn scan(&mut self, repos: &[PathBuf]) -> Snapshot {
        Snapshot {
            repos: repos
                .iter()
                .map(|path| self.scan_repo(&absolute(path)))
                .collect(),
        }
    }

    fn scan_repo(&mut self, path: &Path) -> RepoView {
        let name = folder_name(path);
        // A configured folder that is not a git repository is still shown: it
        // is the owner's configuration, and hiding it would explain nothing.
        let (root, mut note) = match self.open_repo(path) {
            Ok(root) => (Some(root), None),
            Err(error) => (None, Some(error)),
        };
        let scan_root = root.clone().unwrap_or_else(|| path.to_path_buf());
        let dirty = root.as_deref().is_some_and(|root| self.dirty(root));
        // the repository's own gate steps, read once per scan: the Repos list shows
        // the count, and a bad file is a note on the rows rather than a failed scan
        let gates = self.gate_count(&scan_root);
        let template = template_stamp(root.as_deref());

        let scratch = scan_root.join(".scratch");
        let mut runs = Vec::new();
        let mut seen = BTreeSet::new();
        match fs::read_dir(&scratch) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let dir = entry.path();
                    if !dir.is_dir() || !is_issue_folder(&dir) {
                        continue;
                    }
                    let dir = canonical_dir(&dir);
                    seen.insert(dir.clone());
                    runs.push(self.run(&dir, path, root.as_deref(), note.as_deref(), template));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                note.get_or_insert_with(|| format!("cannot read {}: {error}", scratch.display()));
            }
        }
        // A folder that left the repository is no longer a cached reading. The
        // check is scoped to this repository's `.scratch/`, so forgetting a
        // repository does not evict another one's entries by accident.
        let scratch = canonical_dir(&scratch);
        self.runs.retain(|(repo_path, dir), _| {
            repo_path.as_path() != path || !dir.starts_with(&scratch) || seen.contains(dir)
        });
        runs.sort_by(|a, b| a.key.id.cmp(&b.key.id));

        RepoView {
            path: path.to_path_buf(),
            name,
            root,
            dirty,
            note,
            gates,
            runs,
        }
    }

    /// One issue folder, from the cache when its files have not moved.
    fn run(
        &mut self,
        dir: &Path,
        repo_path: &Path,
        repo_root: Option<&Path>,
        note: Option<&str>,
        template: FileStamp,
    ) -> Run {
        let fingerprint = fingerprint(dir);
        let repo_root_owned = repo_root.map(Path::to_path_buf);
        let cache_key = (repo_path.to_path_buf(), dir.to_path_buf());
        if let Some(cached) = self.runs.get(&cache_key)
            && cached.fingerprint == fingerprint
            && cached.note.as_deref() == note
            && cached.repo_path == repo_path
            && cached.repo_root == repo_root_owned
            && cached.template == template
        {
            return cached.run.clone();
        }
        let scan_stamp = run_stamp(fingerprint, template, repo_path, repo_root, note);
        let run = scan_run(dir, repo_path, repo_root, note, scan_stamp);
        self.runs.insert(
            cache_key,
            CachedRun {
                fingerprint,
                note: note.map(str::to_owned),
                repo_path: repo_path.to_path_buf(),
                repo_root: repo_root_owned,
                template,
                run: run.clone(),
            },
        );
        run
    }

    /// Whether the checkout is dirty, asked at most once per [`DIRTY_TTL`].
    fn dirty(&mut self, root: &Path) -> bool {
        let entry = self.repos.entry(root.to_path_buf()).or_default();
        if let Some((at, dirty)) = entry.dirty
            && at.elapsed() < DIRTY_TTL
        {
            return dirty;
        }
        let dirty = git_dirty(root);
        entry.dirty = Some((Instant::now(), dirty));
        dirty
    }

    /// Git's top level for `folder`, resolved at most once per poll.
    ///
    /// `Repo::open` shells a `git rev-parse` per repository per scan, so a
    /// board polled every two seconds pays a process a repository per poll to
    /// learn something that only changes when a checkout appears or goes away.
    /// The resolved root is kept per folder and dropped when [`RepoStamp`]
    /// moves, which is the same event that invalidates the folder's own
    /// fingerprint: the folder list, the `.git` marker and the folder's
    /// identity.
    ///
    /// A refusal is cached too, because a folder that is not a checkout costs
    /// the same children to say so and says it every poll. The refusal is held
    /// only for [`DIRTY_TTL`] and only while the topology says the same thing:
    /// an absent `.git` is cheap to notice, but "git could not run" (a missing
    /// binary, a lock timeout) must not outlive the moment it was true, so the
    /// short timeout re-asks and the board recovers on its own.
    fn open_repo(&mut self, folder: &Path) -> std::result::Result<PathBuf, String> {
        let stamp = RepoStamp::of(folder);
        let entry = self.repos.entry(folder.to_path_buf()).or_default();

        if let Some((known, root)) = &entry.opened
            && *known == stamp
        {
            return Ok(root.clone());
        }
        if let Some((known, at, error)) = &entry.open_failed
            && *known == stamp
            && at.elapsed() < DIRTY_TTL
        {
            return Err(error.clone());
        }

        match Repo::open(folder) {
            Ok(repo) => {
                entry.opened = Some((stamp, repo.root.clone()));
                entry.open_failed = None;
                Ok(repo.root)
            }
            Err(error) => {
                let message = error.to_string();
                // a changed topology already dropped the old answer; a
                // different folder under the same key cannot happen, because
                // the key is the folder
                entry.opened = None;
                entry.open_failed = Some((stamp, Instant::now(), message.clone()));
                Err(message)
            }
        }
    }

    /// How many gate steps the repository's template declares.
    fn gate_count(&mut self, scan_root: &Path) -> usize {
        let file = layout::workflow_file(scan_root);
        let stamp = fs::metadata(&file)
            .ok()
            .map(|meta| (meta.len(), meta.modified().ok()));
        let entry = self.repos.entry(scan_root.to_path_buf()).or_default();
        if let Some((known, count)) = entry.gates
            && known == stamp
        {
            return count;
        }
        let count = Workflow::read(&file)
            .map(|workflow| {
                workflow
                    .steps
                    .iter()
                    .filter(|step| step.kind == StepKind::Gate)
                    .count()
            })
            .unwrap_or(0);
        entry.gates = Some((stamp, count));
        count
    }
}

impl Default for Scanner {
    fn default() -> Self {
        Self::new()
    }
}

/// Read every configured repository, with no memory between calls.
pub fn scan(repos: &[PathBuf]) -> Snapshot {
    Scanner::new().scan(repos)
}

/// A folder's identity for the cache: every descendant's path, size and
/// modified time, hashed in a stable order.
///
/// Reading metadata is the cheap half of a scan; parsing markdown and TOML is
/// the half this avoids. A file added, removed or written moves the
/// fingerprint, and so does a rewrite that keeps its size.
fn fingerprint(dir: &Path) -> u64 {
    let mut state = std::collections::hash_map::DefaultHasher::new();
    fingerprint_into(dir, &mut state);
    state.finish()
}

fn fingerprint_into(dir: &Path, state: &mut impl Hasher) {
    let Ok(entries) = fs::read_dir(dir) else {
        false.hash(state);
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        // Use the entry's own metadata so a directory symlink is hashed but
        // never followed: `.scratch/<issue>/loop -> .` must not recurse
        // forever on every scan.
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        path.hash(state);
        metadata.len().hash(state);
        metadata.modified().ok().hash(state);
        if metadata.is_dir() {
            fingerprint_into(&path, state);
        } else if metadata.file_type().is_symlink()
            && let Ok(target) = fs::metadata(&path)
        {
            // A symlinked file's target can change without the link moving;
            // hash its stamp without walking a symlinked directory.
            if !target.is_dir() {
                target.len().hash(state);
                target.modified().ok().hash(state);
            }
        }
    }
}

/// The metadata that decides whether a repository's workflow template changed.
fn template_stamp(repo_root: Option<&Path>) -> FileStamp {
    repo_root
        .and_then(|root| fs::metadata(layout::workflow_file(root)).ok())
        .map(|meta| (meta.len(), meta.modified().ok()))
}

/// The identity of one scanned reading: folder metadata, template stamp,
/// repository spelling and the scan's note. Two readings with the same stamp
/// produced the same `Run` for practical purposes; the screen uses it to avoid
/// comparing whole transcripts on every refresh.
fn run_stamp(
    fingerprint: u64,
    template: FileStamp,
    repo_path: &Path,
    repo_root: Option<&Path>,
    note: Option<&str>,
) -> u64 {
    let mut state = std::collections::hash_map::DefaultHasher::new();
    fingerprint.hash(&mut state);
    template.hash(&mut state);
    repo_path.hash(&mut state);
    repo_root.hash(&mut state);
    note.hash(&mut state);
    state.finish()
}

/// Whether one log row is an attempt the engine actually spent.
///
/// An "attempt" is work the engine tried, not every log row: a `sent-back` row
/// records the edge a step took, a `waiting` row says a question was asked, and
/// a `skipped` row is a disabled step that never ran. Counting those made a
/// three-round rework read as six attempts. This is the one rule the scan and
/// the run screen's blocked card share, so the two cannot disagree about how
/// much of a budget is spent.
pub fn is_attempt_row(row: &RunRow) -> bool {
    !row.outcome.starts_with("sent-back:") && row.outcome != "skipped" && row.outcome != "waiting"
}

/// How many attempts one step has recorded in `run`.
pub fn step_attempts(run: &Run, step: &str) -> usize {
    run.rows
        .iter()
        .filter(|row| row.step == step && is_attempt_row(row))
        .count()
}

/// A `.scratch/` child is an issue folder when it holds one of the protocol's
/// files or its task directory. Other scratch folders are not runs.
fn is_issue_folder(dir: &Path) -> bool {
    dir.join("run.md").is_file()
        || dir.join("spec.md").is_file()
        || dir.join("issues").is_dir()
        || dir.join("questions").is_dir()
        || dir.join("repairs").is_dir()
        || layout::pinned_workflow(dir).is_file()
}

fn scan_run(
    dir: &Path,
    repo_path: &Path,
    repo_root: Option<&Path>,
    repo_note: Option<&str>,
    scan_stamp: u64,
) -> Run {
    let dir = &canonical_dir(dir);
    let id = folder_name(dir);
    // The repository's note (not a git checkout, an unreadable `.scratch/`) is
    // context for every run; an artifact problem belongs to this folder only.
    let mut note = repo_note.map(str::to_owned);

    // spec.md: the title, the fallback status, and the prose the detail shows.
    let spec_doc = read_doc(&dir.join("spec.md"), &mut note);
    let spec = spec_doc
        .as_ref()
        .map(|doc| doc.body.clone())
        .unwrap_or_default();
    let title = first_heading(&spec).unwrap_or_else(|| id.clone());
    let spec_status = spec_doc.as_ref().and_then(|doc| doc.value("status"));

    // run.md: status, step, workflow and the log table.
    let run_doc = read_doc(&dir.join("run.md"), &mut note);
    let run_body = run_doc.as_ref().map(|doc| doc.body.as_str()).unwrap_or("");
    let status = RunState::read(
        run_doc.as_ref().and_then(|doc| doc.value("status")),
        spec_status,
    );
    let rows = table_rows(run_body);
    // An "attempt" is work the engine tried, not every log row: a `sent-back`
    // row records the edge a step took, a `waiting` row says a question was
    // asked, and a `skipped` row is a disabled step that never ran. Counting
    // those made a three-round rework read as six attempts.
    let attempts = rows.iter().filter(|row| is_attempt_row(row)).count();
    let stop_reason = run_body
        .lines()
        .find_map(|line| line.trim().strip_prefix("**Run stopped:**"))
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned);
    // `running:` names every step in flight, comma separated; a run with one
    // step in flight reads the same as it always did.
    let step = run_doc
        .as_ref()
        .and_then(|doc| doc.value("running"))
        .map(str::to_owned)
        .or_else(|| rows.last().map(|row| row.step.clone()))
        .unwrap_or_else(|| "—".to_owned());

    // workflow.toml: the graph the run screen draws. A missing or unreadable
    // copy is a note and a log-only fallback, never a failed scan.
    let mut workflow_note = None;
    let workflow_read = read_workflow(dir, repo_root, &mut workflow_note);
    let workflow_path = workflow_read.as_ref().map(|(_, path)| path.clone());
    let graph = workflow_read.map(|(workflow, _)| workflow);
    let workflow = workflow_name(run_doc.as_ref())
        .or_else(|| {
            graph
                .as_ref()
                .map(|graph| format!("{}@{}", graph.name, graph.revision))
        })
        .unwrap_or_else(|| "—".to_owned());

    // questions/: an open one outranks the status.
    let open_questions = open_questions(&dir.join("questions"), &mut note);
    let question = open_questions.first().cloned();
    let (tasks_markdown, task_rows, tasks_done) = read_tasks(dir, &mut note);
    let tasks_total = task_rows.len();
    let task_levels = task_levels(&task_rows);
    let sessions = read_sessions(&dir.join("sessions"), &mut note);
    let repairs = read_repairs(&dir.join("repairs"), &mut note);
    // The budget is the run's own, not a compile-time default: a repair records
    // the `of:` it was written against, so the newest one states the budget a
    // retry will spend. `None` before anything failed, which is what stops a
    // card from reading "3 of 3" before the budget was touched.
    let attempt_budget = repairs
        .iter()
        .max_by(|left, right| left.at.cmp(&right.at))
        .and_then(|repair| repair.of.trim().parse::<u32>().ok())
        .filter(|budget| *budget > 0);
    let steps = match &graph {
        Some(graph) => step_views(graph, &rows, &task_rows, &open_questions, status, &step),
        None => log_steps(&rows, &open_questions),
    };

    Run {
        key: RunKey {
            repo: repo_path.to_path_buf(),
            id,
        },
        dir: dir.to_path_buf(),
        has_run: dir.join("run.md").is_file(),
        title,
        column: Column::from_state(status, question.is_some()),
        status,
        step,
        workflow,
        attempts,
        attempt_budget,
        tasks_total,
        tasks_done,
        task_rows,
        task_levels,
        question,
        open_questions,
        rows,
        stop_reason,
        graph,
        workflow_path,
        workflow_note,
        steps,
        spec,
        tasks: tasks_markdown,
        sessions,
        repairs,
        note,
        // the age a row shows: `run.md`'s own write, else the folder's
        updated: modified_at(&dir.join("run.md")).or_else(|| modified_at(dir)),
        scan_stamp,
    }
}

/// A path's last write, when the filesystem reports one.
fn modified_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

/// A parsed artifact: the body the detail renders and, when the file has one,
/// its front matter. A malformed document keeps its raw text as the body and
/// records the parse problem, so one bad fence never hides a run.
struct DocView {
    body: String,
    document: Option<Document>,
}

impl DocView {
    fn value(&self, key: &str) -> Option<&str> {
        self.document.as_ref().and_then(|doc| doc.front.get(key))
    }
}

fn read_doc(path: &Path, note: &mut Option<String>) -> Option<DocView> {
    let text = fs::read_to_string(path).ok()?;
    match Document::parse(&text) {
        Ok(document) => {
            let body = document.body.clone();
            Some(DocView {
                body,
                document: Some(document),
            })
        }
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", path.display()));
            Some(DocView {
                body: text,
                document: None,
            })
        }
    }
}

/// The first `# ` heading of a markdown body.
fn first_heading(body: &str) -> Option<String> {
    body.lines().find_map(|line| {
        line.strip_prefix("# ")
            .map(str::trim)
            .filter(|heading| !heading.is_empty())
            .map(str::to_owned)
    })
}

/// `run.md`'s workflow and revision, when it records one.
fn workflow_name(document: Option<&DocView>) -> Option<String> {
    let name = document.and_then(|doc| doc.value("workflow"))?;
    Some(match document.and_then(|doc| doc.value("revision")) {
        Some(revision) => format!("{name}@{revision}"),
        None => name.to_owned(),
    })
}

/// Read the workflow a run uses: its own pinned copy, else the repository's
/// `.flow/workflow.toml` template. A missing or unreadable file is a note and a
/// log-only fallback, never a failed scan.
fn read_workflow(
    dir: &Path,
    root: Option<&Path>,
    note: &mut Option<String>,
) -> Option<(Workflow, PathBuf)> {
    // The run's own copy first: that is the revision it started on. A folder
    // that carries none reads the repository's template, which is what a run
    // started by hand or by the CLI uses.
    let copy = layout::pinned_workflow(dir);
    let path = if copy.is_file() {
        copy
    } else {
        match root.map(layout::workflow_file) {
            Some(template) if template.is_file() => template,
            _ => copy,
        }
    };
    match Workflow::read(&path) {
        Ok(workflow) => Some((workflow, path)),
        Err(_) => {
            // The screen states this in one line; a TOML error's own text can
            // span several, so it is not carried into the row.
            note.get_or_insert_with(|| {
                if path.is_file() {
                    "workflow.toml could not be read — showing the run log's steps.".to_owned()
                } else {
                    "workflow.toml is missing — showing the run log's steps.".to_owned()
                }
            });
            None
        }
    }
}

/// The five-cell rows of `run.md`'s log table, header and separator dropped.
fn table_rows(body: &str) -> Vec<RunRow> {
    let mut rows = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if !line.starts_with('|') || !line.ends_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 5 || cells[0] == "Step" {
            continue;
        }
        if cells
            .iter()
            .all(|cell| !cell.is_empty() && cell.chars().all(|c| c == '-' || c == ':'))
        {
            continue;
        }
        rows.push(RunRow {
            step: cells[0].to_owned(),
            task: cells[1].to_owned(),
            attempt: cells[2].to_owned(),
            outcome: cells[3].to_owned(),
            at: cells[4].to_owned(),
        });
    }
    rows
}

/// Every `state: open` question, in file-name order.
fn open_questions(dir: &Path, note: &mut Option<String>) -> Vec<Question> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    paths.sort();

    let mut questions = Vec::new();
    for path in paths {
        let Some(document) = read_doc(&path, note) else {
            continue;
        };
        if document.value("state") != Some("open") {
            continue;
        }
        let title = first_heading(&document.body).unwrap_or_else(|| folder_name(&path));
        questions.push(Question {
            path,
            kind: document.value("kind").unwrap_or("question").to_owned(),
            title,
            body: document.body.clone(),
            asked_by: document.value("asked_by").unwrap_or("a step").to_owned(),
            task: document.value("task").map(str::to_owned),
            options: question_options(&document),
        });
    }
    questions
}

/// The `options:` entries: comma-separated, trimmed, empty entries dropped.
fn question_options(document: &DocView) -> Vec<String> {
    document
        .value("options")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|option| !option.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Every `sessions/<step>[-task-NN].md` the run recorded, oldest first.
///
/// One bad file is a note, not a failed scan: the run still shows what it has.
/// Order is by the recorded `updated` stamp (then step and task), because the
/// file names sort by step id and that is not the order the steps ran in.
fn read_sessions(dir: &Path, note: &mut Option<String>) -> Vec<Session> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", dir.display()));
            return Vec::new();
        }
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        let document = match Document::parse(&text) {
            Ok(document) => document,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        sessions.push(Session {
            session: document.front.get("session").unwrap_or("—").to_owned(),
            harness: document.front.get("harness").unwrap_or("—").to_owned(),
            step: document.front.get("step").unwrap_or("—").to_owned(),
            task: document.front.get("task").map(str::to_owned),
            attempt: document.front.get("attempt").unwrap_or("—").to_owned(),
            status: document.front.get("status").unwrap_or("—").to_owned(),
            updated: document.front.get("updated").unwrap_or("").to_owned(),
            text: document.body.trim().to_owned(),
            path: path.clone(),
        });
    }
    sessions.sort_by(|left, right| {
        left.updated
            .cmp(&right.updated)
            .then_with(|| left.step.cmp(&right.step))
            .then_with(|| left.task.cmp(&right.task))
    });
    sessions
}

/// Every `repairs/<NN>.md` the engine wrote, oldest first.
///
/// One bad file is a note, not a failed scan. The order is the recorded `at`
/// stamp (then the attempt number), because the file number is the engine's
/// own sequence and a repair may be appended to a resumed run later.
fn read_repairs(dir: &Path, note: &mut Option<String>) -> Vec<Repair> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", dir.display()));
            return Vec::new();
        }
    };
    let mut repairs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        let document = match Document::parse(&text) {
            Ok(document) => document,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        // The body opens with the engine's own heading and then the reason;
        // the reason is what a person reads on the blocked card.
        let summary = document
            .body
            .lines()
            .skip_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned();
        repairs.push(Repair {
            step: document.front.get("step").unwrap_or("—").to_owned(),
            task: document.front.get("task").map(str::to_owned),
            attempt: document.front.get("attempt").unwrap_or("—").to_owned(),
            of: document.front.get("of").unwrap_or("—").to_owned(),
            outcome: document.front.get("outcome").unwrap_or("—").to_owned(),
            at: document.front.get("at").unwrap_or("").to_owned(),
            summary,
            path: path.clone(),
        });
    }
    repairs.sort_by(|left, right| {
        left.at
            .cmp(&right.at)
            .then_with(|| left.step.cmp(&right.step))
            .then_with(|| left.attempt.cmp(&right.attempt))
    });
    repairs
}

/// `tasks.md` when the run has one, else a markdown summary of the task files.
/// The counts come from the task files themselves; a malformed task folder is
/// noted and reads as no tasks.
fn read_tasks(dir: &Path, note: &mut Option<String>) -> (String, Vec<TaskRow>, usize) {
    let authored = read_doc(&dir.join("tasks.md"), note).map(|doc| doc.body);
    match Issue::open(dir) {
        Ok(issue) => {
            let tasks = issue.tasks();
            let done = tasks
                .iter()
                .filter(|task| task.status.is_resolved())
                .count();
            let rows = tasks
                .iter()
                .map(|task| TaskRow {
                    number: task.number,
                    title: task.title.clone(),
                    status: task.status,
                    blocked_by: task.blocked_by.clone(),
                })
                .collect();
            let markdown = authored.unwrap_or_else(|| synthesize_tasks(tasks));
            (markdown, rows, done)
        }
        Err(error) => {
            note.get_or_insert_with(|| error.to_string());
            (
                authored.unwrap_or_else(|| "# Tasks\n\nTask files could not be read.\n".to_owned()),
                Vec::new(),
                0,
            )
        }
    }
}

/// The workflow's steps in topological order. Independent steps keep their
/// declaration order. A cycle or an unknown dependency (which the engine
/// rejects) falls back to declaration order, so a bad copy still draws.
fn topological_steps(workflow: &Workflow) -> Vec<&Step> {
    let mut pending: Vec<&Step> = workflow.steps.iter().collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut ordered = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        // the run waits on the resolved set, not on what the file spells out:
        // an omitted `depends_on` is every step declared before it (ADR-0018)
        let ready = pending.iter().position(|step| {
            workflow
                .dependencies(step)
                .iter()
                .all(|id| done.contains(id))
        });
        let Some(index) = ready else {
            ordered.extend(pending);
            break;
        };
        let step = pending.remove(index);
        done.insert(step.id.clone());
        ordered.push(step);
    }
    ordered
}

/// Expand a workflow into the run screen's rows: one band per step, and one
/// lane per task for a `per_task` step.
fn step_views(
    workflow: &Workflow,
    rows: &[RunRow],
    tasks: &[TaskRow],
    questions: &[Question],
    run_status: RunState,
    run_step: &str,
) -> Vec<StepView> {
    topological_steps(workflow)
        .into_iter()
        .map(|step| {
            let lanes = if step.per_task {
                tasks
                    .iter()
                    .map(|task| lane_view(step, task, tasks, rows, questions, run_status, run_step))
                    .collect()
            } else {
                Vec::new()
            };
            let state = if step.per_task {
                let aggregate = aggregate_state(&lanes);
                if aggregate == StepState::Idle && question_open(step, None, questions) {
                    StepState::Waiting
                } else {
                    aggregate
                }
            } else {
                step_state(step, None, rows, questions, run_status, run_step)
            };
            StepView {
                id: step.id.clone(),
                kind: Some(step.kind),
                detail: step_detail(step),
                per_task: step.per_task,
                state,
                note: step_note(step, rows, questions),
                lanes,
            }
        })
        .collect()
}

/// The fallback when `workflow.toml` cannot be read: one band per step the log
/// names, in first-appearance order.
fn log_steps(rows: &[RunRow], questions: &[Question]) -> Vec<StepView> {
    let mut ids: Vec<String> = Vec::new();
    for row in rows {
        if !ids.contains(&row.step) {
            ids.push(row.step.clone());
        }
    }
    ids.into_iter()
        .map(|id| {
            let latest = rows.iter().rev().find(|row| row.step == id);
            let state = match latest {
                Some(row) if row.outcome == "waiting" => {
                    if questions.iter().any(|question| question.asked_by == id) {
                        StepState::Waiting
                    } else {
                        StepState::Done
                    }
                }
                Some(row) => outcome_state(&row.outcome),
                None => StepState::Idle,
            };
            StepView {
                id,
                kind: None,
                detail: String::new(),
                per_task: false,
                state,
                note: latest.map(|row| format!("last outcome: {}", row.outcome)),
                lanes: Vec::new(),
            }
        })
        .collect()
}

/// One lane of a `per_task` step. The task file is the second evidence: a
/// resolved task is done even when the log's last row predates the merge.
fn lane_view(
    step: &Step,
    task: &TaskRow,
    tasks: &[TaskRow],
    rows: &[RunRow],
    questions: &[Question],
    run_status: RunState,
    run_step: &str,
) -> LaneView {
    // A resolved task has landed, so every lane it actually ran is done
    // whatever an older log row still says. A lane with no row at all is a
    // step that never got a job — a merge's repair step the merge did not
    // need — and calling that done would count work that never happened.
    let resolved = task.status.is_resolved();
    let mut state = if resolved {
        if latest_row(rows, &step.id, Some(task.number)).is_some() {
            StepState::Done
        } else {
            StepState::Skipped
        }
    } else {
        step_state(
            step,
            Some(task.number),
            rows,
            questions,
            run_status,
            run_step,
        )
    };
    // The record's present beats the log: while the run is running, the lane
    // `running:` names is working whatever its last row says — a retried lane
    // still carries the attempt that failed as its newest row. A resolved
    // task's lane stays done or skipped: the task file is not the log.
    if !resolved && run_status.is_running() && running_names(run_step, &step.id, task.number, tasks)
    {
        state = StepState::Running;
    }
    LaneView {
        number: task.number,
        title: task.title.clone(),
        state,
    }
}

/// A step row's state. While the run is running, the step `run.md` names is
/// running whatever the log's last row says; a stopped run keeps that row, so
/// it still shows the failure. A question is waiting only while its file is
/// open.
fn step_state(
    step: &Step,
    task: Option<u32>,
    rows: &[RunRow],
    questions: &[Question],
    run_status: RunState,
    run_step: &str,
) -> StepState {
    // A disabled step never runs: only enabled steps decide the run is over,
    // and the screen says what that means rather than leaving it idle.
    if !step.enabled {
        return StepState::Skipped;
    }
    let open = question_open(step, task, questions);
    // The record's present beats the log, so it is read before the rows: a
    // retried step's newest row is still the attempt that failed. A lane's
    // task suffix is read by `running_names`, in `lane_view`.
    if task.is_none() && run_status.is_running() && running_has(run_step, &step.id) {
        return StepState::Running;
    }
    if let Some(row) = latest_row(rows, &step.id, task) {
        if row.outcome == "waiting" {
            return if open || step.kind != StepKind::Question {
                StepState::Waiting
            } else {
                StepState::Done
            };
        }
        let state = outcome_state(&row.outcome);
        if state == StepState::Idle && step.kind == StepKind::Question && !open {
            return StepState::Done;
        }
        return state;
    }
    if open {
        return StepState::Waiting;
    }
    StepState::Idle
}

/// Whether `running` names `step`.
///
/// `run.md`'s `running:` is a comma-separated list, because a run may have
/// several steps in flight at once. A step is running when its id is one of
/// them; the `@task` suffix a per-task entry may carry is not part of the id.
fn running_has(running: &str, step: &str) -> bool {
    running
        .split(',')
        .map(str::trim)
        .any(|entry| entry.split('@').next() == Some(step))
}

/// Whether `running` names this task's lane of `step`: `code@02` for task 02.
///
/// The suffix is the record's own answer to "which task is working": two
/// tasks' jobs of one step are two entries, and reading only the step id made
/// every lane but the first look idle. An entry that names the step with no
/// task at all cannot say which lane it means — a record from before the
/// suffix existed — so it falls back to the first task that may start.
fn running_names(running: &str, step: &str, task: u32, tasks: &[TaskRow]) -> bool {
    let wanted = format!("{step}@{task:02}");
    let mut bare = false;
    for entry in running.split(',').map(str::trim) {
        if entry == wanted {
            return true;
        }
        bare |= entry == step;
    }
    bare && next_ready_task(tasks) == Some(task)
}

/// A `per_task` band's state: the worst lane wins, all done is done, and a
/// step no task ran is skipped.
fn aggregate_state(lanes: &[LaneView]) -> StepState {
    if lanes.is_empty() {
        return StepState::Idle;
    }
    if lanes.iter().any(|lane| lane.state == StepState::Failed) {
        return StepState::Failed;
    }
    if lanes.iter().any(|lane| lane.state == StepState::Running) {
        return StepState::Running;
    }
    if lanes.iter().any(|lane| lane.state == StepState::Waiting) {
        return StepState::Waiting;
    }
    if lanes.iter().all(|lane| lane.state == StepState::Skipped) {
        return StepState::Skipped;
    }
    if lanes.iter().any(|lane| lane.state == StepState::Done) {
        return StepState::Done;
    }
    StepState::Idle
}

/// The first task the engine may pick next: unresolved, every blocker
/// resolved, in task-number order.
fn next_ready_task(tasks: &[TaskRow]) -> Option<u32> {
    let resolved: BTreeSet<u32> = tasks
        .iter()
        .filter(|task| task.status.is_resolved())
        .map(|task| task.number)
        .collect();
    tasks
        .iter()
        .find(|task| {
            !task.status.is_resolved()
                && task
                    .blocked_by
                    .iter()
                    .all(|blocker| resolved.contains(blocker))
        })
        .map(|task| task.number)
}

/// Whether an open question belongs to this step (and lane).
fn question_open(step: &Step, task: Option<u32>, questions: &[Question]) -> bool {
    let task = task.map(|number| format!("{number:02}"));
    questions.iter().any(|question| {
        question.asked_by == step.id
            && match task.as_deref() {
                Some(number) => question.task.as_deref() == Some(number),
                None => true,
            }
    })
}

/// The newest log row for a step, or for one of its task lanes.
fn latest_row<'a>(rows: &'a [RunRow], step: &str, task: Option<u32>) -> Option<&'a RunRow> {
    let task = task.map(|number| format!("{number:02}"));
    rows.iter().rev().find(|row| {
        row.step == step
            && match task.as_deref() {
                Some(number) => row.task == number,
                None => row.task == "-" || row.task.is_empty(),
            }
    })
}

/// The log's outcome vocabulary, as a row state.
pub fn outcome_state(outcome: &str) -> StepState {
    match outcome {
        "done" | "merged" | "passed" | "approved" => StepState::Done,
        "running" => StepState::Running,
        "waiting" => StepState::Waiting,
        "failed" | "timed-out" | "blocked" | "conflicted" | "gate-failed" | "dirty"
        | "rejected" => StepState::Failed,
        // A rework edge (ADR-0016): the step did its work and sent it back, so
        // it is neither done nor failed — it waits for the round to come back
        // to it. The row's note still says the word.
        "sent-back" => StepState::Idle,
        _ => StepState::Idle,
    }
}

/// What a step produces, gates or runs, in the row's words.
fn step_detail(step: &Step) -> String {
    let mut parts = Vec::new();
    if let Some(skill) = &step.skill {
        parts.push(format!("skill: {skill}"));
    }
    if let Some(produces) = &step.produces {
        parts.push(format!("produces: {produces}"));
    }
    if let Some(command) = &step.command {
        parts.push(format!("command: {command}"));
    }
    if step.kind == StepKind::Merge {
        parts.push("merge queue".to_owned());
    }
    if step.kind == StepKind::Cleanup {
        parts.push("cleanup".to_owned());
    }
    parts.join(" · ")
}

/// A gate's last outcome, a question's open/answered state, and the log's last
/// outcome for every other single step.
fn step_note(step: &Step, rows: &[RunRow], questions: &[Question]) -> Option<String> {
    match step.kind {
        StepKind::Gate => Some(match latest_row(rows, &step.id, None) {
            Some(row) => format!("last outcome: {}", row.outcome),
            None => "not run yet".to_owned(),
        }),
        StepKind::Question => {
            if question_open(step, None, questions) {
                Some("open question".to_owned())
            } else {
                latest_row(rows, &step.id, None).map(|row| format!("answered · {}", row.at))
            }
        }
        _ => latest_row(rows, &step.id, None).map(|row| format!("last outcome: {}", row.outcome)),
    }
}

/// The task strip's levels: a task's level is one past its deepest blocker.
/// Level 0 tasks have no blockers and may run together.
pub fn task_levels(tasks: &[TaskRow]) -> Vec<Vec<u32>> {
    let by_number: BTreeMap<u32, &TaskRow> = tasks.iter().map(|task| (task.number, task)).collect();
    let mut memo: BTreeMap<u32, u32> = BTreeMap::new();
    let mut levels: Vec<Vec<u32>> = Vec::new();
    for task in tasks {
        let level = task_level(task.number, &by_number, &mut memo, &mut BTreeSet::new()) as usize;
        while levels.len() <= level {
            levels.push(Vec::new());
        }
        levels[level].push(task.number);
    }
    levels
}

/// One task's level, memoized. A blocker that does not exist still costs a
/// level; a cycle (which the issue reader rejects) stops at the revisit.
fn task_level(
    number: u32,
    by_number: &BTreeMap<u32, &TaskRow>,
    memo: &mut BTreeMap<u32, u32>,
    visiting: &mut BTreeSet<u32>,
) -> u32 {
    if let Some(level) = memo.get(&number) {
        return *level;
    }
    if !visiting.insert(number) {
        return 0;
    }
    let level = by_number
        .get(&number)
        .map(|task| {
            task.blocked_by
                .iter()
                .map(|blocker| {
                    if by_number.contains_key(blocker) {
                        task_level(*blocker, by_number, memo, visiting) + 1
                    } else {
                        1
                    }
                })
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    visiting.remove(&number);
    memo.insert(number, level);
    level
}

/// `run.md`'s rows grouped by step and task, oldest first. A group keeps the
/// position of its first row, and its rows keep the log's order.
pub fn group_log(rows: &[RunRow]) -> Vec<LogGroup> {
    let mut groups: Vec<LogGroup> = Vec::new();
    for row in rows {
        match groups
            .iter_mut()
            .find(|group| group.step == row.step && group.task == row.task)
        {
            Some(group) => group.rows.push(row.clone()),
            None => groups.push(LogGroup {
                step: row.step.clone(),
                task: row.task.clone(),
                rows: vec![row.clone()],
            }),
        }
    }
    groups
}

fn synthesize_tasks(tasks: &[Task]) -> String {
    let mut markdown = String::from("# Tasks\n\n");
    if tasks.is_empty() {
        markdown.push_str("No tasks yet — the split step writes them.\n");
        return markdown;
    }
    for task in tasks {
        let check = if task.status.is_resolved() { "x" } else { " " };
        let mut meta = format!("      Status: {}", task.status);
        if !task.blocked_by.is_empty() {
            let blockers: Vec<String> = task
                .blocked_by
                .iter()
                .map(|number| format!("{number:02}"))
                .collect();
            meta.push_str(" · blocked by ");
            meta.push_str(&blockers.join(", "));
        }
        markdown.push_str(&format!(
            "- [{check}] {:02} {}\n{meta}\n",
            task.number, task.title
        ));
    }
    markdown
}

/// Whether the repository's working tree has uncommitted changes. One cheap
/// `git status` per repository per scan; a failure simply omits the mark.
fn git_dirty(root: &Path) -> bool {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .arg("--no-optional-locks")
        .args(["status", "--porcelain"])
        .env("GIT_OPTIONAL_LOCKS", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // A GUI that spawns a console binary flashes a console per scan.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output().is_ok_and(|output| {
        output.status.success() && !output.stdout.iter().all(|byte| byte.is_ascii_whitespace())
    })
}

/// The last path segment, or the whole path when there is none.
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

/// Resolve an issue folder's path once, during the scan. The run screen and the
/// host compare this path, and neither may touch the filesystem inside a frame.
fn canonical_dir(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// A path with the user's home abbreviated to `~`, as the rail shows it.
pub fn display_path(path: &Path) -> String {
    let home = paths::home();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Resolve a typed path against the home a leading `~` names, then against the
/// process's directory, the same way a remembered `--repo` argument resolves.
pub fn resolve_path(typed: &str) -> PathBuf {
    let home = paths::home();
    let path = match typed.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if typed == "~" => home,
        None => PathBuf::from(typed),
    };
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

/// Whether two repository paths name the same folder.
pub fn same_path(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_run_status_lands_in_its_column() {
        let column = |status: &str| Column::from_state(RunState::parse(status), false);
        assert_eq!(column("needs-triage"), Column::Triage);
        assert_eq!(column("needs-info"), Column::Triage);
        assert_eq!(column("ready-for-agent"), Column::Ready);
        assert_eq!(column("ready-for-human"), Column::Ready);
        assert_eq!(column("running"), Column::Running);
        assert_eq!(
            column("paused"),
            Column::Waiting,
            "a paused run waits for the person who paused it"
        );
        assert_eq!(column("waiting"), Column::Waiting);
        assert_eq!(column("blocked"), Column::Blocked);
        assert_eq!(
            column("abandoned"),
            Column::Blocked,
            "an abandoned run cannot continue without a person"
        );
        assert_eq!(column("wontfix"), Column::Blocked);
        assert_eq!(column("done"), Column::Merged);
        assert_eq!(column("merged"), Column::Merged);
        assert_eq!(column("something-new"), Column::Triage);
    }

    #[test]
    fn an_open_question_outranks_the_status() {
        for status in [
            "needs-triage",
            "ready-for-agent",
            "running",
            "blocked",
            "waiting",
            "paused",
        ] {
            assert_eq!(
                Column::from_state(RunState::parse(status), true),
                Column::Waiting,
                "{status} with a question is Waiting on you"
            );
        }
        // A terminal run cannot take the answer: its worker is gone, and
        // answering would not resume it. The record's own status wins.
        for status in ["done", "merged", "abandoned", "wontfix"] {
            assert_ne!(
                Column::from_state(RunState::parse(status), true),
                Column::Waiting,
                "{status} is not waiting on an answer it cannot use"
            );
        }
    }

    #[test]
    fn the_state_vocabulary_round_trips_through_the_protocol() {
        // every name the protocol writes reads back as itself, and the board
        // never has to compare the raw string again
        for state in [
            RunState::NeedsTriage,
            RunState::NeedsInfo,
            RunState::ReadyForAgent,
            RunState::ReadyForHuman,
            RunState::Running,
            RunState::Waiting,
            RunState::Paused,
            RunState::Blocked,
            RunState::Done,
            RunState::Merged,
            RunState::Abandoned,
            RunState::Wontfix,
        ] {
            assert_eq!(RunState::parse(state.as_str()), state);
        }
    }

    #[test]
    fn run_md_beats_spec_md_and_the_missing_both_are_triage() {
        assert_eq!(
            RunState::read(Some("blocked"), Some("done")),
            RunState::Blocked
        );
        assert_eq!(
            RunState::read(None, Some("ready-for-agent")),
            RunState::ReadyForAgent
        );
        assert_eq!(RunState::read(None, None), RunState::NeedsTriage);
        assert_eq!(RunState::parse("something-new"), RunState::Unknown);
    }

    #[test]
    fn terminal_states_are_not_startable_and_not_paused_or_blocked() {
        for state in [
            RunState::Done,
            RunState::Merged,
            RunState::Abandoned,
            RunState::Wontfix,
        ] {
            assert!(state.is_terminal(), "{state} is terminal");
            assert!(!state.is_paused());
            assert!(!state.is_blocked());
            assert!(!state.is_running());
        }
        assert!(RunState::Paused.is_paused());
        assert!(RunState::Blocked.is_blocked());
        assert!(RunState::Running.is_running());
        assert!(RunState::ReadyForAgent.is_ready());
    }

    #[test]
    fn the_columns_have_a_stable_order_and_key() {
        let keys: Vec<&str> = Column::ALL.iter().map(|column| column.key()).collect();
        assert_eq!(
            keys,
            ["triage", "ready", "running", "waiting", "blocked", "merged"]
        );
        assert_eq!(Column::Waiting.label(), "Waiting on you");
    }

    #[test]
    fn the_columns_share_one_vocabulary() {
        // A column's short word is what a stat line and a run row's pill both
        // read, so the table is the whole vocabulary: a surface that spells a
        // lane itself is a second copy that drifts. The head keeps its
        // capitalised label, which is a different surface, not a second word.
        let words: Vec<(&str, &str)> = Column::ALL
            .iter()
            .map(|column| (column.key(), column.state_word()))
            .collect();
        assert_eq!(
            words,
            [
                ("triage", "triage"),
                ("ready", "ready"),
                ("running", "running"),
                ("waiting", "waiting on you"),
                ("blocked", "blocked"),
                ("merged", "landed"),
            ]
        );
        assert_eq!(Column::Waiting.label(), "Waiting on you");
    }

    #[test]
    fn remembering_a_repo_is_idempotent() {
        let mut settings = Settings::default();
        let first = PathBuf::from("/tmp/warp-flow-probe-a");
        assert!(settings.remember(std::slice::from_ref(&first)));
        assert!(!settings.remember(std::slice::from_ref(&first)));
        assert_eq!(settings.repos, vec![first]);
    }

    #[test]
    fn log_rows_skip_the_header_and_separator() {
        let body = "## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
                    | --- | --- | --- | --- | --- |\n\
                    | analyze | - | 1 | done | now |\n";
        let rows = table_rows(body);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].step, "analyze");
        assert_eq!(rows[0].outcome, "done");
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("warpflow-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn the_repairs_read_in_order_with_their_reason() {
        let dir = scratch_dir("repairs");
        let repairs = dir.join("repairs");
        fs::create_dir_all(&repairs).expect("repairs dir");
        fs::write(
            repairs.join("01.md"),
            "---\nstep: analyze\nattempt: 1\nof: 3\noutcome: blocked\n\
             at: 2026-11-22T10:30:21Z\n---\n# Repair 01: analyze (attempt 1 of 3)\n\n\
             harness blocked: the session did not report idle within 300s\n",
        )
        .expect("repair 01");
        fs::write(
            repairs.join("02.md"),
            "---\nstep: analyze\nattempt: 2\nof: 3\noutcome: blocked\n\
             at: 2026-11-22T10:31:52Z\n---\n# Repair 02: analyze (attempt 2 of 3)\n\n\
             harness blocked: the session reported no progress for 300s\n",
        )
        .expect("repair 02");

        let mut note = None;
        let parsed = read_repairs(&repairs, &mut note);

        assert_eq!(note, None);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].step, "analyze");
        assert_eq!(parsed[0].attempt, "1");
        assert_eq!(parsed[0].outcome, "blocked");
        assert!(
            parsed[0]
                .summary
                .starts_with("harness blocked: the session did not report idle"),
            "the heading is stripped and the reason kept: {:?}",
            parsed[0].summary
        );
        assert_eq!(parsed[1].attempt, "2");
        assert!(
            parsed[1].summary.contains("no progress"),
            "the newest repair speaks for itself: {:?}",
            parsed[1].summary
        );

        let _ = fs::remove_dir_all(dir);
    }

    fn task(number: u32, blocked_by: &[u32]) -> TaskRow {
        TaskRow {
            number,
            title: format!("Task {number:02}"),
            status: Status::ReadyForAgent,
            blocked_by: blocked_by.to_vec(),
        }
    }

    fn row(step: &str, task: &str, attempt: u32, outcome: &str) -> RunRow {
        RunRow {
            step: step.to_owned(),
            task: task.to_owned(),
            attempt: attempt.to_string(),
            outcome: outcome.to_owned(),
            at: format!("2026-11-21 12:{attempt:02}"),
        }
    }

    #[test]
    fn a_workflow_reads_and_topologically_orders_its_steps() {
        let dir = scratch_dir("workflow");
        fs::write(
            layout::pinned_workflow(&dir),
            r#"
schema = 3
name = "implement"
revision = 2

[[step]]
id = "review"
kind = "gate"
command = "cargo test"
depends_on = ["code"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["analyze"]

# declared last, and a root: `depends_on = []` is what says so, because an
# omitted set would mean "everything above" and close a loop (ADR-0018)
[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
produces = "spec.md"
depends_on = []
"#,
        )
        .expect("workflow.toml");

        let mut note = None;
        let (workflow, path) = read_workflow(&dir, None, &mut note).expect("the workflow reads");
        assert_eq!(note, None);
        assert_eq!(path, layout::pinned_workflow(&dir));
        assert_eq!(workflow.name, "implement");
        let ids: Vec<&str> = topological_steps(&workflow)
            .iter()
            .map(|step| step.id.as_str())
            .collect();
        assert_eq!(ids, ["analyze", "code", "review"]);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_workflow_is_one_note_not_a_failure() {
        let dir = scratch_dir("no-workflow");
        let mut note = None;
        let workflow = read_workflow(&dir, None, &mut note);
        assert!(workflow.is_none());
        assert!(
            note.as_deref().is_some_and(|note| note.contains("missing")),
            "{note:?}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// The Repos list counts a repository's gate steps without opening the
    /// file: the scan reads `.flow/workflow.toml` once and the row says how many
    /// gate steps will run.
    #[test]
    fn a_repository_counts_the_gate_steps_its_workflow_defines() {
        let dir = scratch_dir("gates-count");
        fs::create_dir_all(dir.join(".scratch")).expect("scratch");
        fs::create_dir_all(layout::dir(&dir)).expect("the .flow folder");
        fs::write(
            layout::workflow_file(&dir),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
             [[step]]\nid = \"fmt\"\nkind = \"gate\"\ncommand = \"cargo fmt --check\"\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\n",
        )
        .expect("workflow.toml");

        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(snapshot.repos.len(), 1);
        assert_eq!(snapshot.repos[0].gates, 2, "both gate steps are counted");

        // a repository with no workflow.toml is a zero, not a failure
        fs::remove_file(layout::workflow_file(&dir)).expect("remove workflow.toml");
        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(snapshot.repos[0].gates, 0);

        let _ = fs::remove_dir_all(dir);
    }

    /// A blocked run's own sentence is the one the card quotes: it is in
    /// `run.md`, so it survives the window that drove the run.
    #[test]
    fn a_blocked_run_carries_the_sentence_the_engine_wrote() {
        let dir = scratch_dir("stop-reason");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\nupdated: 2026-01-01T00:01:00Z\n---\n\n\
             # Run: implement\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | test | 01 | 1 | passed | 2026-01-01T00:01:00Z |\n\n\
             **Run stopped:** task 02 `Second` is not resolved and no step can advance it\n",
        )
        .expect("run.md");

        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(
            run.stop_reason.as_deref(),
            Some("task 02 `Second` is not resolved and no step can advance it")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn attempts_count_work_not_every_log_row() {
        let dir = scratch_dir("attempts");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\n---\n\n\
             # Run: implement\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
             | test | 01 | 1 | sent-back:code:gate_failed | 2026-01-01T00:02:00Z |\n\
             | ask | - | 1 | waiting | 2026-01-01T00:03:00Z |\n\
             | off | - | 0 | skipped | 2026-01-01T00:04:00Z |\n\
             | code | 01 | 2 | blocked | 2026-01-01T00:05:00Z |\n",
        )
        .expect("run.md");

        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(
            run.attempts, 2,
            "the done and blocked rows are the attempts; an edge round, a \
             question and a disabled step are not"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_runs_attempt_budget_is_the_one_its_repairs_record() {
        // The blocked card used the compile-time `DEFAULT_MAX_ATTEMPTS`, so a
        // run started with `--max-attempts 5` read "3 of 3" before its budget
        // was touched. The repairs carry the run's own `of:`, and the newest
        // one is where a retry's card reads it.
        let dir = scratch_dir("attempt-budget");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(issue.join("repairs")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("run.md");
        // No repair yet: the card must not invent a budget.
        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(
            snapshot.repos[0].runs[0].attempt_budget, None,
            "nothing spent a budget, so nothing states one"
        );

        let repair = |number: u32, of: u32, at: &str| {
            format!(
                "---\nstep: code\nattempt: {number}\nof: {of}\n\
                 outcome: blocked\nat: {at}\n---\n\n# Repair\n\nreason\n"
            )
        };
        fs::write(
            issue.join("repairs/01.md"),
            repair(1, 3, "2026-01-01T00:01:00Z"),
        )
        .expect("repair 01");
        fs::write(
            issue.join("repairs/02.md"),
            repair(2, 5, "2026-01-01T00:02:00Z"),
        )
        .expect("repair 02");

        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(
            snapshot.repos[0].runs[0].attempt_budget,
            Some(5),
            "the newest repair states the budget the next retry spends"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_rework_round_is_not_an_attempt() {
        // A `sent-back` row records the edge a step took, not an attempt it
        // spent. The blocked card counted every row for the step, so a
        // three-round rework read as six attempts and showed "6 of 3".
        let dir = scratch_dir("rework-attempts");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | code | - | 1 | done | 2026-01-01T00:01:00Z |\n\
             | review | - | 1 | sent-back:code:verdict_changes | 2026-01-01T00:02:00Z |\n\
             | code | - | 2 | done | 2026-01-01T00:03:00Z |\n\
             | review | - | 2 | sent-back:code:verdict_changes | 2026-01-01T00:04:00Z |\n\
             | code | - | 3 | blocked | 2026-01-01T00:05:00Z |\n",
        )
        .expect("run.md");

        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(
            step_attempts(run, "code"),
            3,
            "three real attempts, not the two edges it was sent back by"
        );
        assert_eq!(
            step_attempts(run, "review"),
            0,
            "a step that only sent work back spent no attempt"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_scanner_reuses_an_unchanged_folder_and_reads_a_changed_one() {
        let dir = scratch_dir("scanner");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        let record = |status: &str| {
            format!(
                "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: {status}\n\
                 started: 2026-01-01T00:00:00Z\n---\n\n# Run\n"
            )
        };
        fs::write(issue.join("run.md"), record("running")).expect("run.md");

        let mut scanner = Scanner::new();
        let first = scanner.scan(std::slice::from_ref(&dir));
        assert_eq!(first.repos[0].runs[0].status, RunState::Running);
        let same = scanner.scan(std::slice::from_ref(&dir));
        assert_eq!(
            first.repos, same.repos,
            "an unchanged poll is the same reading, from the cache"
        );

        // A write changes the fingerprint even though the folder did not move.
        fs::write(issue.join("run.md"), format!("{} \n", record("blocked"))).expect("run.md");
        let changed = scanner.scan(std::slice::from_ref(&dir));
        assert_eq!(changed.repos[0].runs[0].status, RunState::Blocked);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_scanner_reads_the_template_when_a_run_has_no_pinned_copy() {
        let dir = scratch_dir("scanner-template");
        let root = dir.join("repo");
        fs::create_dir_all(root.join(".scratch/demo")).expect("scratch");
        fs::create_dir_all(warp_flow_core::layout::dir(&root)).expect("the .flow folder");
        fs::write(root.join(".scratch/demo/spec.md"), "# Demo\n").expect("spec");
        for args in [
            vec!["init", "--initial-branch=main", "--quiet"],
            vec!["config", "user.email", "probe@example.com"],
            vec!["config", "user.name", "Probe"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&root)
                .env("GIT_TERMINAL_PROMPT", "0")
                .status()
                .expect("git runs");
            assert!(status.success(), "git {args:?} failed");
        }
        let template =
            |steps: &str| format!("schema = 3\nname = \"implement\"\nrevision = 1\n{steps}");
        let one = template("\n[[step]]\nid = \"one\"\nkind = \"gate\"\ncommand = \"true\"\n");
        fs::write(warp_flow_core::layout::workflow_file(&root), &one).expect("workflow.toml");

        let mut scanner = Scanner::new();
        let first = scanner.scan(std::slice::from_ref(&root));
        assert_eq!(
            first.repos[0].runs[0]
                .graph
                .as_ref()
                .map(|graph| graph.steps.len()),
            Some(1),
            "a run with no pinned copy reads the repository template"
        );

        // The template is outside the issue folder; the cache must still
        // notice the edit because the cached run's graph came from it.
        let two = template(
            "\n[[step]]\nid = \"one\"\nkind = \"gate\"\ncommand = \"true\"\n\n\
             [[step]]\nid = \"two\"\nkind = \"gate\"\ncommand = \"true\"\n",
        );
        fs::write(warp_flow_core::layout::workflow_file(&root), &two).expect("workflow.toml");
        let second = scanner.scan(std::slice::from_ref(&root));
        assert_eq!(
            second.repos[0].runs[0]
                .graph
                .as_ref()
                .map(|graph| graph.steps.len()),
            Some(2),
            "the template's edit reaches the run that reads it"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_scanner_keeps_each_configured_repository_spelling_apart() {
        let dir = scratch_dir("scanner-spellings");
        let root = dir.join("repo");
        let sub = root.join("sub");
        fs::create_dir_all(root.join(".scratch/demo")).expect("scratch");
        fs::create_dir_all(&sub).expect("subfolder");
        fs::write(root.join(".scratch/demo/spec.md"), "# Demo\n").expect("spec");
        for args in [
            vec!["init", "--initial-branch=main", "--quiet"],
            vec!["config", "user.email", "probe@example.com"],
            vec!["config", "user.name", "Probe"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&root)
                .env("GIT_TERMINAL_PROMPT", "0")
                .status()
                .expect("git runs");
            assert!(status.success(), "git {args:?} failed");
        }

        let mut scanner = Scanner::new();
        let snapshot = scanner.scan(&[root.clone(), sub.clone()]);
        assert_eq!(snapshot.repos.len(), 2);
        assert_eq!(
            snapshot.repos[0].runs[0].key.repo, root,
            "the root spelling keeps its own repo key"
        );
        assert_eq!(
            snapshot.repos[1].runs[0].key.repo, sub,
            "the subfolder spelling keeps its own repo key"
        );

        let _ = fs::remove_dir_all(dir);
    }

    /// The repository a configured folder belongs to is resolved once and
    /// reused, not re-opened on every poll — and the cache is dropped exactly
    /// when the folder stops being a checkout.
    ///
    /// `Repo::open` shells `git rev-parse`, so a two-second poll over N
    /// repositories paid N children per poll for a fact that only moves with
    /// the checkout's topology. The assertion is on the resolved root surviving
    /// a re-poll of an unchanged folder, and on the cache being dropped once
    /// the `.git` entry goes — the topology change the stamp watches.
    #[test]
    fn a_scanner_resolves_a_repository_once_and_re_reads_when_it_moves() {
        let dir = scratch_dir("scanner-repo");
        let root = dir.join("repo");
        fs::create_dir_all(root.join(".scratch")).expect("scratch");
        fs::create_dir_all(warp_flow_core::layout::dir(&root)).expect("the .flow folder");
        fs::write(
            warp_flow_core::layout::workflow_file(&root),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
             [[step]]\nid = \"fmt\"\nkind = \"gate\"\ncommand = \"true\"\n",
        )
        .expect("workflow.toml");
        for args in [
            vec!["init", "--initial-branch=main", "--quiet"],
            vec!["config", "user.email", "probe@example.com"],
            vec!["config", "user.name", "Probe"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&root)
                .env("GIT_TERMINAL_PROMPT", "0")
                .status()
                .expect("git runs");
            assert!(status.success(), "git {args:?} failed");
        }

        let mut scanner = Scanner::new();
        let first = scanner.scan(std::slice::from_ref(&root));
        assert_eq!(
            first.repos[0].root.as_deref(),
            Some(root.as_path()),
            "the folder opens as the repository it is"
        );
        assert_eq!(
            scanner
                .repos
                .get(&root)
                .and_then(|cached| cached.opened.clone()),
            Some((RepoStamp::of(&root), root.clone())),
            "the resolved root is kept against the topology it came from"
        );

        // A second poll of the same folder answers from the cache: the stamp
        // still matches, so nothing is asked again.
        let again = scanner.scan(std::slice::from_ref(&root));
        assert_eq!(first.repos, again.repos);
        assert!(
            scanner
                .repos
                .get(&root)
                .is_some_and(|cached| cached.opened.is_some()),
            "the cache is still populated"
        );

        // The checkout goes away: the stamp moves because the `.git` entry
        // did, and the next poll re-answers instead of serving a stale root.
        fs::remove_dir_all(root.join(".git")).expect("remove .git");
        let gone = scanner.scan(std::slice::from_ref(&root));
        assert_eq!(gone.repos[0].root, None, "the folder is no longer a repo");
        assert!(
            gone.repos[0]
                .note
                .as_deref()
                .is_some_and(|note| note.contains("not a git repository")),
            "{:?}",
            gone.repos[0].note
        );
        assert!(
            scanner
                .repos
                .get(&root)
                .is_some_and(|cached| cached.opened.is_none()),
            "the stale root was dropped with the checkout"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn task_levels_follow_the_deepest_blocker() {
        let tasks = vec![task(1, &[]), task(2, &[]), task(3, &[2]), task(4, &[3])];
        assert_eq!(task_levels(&tasks), vec![vec![1, 2], vec![3], vec![4]]);

        // A task with two blockers sits past the deeper one.
        let diamond = vec![task(1, &[]), task(2, &[1]), task(3, &[1]), task(4, &[2, 3])];
        assert_eq!(task_levels(&diamond), vec![vec![1], vec![2, 3], vec![4]]);
    }

    #[test]
    fn log_groups_keep_oldest_first_inside_each_step_and_task() {
        let rows = vec![
            row("analyze", "-", 1, "done"),
            row("code", "01", 1, "done"),
            row("code", "02", 1, "running"),
            row("code", "01", 2, "failed"),
            row("analyze", "-", 2, "done"),
        ];
        let groups = group_log(&rows);
        let keys: Vec<(&str, &str)> = groups
            .iter()
            .map(|group| (group.step.as_str(), group.task.as_str()))
            .collect();
        assert_eq!(keys, [("analyze", "-"), ("code", "01"), ("code", "02")]);
        assert_eq!(
            groups[0]
                .rows
                .iter()
                .map(|row| row.attempt.as_str())
                .collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert_eq!(
            groups[1]
                .rows
                .iter()
                .map(|row| row.outcome.as_str())
                .collect::<Vec<_>>(),
            ["done", "failed"]
        );
    }

    /// A non-`per_task` harness step, for the single-step tests.
    fn harness_step(id: &str) -> Step {
        Step {
            id: id.to_owned(),
            kind: StepKind::Harness,
            enabled: true,
            skill: Some(id.to_owned()),
            harness: None,
            model: None,
            effort: None,
            command: None,
            cwd: None,
            timeout_secs: None,
            depends_on: Some(Vec::new()),
            produces: None,
            edges: Vec::new(),
            per_task: false,
            mode: None,
            push: false,
            on_conflict: None,
            on_gate_failed: None,
        }
    }

    #[test]
    fn the_step_run_md_names_is_the_running_one() {
        let step = harness_step("analyze");
        let rows = vec![row("code", "-", 1, "done")];

        assert_eq!(
            step_state(&step, None, &rows, &[], RunState::Running, "analyze"),
            StepState::Running,
            "a run mid-step names that step while its session works"
        );
        assert_eq!(
            step_state(&step, None, &rows, &[], RunState::Blocked, "analyze"),
            StepState::Idle,
            "a stopped run shows no step as running"
        );
    }

    /// The log a resumed run leaves behind: three blocked attempts, and then
    /// `run.md` says `status: running` and `running: analyze`.
    fn blocked_analyze_rows() -> Vec<RunRow> {
        vec![
            row("analyze", "-", 1, "blocked"),
            row("analyze", "-", 2, "blocked"),
            row("analyze", "-", 3, "blocked"),
        ]
    }

    /// The record's present beats the log: a resumed run names the step it is
    /// working on, so that step is running even though its newest row is the
    /// attempt the retry replaced.
    #[test]
    fn a_retried_step_is_running_while_the_record_names_it() {
        let step = harness_step("analyze");
        assert_eq!(
            step_state(
                &step,
                None,
                &blocked_analyze_rows(),
                &[],
                RunState::Running,
                "analyze"
            ),
            StepState::Running,
            "the record says analyze is working, whatever the log's last row says"
        );
    }

    /// The same record once the run stops: the log's last row is the state
    /// again, so the blocked attempt is what the band shows.
    #[test]
    fn a_stopped_run_still_shows_the_failure() {
        let step = harness_step("analyze");
        assert_eq!(
            step_state(
                &step,
                None,
                &blocked_analyze_rows(),
                &[],
                RunState::Blocked,
                "analyze"
            ),
            StepState::Failed,
            "a stopped run keeps the log's last row"
        );
    }

    /// The rule reaches a lane too: `running:` names `code@01`, so task 01's
    /// lane is running even though its newest row is a failed attempt.
    #[test]
    fn a_retried_lane_is_running_while_the_record_names_it() {
        let step = per_task_step("code");
        let tasks = vec![task(1, &[]), task(2, &[])];
        let rows = vec![row("code", "01", 1, "failed")];
        assert_eq!(
            lane_view(
                &step,
                &tasks[0],
                &tasks,
                &rows,
                &[],
                RunState::Running,
                "code@01",
            )
            .state,
            StepState::Running,
            "the record says task 01 is working, whatever its last row says"
        );
        assert_eq!(
            lane_view(
                &step,
                &tasks[0],
                &tasks,
                &rows,
                &[],
                RunState::Blocked,
                "code@01",
            )
            .state,
            StepState::Failed,
            "a stopped run keeps the lane's failed row"
        );
    }

    /// A `per_task` harness step, for the lane tests.
    fn per_task_step(id: &str) -> Step {
        Step {
            id: id.to_owned(),
            kind: StepKind::Harness,
            enabled: true,
            skill: Some(id.to_owned()),
            harness: None,
            model: None,
            effort: None,
            command: None,
            cwd: None,
            timeout_secs: None,
            depends_on: Some(Vec::new()),
            produces: None,
            edges: Vec::new(),
            per_task: true,
            mode: None,
            push: false,
            on_conflict: None,
            on_gate_failed: None,
        }
    }

    #[test]
    fn every_lane_the_record_names_is_running() {
        // Two tasks' jobs of one step are in flight at once. `run.md` names
        // both (`code@01, code@02`), so both lanes are running — reading only
        // the step id made every lane but the first look idle while its
        // session worked.
        let step = per_task_step("code");
        let tasks = vec![task(1, &[]), task(2, &[])];
        let lanes = |running: &str| -> Vec<StepState> {
            tasks
                .iter()
                .map(|task| {
                    lane_view(&step, task, &tasks, &[], &[], RunState::Running, running).state
                })
                .collect()
        };

        assert_eq!(
            lanes("code@01, code@02"),
            vec![StepState::Running, StepState::Running],
            "both tasks are working, so both lanes say so"
        );
        assert_eq!(
            lanes("code@02"),
            vec![StepState::Idle, StepState::Running],
            "the lane the record names is the one working, even when it is not the first"
        );
        assert_eq!(
            lanes("code"),
            vec![StepState::Running, StepState::Idle],
            "a record that names the step and no task means the first task it may pick"
        );
    }

    #[test]
    fn a_landed_lane_is_done_while_its_sibling_still_runs() {
        // Task 02's session finished while task 01's still works: its own row
        // says done, and 01's lane keeps running. The two facts are read from
        // the same record and must not contradict each other.
        let step = per_task_step("code");
        let tasks = vec![task(1, &[]), task(2, &[])];
        let rows = vec![row("code", "02", 1, "done")];
        let lanes: Vec<StepState> = tasks
            .iter()
            .map(|task| {
                lane_view(
                    &step,
                    task,
                    &tasks,
                    &rows,
                    &[],
                    RunState::Running,
                    "code@01",
                )
                .state
            })
            .collect();
        assert_eq!(lanes, vec![StepState::Running, StepState::Done]);
    }

    /// A merge's repair step gets a job only when the merge needs it. With no
    /// row of its own the task still landed, but the step never ran: it was
    /// skipped, and calling it done would count work that never happened.
    #[test]
    fn a_repair_step_the_merge_never_needed_is_skipped() {
        let step = per_task_step("resolve-conflict");
        let mut landed = task(1, &[]);
        landed.status = Status::Resolved;
        let tasks = vec![landed.clone()];
        let merge = row("merge", "01", 1, "merged");
        assert_eq!(
            lane_view(
                &step,
                &landed,
                &tasks,
                std::slice::from_ref(&merge),
                &[],
                RunState::Done,
                ""
            )
            .state,
            StepState::Skipped,
            "the merge landed and the repair step wrote no row"
        );
        assert_eq!(
            lane_view(
                &step,
                &landed,
                &tasks,
                &[merge, row("resolve-conflict", "01", 1, "done")],
                &[],
                RunState::Done,
                "",
            )
            .state,
            StepState::Done,
            "a repair step that ran wrote its own row"
        );
    }

    #[test]
    fn a_band_is_skipped_only_when_no_task_ran_it() {
        let lane = |state: StepState| LaneView {
            number: 1,
            title: "One".to_owned(),
            state,
        };
        assert_eq!(
            aggregate_state(&[lane(StepState::Skipped), lane(StepState::Skipped)]),
            StepState::Skipped
        );
        assert_eq!(
            aggregate_state(&[lane(StepState::Done), lane(StepState::Skipped)]),
            StepState::Done,
            "one task that ran it makes the band done"
        );
        assert_eq!(
            aggregate_state(&[lane(StepState::Skipped), lane(StepState::Idle)]),
            StepState::Idle,
            "a task that has not reached it yet is not skipped"
        );
    }

    #[test]
    fn a_disabled_step_is_skipped_not_idle() {
        let mut step = per_task_step("fix-gates");
        step.per_task = false;
        step.enabled = false;
        assert_eq!(
            step_state(&step, None, &[], &[], RunState::Running, ""),
            StepState::Skipped,
            "a step the workflow switches off will never run, whatever the run is doing"
        );
    }
}
