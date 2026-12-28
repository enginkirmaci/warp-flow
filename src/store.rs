//! The store: settings and the scanned snapshot the board renders.
//!
//! The issue folder is the protocol (ADR-0009), so the store reads markdown and
//! derives everything else. It holds no gpui types: the window runs [`scan`]
//! on the background executor and only adopts a snapshot that differs from the
//! one it already shows.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use warpui_kit_platform::config::Store;
use warpui_kit_platform::paths;

use crate::paths::AppPaths;

mod model;
mod reads;
mod scan;
mod views;

pub use model::{
    Column, FlowSource, FlowView, LaneView, LogGroup, Question, Repair, RepoFilter, RepoSort,
    RepoView, Run, RunFilter, RunKey, RunRow, RunState, ScopeCounts, Session, Snapshot,
    StepEvidence, StepState, StepView, TaskProgress, TaskRow, age_words, parse_stamp,
};
pub use reads::{is_attempt_row, step_attempts};
pub use scan::{Scanner, scan};
pub use views::{group_log, outcome_state, task_levels};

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
    /// above the rest and offers a Favorites filter; the star itself only
    /// records the preference.
    pub favorites: Vec<PathBuf>,
    /// Repositories the owner archived: a reversible hide, not a removal. The
    /// list leaves them out of All, the summary and attention, and shows them
    /// under the Archive chip only.
    pub archived: Vec<PathBuf>,
    /// How the Repositories list and the Runs sidebar order their rows, as
    /// last chosen. Additive, so an older document without the key reads as
    /// the default Attention first.
    #[serde(
        serialize_with = "serialize_repo_sort",
        deserialize_with = "deserialize_repo_sort"
    )]
    pub repo_sort: RepoSort,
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
    /// The last view to reopen at the next launch: section, selected
    /// repository, open run with its tab, and the board lens. It is the small
    /// durable subset of view state; the query, per-run selections, scroll
    /// offsets, list visibility and settings group stay session-only. Every
    /// field is validated against the current scan when it is applied, and a
    /// run or repository that disappeared falls back to the board. Additive,
    /// so an older document without the key opens on the default Attention
    /// First Runs board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_view: Option<LastView>,
}

/// The validated last view remembered in `settings.json`.
///
/// The keys are stable strings rather than Rust variant names, so an older or
/// hand-edited document with an unknown section, tab or filter reads as the
/// default instead of refusing the whole settings file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastView {
    /// `runs`, `repos` or `settings`; unknown reads as `runs`.
    pub section: String,
    /// The configured repository selected as the board scope, when it still
    /// exists. A repository that left the scan falls back to `All Repos`.
    pub repo: Option<PathBuf>,
    /// The open run and its tab, when the run still exists. A run that left
    /// the scan falls back to the board instead of reopening an empty pane.
    pub run: Option<LastRunView>,
    /// `attention-first`, `all`, `need`, `running`, `landed` or `archived`;
    /// unknown reads as the default `attention-first`.
    pub filter: String,
}

impl Default for LastView {
    fn default() -> Self {
        Self {
            section: "runs".to_owned(),
            repo: None,
            run: None,
            filter: "attention-first".to_owned(),
        }
    }
}

/// The open run and tab remembered by [`LastView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastRunView {
    /// The configured repository path the run belongs to.
    pub repo: PathBuf,
    /// The issue folder name (`run.md`'s issue id).
    pub id: String,
    /// `run`, `changes` or `documents`; unknown reads as `run`.
    pub tab: String,
}

impl Default for LastRunView {
    fn default() -> Self {
        Self {
            repo: PathBuf::new(),
            id: String::new(),
            tab: "run".to_owned(),
        }
    }
}

/// The remembered sort's stable key in `settings.json`: [`RepoSort::key`], so
/// the document does not follow variant names. An unknown value reads as the
/// default rather than refusing the whole document.
fn serialize_repo_sort<S: serde::Serializer>(
    sort: &RepoSort,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(sort.key())
}

fn deserialize_repo_sort<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<RepoSort, D::Error> {
    let key = String::deserialize(deserializer)?;
    Ok(RepoSort::ALL
        .into_iter()
        .find(|sort| sort.key() == key)
        .unwrap_or_default())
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
    /// The agents the harness publishes, from the live catalog read.
    ///
    /// Not persisted: an agent installed on this machine changes the list, and
    /// a cached list would hide the new agent until the settings file was
    /// cleared. The editor reads it fresh on open and keeps the previous read
    /// only in memory.
    #[serde(skip)]
    pub agents: Vec<CatalogAgentEntry>,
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

/// One agent in the live catalog, for the editor's agent list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogAgentEntry {
    /// The agent's name, which is what a step's `agent` names.
    pub name: String,
    /// The harness's mode word: `primary`, `subagent` or `all`.
    pub mode: String,
    /// Whether the harness hides the agent from its own pickers.
    pub hidden: bool,
}

impl CatalogAgentEntry {
    /// Whether this agent can run a flow step: visible and not subagent-only.
    pub fn selectable(&self) -> bool {
        !self.hidden && self.mode != "subagent"
    }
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

    /// Whether `path` is archived.
    pub fn is_archived(&self, path: &Path) -> bool {
        self.archived.iter().any(|archived| archived == path)
    }

    /// Archive or restore `path`. Returns whether the document changed.
    pub fn toggle_archived(&mut self, path: &Path) -> bool {
        let path = absolute(path);
        match self.archived.iter().position(|archived| *archived == path) {
            Some(index) => {
                self.archived.remove(index);
            }
            None => self.archived.push(path),
        }
        true
    }

    /// Forget a repository, dropping its star and archive marker with it.
    pub fn forget(&mut self, path: &Path) {
        self.repos.retain(|repo| repo != path);
        self.favorites.retain(|favorite| favorite != path);
        self.archived.retain(|archived| archived != path);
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

/// The last path segment, or the whole path when there is none.
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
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
    use std::fs;
    use std::process::Command;

    use warp_flow_core::artifact::Status;
    use warp_flow_core::flows::FlowRef;
    use warp_flow_core::graph::{Step, StepKind};
    use warp_flow_core::layout;

    use super::reads::{read_repairs, read_workflow, table_rows};
    use super::scan::RepoStamp;
    use super::views::{aggregate_state, lane_view, log_steps, step_state, topological_steps};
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
            column("paused").key(),
            "paused",
            "a paused run belongs in its own lane"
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
            [
                "triage", "ready", "running", "waiting", "blocked", "paused", "merged"
            ]
        );
        let summary: Vec<&str> = Column::BOARD.iter().map(|column| column.key()).collect();
        assert_eq!(
            summary,
            [
                "waiting", "blocked", "running", "paused", "ready", "triage", "merged"
            ],
            "summaries lead with what needs a person and end with landings"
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
                ("paused", "paused"),
                ("merged", "landed"),
            ]
        );
        assert_eq!(Column::Waiting.label(), "Waiting on you");
    }

    #[test]
    fn a_paused_run_is_its_own_column_unless_a_question_outranks_it() {
        let dir = scratch_dir("paused-column");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(issue.join("questions")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: paused\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("run.md");

        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(run.column.key(), "paused");

        fs::write(
            issue.join("questions/01.md"),
            "---\nkind: approve\noptions: yes, no\nasked_by: approve-plan\n\
             state: open\n---\n\n# Question\n\nApprove?\n",
        )
        .expect("question");
        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(
            run.column.key(),
            "waiting",
            "an open question outranks a pause"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_run_reads_its_step_evidence_and_a_bad_file_is_a_note() {
        let dir = scratch_dir("step-evidence");
        let git = Command::new("git")
            .args(["init", "--initial-branch=main", "--quiet"])
            .current_dir(&dir)
            .status()
            .expect("git init runs");
        assert!(git.success(), "the scan needs a real repository");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(issue.join("steps")).expect("steps folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: done\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("run.md");
        fs::write(
            issue.join("steps/test-task-01.md"),
            "---\nstep: test\ntask: 01\nkind: gate\nattempt: 1\noutcome: passed\n\
             started: 2026-12-20T22:21:10Z\nfinished: 2026-12-20T22:23:10Z\n\
             duration_ms: 120000\nexit_code: 0\ncommand: cargo test --locked\n---\n\
             # Step evidence: test · task 01\n\nAttempt 1 · passed\n\n\
             ## Output (last 20 lines)\n\nall tests passed\n",
        )
        .expect("evidence");

        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(run.evidence.len(), 1);
        assert_eq!(run.evidence[0].step, "test");
        assert_eq!(run.evidence[0].task, Some(1));
        assert_eq!(run.evidence[0].outcome, "passed");
        assert_eq!(run.evidence[0].duration_ms, 120_000);
        assert_eq!(run.evidence[0].exit_code, Some(0));
        assert_eq!(run.evidence[0].output.as_deref(), Some("all tests passed"));

        fs::write(issue.join("steps/broken.md"), "---\nstep: test\n---\n").expect("bad evidence");
        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert_eq!(run.evidence.len(), 1, "the good file still reads");
        let note = run.note.as_deref().expect("the bad file is noted");
        assert!(note.contains("steps/broken.md"), "{note}");
        assert!(note.contains("evidence"), "{note}");

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn lane_counts_use_the_board_order_and_summaries_lead_with_attention() {
        let dir = scratch_dir("lane-counts");
        let statuses = [
            ("triage", "needs-triage"),
            ("ready", "ready-for-agent"),
            ("running", "running"),
            ("waiting", "waiting"),
            ("blocked", "blocked"),
            ("paused", "paused"),
            ("landed", "merged"),
        ];
        for (id, status) in statuses {
            let issue = dir.join(".scratch").join(id);
            fs::create_dir_all(&issue).expect("issue folder");
            fs::write(issue.join("spec.md"), format!("# {id}\n")).expect("spec");
            fs::write(
                issue.join("run.md"),
                format!(
                    "---\nissue: {id}\nworkflow: implement\nrevision: 1\n\
                     status: {status}\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run\n"
                ),
            )
            .expect("run.md");
        }

        let snapshot = scan(std::slice::from_ref(&dir));
        let keys: Vec<&str> = snapshot
            .lane_counts()
            .into_iter()
            .map(|(column, _)| column.key())
            .collect();
        assert_eq!(
            keys,
            [
                "triage", "ready", "running", "waiting", "blocked", "paused", "merged"
            ]
        );

        let summary: Vec<(&str, usize)> = snapshot.repos[0]
            .state_counts()
            .into_iter()
            .map(|(column, count)| (column.key(), count))
            .collect();
        assert_eq!(
            summary,
            [
                ("waiting", 1),
                ("blocked", 1),
                ("running", 1),
                ("paused", 1),
                ("ready", 1),
                ("triage", 1),
                ("merged", 1),
            ],
            "summaries lead with attention and keep landed last"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn current_step_and_task_prefers_running_names_and_falls_back_to_the_log() {
        let dir = scratch_dir("current-step");
        let issue = |id: &str| {
            let path = dir.join(".scratch").join(id);
            fs::create_dir_all(&path).expect("issue folder");
            path
        };
        let inflight = issue("inflight");
        fs::write(inflight.join("spec.md"), "# Inflight\n").expect("spec");
        fs::write(
            inflight.join("run.md"),
            "---\nissue: inflight\nworkflow: implement\nrevision: 1\nstatus: running\n\
             running: code@02, review@01\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("inflight run");

        let logged = issue("logged");
        fs::write(logged.join("spec.md"), "# Logged\n").expect("spec");
        fs::write(
            logged.join("run.md"),
            "---\nissue: logged\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | analyze | - | 1 | done | 2026-01-01T00:01:00Z |\n\
             | review | 03 | 1 | done | 2026-01-01T00:02:00Z |\n",
        )
        .expect("logged run");

        let bare = issue("bare");
        fs::write(bare.join("spec.md"), "# Bare\n").expect("spec");
        fs::write(
            bare.join("run.md"),
            "---\nissue: bare\nworkflow: implement\nrevision: 1\nstatus: running\n\
             running: analyze\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("bare run");

        let snapshot = scan(std::slice::from_ref(&dir));
        let find = |id: &str| {
            snapshot
                .runs()
                .find(|run| run.key.id == id)
                .expect("run was scanned")
        };
        assert_eq!(
            find("inflight").current_step_and_task(),
            ("code".to_owned(), Some(2))
        );
        assert_eq!(find("inflight").step, "code@02, review@01");
        assert_eq!(
            find("logged").current_step_and_task(),
            ("review".to_owned(), Some(3))
        );
        assert_eq!(
            find("bare").current_step_and_task(),
            ("analyze".to_owned(), None)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn task_intent_and_progress_follow_the_task_files_and_per_task_lanes() {
        let dir = scratch_dir("task-progress");
        let workflow = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "approve-plan"
kind = "question"
depends_on = ["analyze"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["approve-plan"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
depends_on = ["code"]
"#;
        let seed = |id: &str,
                    status: &str,
                    running: Option<&str>,
                    rows: &[(&str, &str, &str)],
                    question: Option<(&str, Option<u32>)>| {
            let issue = dir.join(".scratch").join(id);
            fs::create_dir_all(issue.join("issues")).expect("issue folder");
            fs::write(issue.join("spec.md"), format!("# {id}\n")).expect("spec");
            fs::write(layout::pinned_workflow(&issue), workflow).expect("workflow");
            fs::write(
                issue.join("issues/01-first.md"),
                "# 01: First task\n\n**What to build:** Ship the first slice.\n\
                 **Blocked by:** None\n**Status:** ready-for-agent\n\
                 **Category:** feature\n",
            )
            .expect("task file");
            let running = running.map_or(String::new(), |value| format!("running: {value}\n"));
            let mut markdown = format!(
                "---\nissue: {id}\nworkflow: implement\nrevision: 1\nstatus: {status}\n\
                 {running}started: 2026-01-01T00:00:00Z\n---\n\n# Run\n"
            );
            if !rows.is_empty() {
                markdown.push_str(
                    "\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
                     | --- | --- | --- | --- | --- |\n",
                );
                for (step, task, outcome) in rows {
                    markdown.push_str(&format!(
                        "| {step} | {task} | 1 | {outcome} | 2026-01-01T00:01:00Z |\n"
                    ));
                }
            }
            fs::write(issue.join("run.md"), markdown).expect("run.md");
            if let Some((asked_by, task)) = question {
                fs::create_dir_all(issue.join("questions")).expect("questions");
                let task_line = task.map_or(String::new(), |number| format!("task: {number:02}\n"));
                fs::write(
                    issue.join("questions/01.md"),
                    format!(
                        "---\nkind: question\nasked_by: {asked_by}\n{task_line}state: open\n\
                         ---\n\n# Question\n\nWhat next?\n"
                    ),
                )
                .expect("question");
            }
        };

        seed("plan", "waiting", None, &[], Some(("approve-plan", None)));
        seed("not-started", "ready-for-agent", None, &[], None);
        seed("running", "running", Some("code@01"), &[], None);
        seed(
            "blocked",
            "blocked",
            None,
            &[("code", "01", "blocked")],
            None,
        );
        seed("paused", "paused", None, &[("code", "01", "done")], None);
        seed(
            "done",
            "done",
            None,
            &[("code", "01", "done"), ("review", "01", "done")],
            None,
        );
        seed(
            "waiting",
            "blocked",
            None,
            &[("code", "01", "done")],
            Some(("review", Some(1))),
        );

        let snapshot = scan(std::slice::from_ref(&dir));
        let run = |id: &str| {
            snapshot
                .runs()
                .find(|run| run.key.id == id)
                .expect("run was scanned")
        };
        assert_eq!(run("plan").task_progress(1), Some(TaskProgress::Planned));
        assert_eq!(
            run("not-started").task_progress(1),
            Some(TaskProgress::NotStarted)
        );
        assert_eq!(run("running").task_progress(1), Some(TaskProgress::Running));
        assert_eq!(run("blocked").task_progress(1), Some(TaskProgress::Failed));
        assert_eq!(run("paused").task_progress(1), Some(TaskProgress::Paused));
        assert_eq!(run("done").task_progress(1), Some(TaskProgress::Done));
        assert_eq!(run("waiting").task_progress(1), Some(TaskProgress::Waiting));
        assert_eq!(run("done").task_progress(99), None);
        assert_eq!(
            run("not-started").task_rows[0].intent.as_deref(),
            Some("Ship the first slice.")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn held_result_is_read_from_run_md_front_matter() {
        let dir = scratch_dir("held-result");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             held_result: true\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("run.md");
        let snapshot = scan(std::slice::from_ref(&dir));
        assert!(snapshot.repos[0].runs[0].held_result);
        let _ = fs::remove_dir_all(dir);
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
    fn archiving_is_reversible_and_forget_drops_the_marker() {
        let mut settings = Settings::default();
        let repo = PathBuf::from("/tmp/warp-flow-probe-archive");
        assert!(!settings.is_archived(&repo));
        settings.toggle_archived(&repo);
        assert!(settings.is_archived(&repo));
        assert!(settings.archived.contains(&repo));
        settings.toggle_archived(&repo);
        assert!(!settings.is_archived(&repo));
        settings.toggle_archived(&repo);
        settings.forget(&repo);
        assert!(
            !settings.is_archived(&repo),
            "forget removes the archive marker"
        );
        assert!(settings.archived.is_empty());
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

    /// A minimal gate step named `id`, with a valid command.
    fn gate(id: &str) -> String {
        format!("[[step]]\nid = \"{id}\"\nkind = \"gate\"\ncommand = \"true\"\n\n")
    }

    /// A minimal harness step named `id`, with a shipped skill.
    fn harness(id: &str) -> String {
        format!("[[step]]\nid = \"{id}\"\nkind = \"harness\"\nskill = \"code\"\n\n")
    }

    /// A complete flow TOML with `steps` as its `[[step]]` declarations.
    fn flow_toml(name: &str, revision: u32, steps: &str) -> String {
        format!("schema = 3\nname = \"{name}\"\nrevision = {revision}\n\n{steps}")
    }

    /// Initialize a throwaway git repository for scans that resolve a root.
    fn init_git(dir: &Path) {
        for args in [
            vec!["init", "--initial-branch=main", "--quiet"],
            vec!["config", "user.email", "probe@example.com"],
            vec!["config", "user.name", "Probe"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(dir)
                .env("GIT_TERMINAL_PROMPT", "0")
                .status()
                .expect("git runs");
            assert!(status.success(), "git {args:?} failed");
        }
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
            intent: None,
            status: Status::ReadyForAgent,
            skipped: None,
            blocked_by: blocked_by.to_vec(),
            branch: None,
            worktree: None,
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

    /// The store exposes one summary per flow in the repository's `.flow/`
    /// folder, legacy first and named ids in order, with the parsed graph and
    /// its step and gate counts.
    #[test]
    fn flow_summaries_list_legacy_and_named_flows_with_counts() {
        let dir = scratch_dir("flow-summaries");
        let folder = layout::dir(&dir);
        fs::create_dir_all(&folder).expect(".flow folder");
        let legacy_steps = format!("{}{}{}", harness("analyze"), gate("fmt"), gate("test"));
        fs::write(
            layout::workflow_file(&dir),
            flow_toml("implement", 3, &legacy_steps),
        )
        .expect("legacy flow");
        let review_steps = format!("{}{}", harness("review"), gate("check"));
        fs::write(
            layout::named_flow_file(&dir, "review"),
            flow_toml("review", 5, &review_steps),
        )
        .expect("review flow");
        fs::write(
            layout::named_flow_file(&dir, "build"),
            flow_toml("build", 1, &gate("build")),
        )
        .expect("build flow");
        fs::write(folder.join("notes.txt"), "not a flow").expect("unrelated file");

        let snapshot = scan(std::slice::from_ref(&dir));
        let repo = &snapshot.repos[0];
        assert_eq!(repo.flow_count(), 3);
        let ids: Vec<Option<&str>> = repo.flows.iter().map(|flow| flow.id.as_deref()).collect();
        assert_eq!(
            ids,
            [Some("implement"), Some("build"), Some("review")],
            "legacy first, then named ids in order"
        );

        let legacy = &repo.flows[0];
        assert_eq!(legacy.source, FlowSource::Legacy);
        assert_eq!(legacy.path, layout::workflow_file(&dir));
        assert_eq!(legacy.revision, Some(3));
        assert_eq!(legacy.steps, 3);
        assert_eq!(legacy.gates, 2);
        assert!(legacy.is_valid());
        assert_eq!(
            legacy.graph.as_ref().map(|graph| graph.name.as_str()),
            Some("implement")
        );
        assert_eq!(legacy.flow_ref(), Some(FlowRef::Legacy));

        let review = &repo.flows[2];
        assert_eq!(review.id.as_deref(), Some("review"));
        assert_eq!(review.source, FlowSource::Named);
        assert_eq!(review.path, layout::named_flow_file(&dir, "review"));
        assert_eq!(review.revision, Some(5));
        assert_eq!(review.steps, 2);
        assert_eq!(review.gates, 1);
        assert_eq!(review.problem, None);
        assert_eq!(review.graph.as_ref().map(|graph| graph.revision), Some(5));
        assert_eq!(review.flow_ref(), Some(FlowRef::Named("review".to_owned())));
        assert_eq!(
            repo.gates, 2,
            "the legacy gate count stays available for existing consumers"
        );
        assert_eq!(repo.flows_problem, None);
        let _ = fs::remove_dir_all(dir);
    }

    /// A broken flow is still listed, with its problem and no parsed graph;
    /// the store never invents counts or a default for a file that did not
    /// validate.
    #[test]
    fn broken_flows_are_listed_with_problems_and_no_graph() {
        let dir = scratch_dir("flow-problems");
        let folder = layout::dir(&dir);
        fs::create_dir_all(&folder).expect(".flow folder");
        fs::write(
            layout::workflow_file(&dir),
            flow_toml("implement", 1, &gate("test")),
        )
        .expect("legacy flow");
        fs::write(folder.join("malformed.toml"), "this is not toml = = =")
            .expect("malformed named flow");
        let invalid = "[[step]]\nid = \"check\"\nkind = \"gate\"\ncommand = \"true\"\n\
                       depends_on = [\"missing\"]\n";
        fs::write(
            folder.join("invalid-graph.toml"),
            flow_toml("invalid-graph", 2, invalid),
        )
        .expect("invalid graph flow");
        fs::write(
            folder.join("mismatch.toml"),
            flow_toml("other-name", 3, &gate("test")),
        )
        .expect("mismatched name flow");

        let snapshot = scan(std::slice::from_ref(&dir));
        let repo = &snapshot.repos[0];
        assert_eq!(repo.flows_problem, None, "the set is readable as a set");
        let ids: Vec<Option<&str>> = repo.flows.iter().map(|flow| flow.id.as_deref()).collect();
        assert_eq!(
            ids,
            [
                Some("implement"),
                Some("invalid-graph"),
                Some("malformed"),
                Some("mismatch"),
            ]
        );

        let malformed = &repo.flows[2];
        assert_eq!(malformed.revision, None);
        assert!(malformed.problem.is_some());
        assert!(malformed.graph.is_none());
        assert_eq!((malformed.steps, malformed.gates), (0, 0));

        let invalid = &repo.flows[1];
        assert_eq!(invalid.revision, Some(2));
        assert!(
            invalid
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("missing")),
            "{:?}",
            invalid.problem
        );
        assert!(invalid.graph.is_none());
        assert_eq!((invalid.steps, invalid.gates), (0, 0));

        let mismatch = &repo.flows[3];
        assert_eq!(mismatch.revision, Some(3));
        assert!(
            mismatch
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("does not match")),
            "{:?}",
            mismatch.problem
        );
        assert!(mismatch.graph.is_none());

        // A legacy file whose identity cannot be read has no id to invent; it
        // is listed with its problem and file-name label instead.
        fs::write(layout::workflow_file(&dir), "not toml").expect("broken legacy flow");
        let snapshot = scan(std::slice::from_ref(&dir));
        let legacy = &snapshot.repos[0].flows[0];
        assert_eq!(legacy.source, FlowSource::Legacy);
        assert_eq!(legacy.id, None);
        assert!(legacy.problem.is_some());
        assert_eq!(legacy.graph, None);
        assert_eq!((legacy.steps, legacy.gates), (0, 0));
        assert_eq!(legacy.label(), "workflow.toml (unreadable)");
        let _ = fs::remove_dir_all(dir);
    }

    /// Duplicate identities are refused by the engine's discovery; the store
    /// reports the refusal instead of fabricating a flow or picking one.
    #[test]
    fn duplicate_flow_identities_are_reported_without_fabricating_flows() {
        let dir = scratch_dir("flow-duplicates");
        fs::create_dir_all(layout::dir(&dir)).expect(".flow folder");
        fs::write(
            layout::workflow_file(&dir),
            flow_toml("review", 1, &gate("test")),
        )
        .expect("legacy flow");
        fs::write(
            layout::named_flow_file(&dir, "review"),
            flow_toml("review", 1, &gate("test")),
        )
        .expect("named flow");

        let snapshot = scan(std::slice::from_ref(&dir));
        let repo = &snapshot.repos[0];
        assert!(
            repo.flows.is_empty(),
            "no flow is invented when the flow set is refused"
        );
        let problem = repo.flows_problem.as_deref().expect("discovery problem");
        assert!(
            problem.contains("duplicate flow name `review`"),
            "{problem}"
        );
        assert!(problem.contains("workflow.toml"), "{problem}");
        assert!(problem.contains("review.toml"), "{problem}");
        assert_eq!(
            repo.gates, 1,
            "the legacy gate count is still read on its own"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// The scanner caches flow summaries by the whole flow set, so editing a
    /// named file refreshes its summary while an unchanged poll stays cached.
    #[test]
    fn a_named_flow_edit_refreshes_cached_summaries() {
        let dir = scratch_dir("flow-cache");
        fs::create_dir_all(layout::dir(&dir)).expect(".flow folder");
        fs::write(
            layout::workflow_file(&dir),
            flow_toml("implement", 1, &gate("test")),
        )
        .expect("legacy flow");
        let review = layout::named_flow_file(&dir, "review");
        fs::write(&review, flow_toml("review", 1, &gate("check"))).expect("review flow");

        let find = |snapshot: &Snapshot, id: &str| -> FlowView {
            snapshot.repos[0]
                .flows
                .iter()
                .find(|flow| flow.id.as_deref() == Some(id))
                .cloned()
                .expect("the flow summary is present")
        };

        let mut scanner = Scanner::new();
        let first = scanner.scan(std::slice::from_ref(&dir));
        let initial = find(&first, "review");
        assert_eq!(initial.revision, Some(1));
        assert_eq!(initial.steps, 1);
        assert_eq!(initial.gates, 1);

        let same = scanner.scan(std::slice::from_ref(&dir));
        assert_eq!(
            first.repos, same.repos,
            "an unchanged flow set reuses the cached summaries"
        );

        // The named file changes outside the issue folder; its summary must
        // refresh without watching only workflow.toml.
        let steps = format!("{}{}", harness("review"), gate("check"));
        fs::write(&review, flow_toml("review", 2, &steps)).expect("edited review flow");
        let after = scanner.scan(std::slice::from_ref(&dir));
        let edited = find(&after, "review");
        assert_eq!(edited.revision, Some(2));
        assert_eq!(edited.steps, 2);
        assert_eq!(edited.gates, 1);
        assert_eq!(edited.graph.as_ref().map(|graph| graph.revision), Some(2));
        assert_eq!(
            find(&after, "implement"),
            find(&first, "implement"),
            "the untouched legacy summary is unchanged"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// A run with no pinned copy resolves a sole named flow as the repository
    /// default, and a named-file edit invalidates its cached graph too.
    #[test]
    fn a_run_fallback_uses_a_named_default_and_notices_its_edit() {
        let dir = scratch_dir("flow-run-named");
        let root = dir.join("repo");
        fs::create_dir_all(root.join(".scratch/demo")).expect("issue folder");
        fs::write(root.join(".scratch/demo/spec.md"), "# Demo\n").expect("spec");
        init_git(&root);
        fs::create_dir_all(layout::dir(&root)).expect(".flow folder");
        let review = layout::named_flow_file(&root, "review");
        fs::write(&review, flow_toml("review", 1, &gate("check"))).expect("review flow");

        let mut scanner = Scanner::new();
        let first = scanner.scan(std::slice::from_ref(&root));
        let run = &first.repos[0].runs[0];
        assert_eq!(
            run.graph.as_ref().map(|graph| graph.name.as_str()),
            Some("review")
        );
        assert_eq!(run.workflow_path.as_deref(), Some(review.as_path()));
        assert_eq!(run.workflow_note, None);

        let steps = format!("{}{}", harness("review"), gate("check"));
        fs::write(&review, flow_toml("review", 2, &steps)).expect("edited review flow");
        let second = scanner.scan(std::slice::from_ref(&root));
        let run = &second.repos[0].runs[0];
        assert_eq!(
            run.graph.as_ref().map(|graph| graph.revision),
            Some(2),
            "the named-file edit reaches the run that falls back to it"
        );
        assert_eq!(run.graph.as_ref().map(|graph| graph.steps.len()), Some(2));
        assert_eq!(run.workflow_path.as_deref(), Some(review.as_path()));
        assert_eq!(run.workflow_note, None);
        let _ = fs::remove_dir_all(dir);
    }

    /// A pinned copy always wins over the repository flow set, including a
    /// broken pin, which must not silently fall through to a valid default.
    #[test]
    fn read_workflow_prefers_a_pinned_copy_over_the_repository_default() {
        let dir = scratch_dir("flow-pinned-first");
        let repo = dir.join("repo");
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::create_dir_all(layout::dir(&repo)).expect(".flow folder");
        fs::write(
            layout::workflow_file(&repo),
            flow_toml("implement", 4, &gate("test")),
        )
        .expect("legacy flow");
        fs::write(
            layout::named_flow_file(&repo, "review"),
            flow_toml("review", 2, &gate("check")),
        )
        .expect("review flow");
        let pin = layout::pinned_workflow(&issue);
        fs::write(&pin, flow_toml("pinned", 7, &harness("pinned"))).expect("pin");

        let mut note = None;
        let (workflow, path) =
            read_workflow(&issue, Some(&repo), &mut note).expect("the pinned copy reads");
        assert_eq!(note, None);
        assert_eq!(path, pin);
        assert_eq!(workflow.name, "pinned");
        assert_eq!(workflow.revision, 7);

        fs::write(&pin, "not toml").expect("broken pin");
        let mut note = None;
        assert!(
            read_workflow(&issue, Some(&repo), &mut note).is_none(),
            "a broken pin is an error, not a reason to read a repository flow"
        );
        let note = note.expect("the broken pin is noted");
        assert!(note.contains("could not be read"), "{note}");
        let _ = fs::remove_dir_all(dir);
    }

    /// Unpinned reads follow the engine's default rule: legacy default, else a
    /// sole flow, and an ambiguous or broken default is refused with the flows
    /// named, never silently replaced by another.
    #[test]
    fn read_workflow_resolves_the_default_and_refuses_ambiguity_or_a_broken_default() {
        // The legacy flow is the default when named flows also exist.
        let dir = scratch_dir("flow-default");
        let repo = dir.join("repo");
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::create_dir_all(layout::dir(&repo)).expect(".flow folder");
        fs::write(
            layout::workflow_file(&repo),
            flow_toml("implement", 3, &gate("test")),
        )
        .expect("legacy flow");
        fs::write(
            layout::named_flow_file(&repo, "review"),
            flow_toml("review", 5, &gate("check")),
        )
        .expect("review flow");
        let mut note = None;
        let (workflow, path) =
            read_workflow(&issue, Some(&repo), &mut note).expect("legacy default");
        assert_eq!(note, None);
        assert_eq!(workflow.name, "implement");
        assert_eq!(path, layout::workflow_file(&repo));
        let _ = fs::remove_dir_all(dir);

        // Multiple named flows with no legacy default: refuse, naming both.
        let dir = scratch_dir("flow-ambiguous");
        let repo = dir.join("repo");
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::create_dir_all(layout::dir(&repo)).expect(".flow folder");
        fs::write(
            layout::named_flow_file(&repo, "review"),
            flow_toml("review", 1, &gate("check")),
        )
        .expect("review flow");
        fs::write(
            layout::named_flow_file(&repo, "run"),
            flow_toml("run", 1, &gate("test")),
        )
        .expect("run flow");
        let mut note = None;
        assert!(
            read_workflow(&issue, Some(&repo), &mut note).is_none(),
            "an ambiguous default is not picked arbitrarily"
        );
        let note = note.expect("ambiguity note");
        assert!(note.contains("review"), "{note}");
        assert!(note.contains("run"), "{note}");
        assert!(note.contains("explicitly"), "{note}");
        let _ = fs::remove_dir_all(dir);

        // A broken legacy default is refused, not replaced by a valid named
        // flow.
        let dir = scratch_dir("flow-broken-default");
        let repo = dir.join("repo");
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::create_dir_all(layout::dir(&repo)).expect(".flow folder");
        let broken = "[[step]]\nid = \"check\"\nkind = \"gate\"\ncommand = \"true\"\n\
                      depends_on = [\"missing\"]\n";
        fs::write(
            layout::workflow_file(&repo),
            flow_toml("implement", 1, broken),
        )
        .expect("broken legacy flow");
        fs::write(
            layout::named_flow_file(&repo, "review"),
            flow_toml("review", 1, &gate("check")),
        )
        .expect("review flow");
        let mut note = None;
        assert!(read_workflow(&issue, Some(&repo), &mut note).is_none());
        let note = note.expect("broken default note");
        assert!(note.contains("implement"), "{note}");
        assert!(note.contains("broken"), "{note}");
        assert!(
            !note.contains("review"),
            "the valid named flow is not a fallback: {note}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// Existing single-flow repositories keep the same summary and legacy gate
    /// count; the new named-flow support changes nothing for them.
    #[test]
    fn a_legacy_only_repository_keeps_its_single_flow_summary() {
        let dir = scratch_dir("flow-legacy-only");
        fs::create_dir_all(layout::dir(&dir)).expect(".flow folder");
        let steps = format!("{}{}", gate("fmt"), gate("test"));
        fs::write(
            layout::workflow_file(&dir),
            flow_toml("implement", 2, &steps),
        )
        .expect("legacy flow");

        let snapshot = scan(std::slice::from_ref(&dir));
        let repo = &snapshot.repos[0];
        assert_eq!(repo.flows.len(), 1);
        let flow = &repo.flows[0];
        assert_eq!(flow.id.as_deref(), Some("implement"));
        assert_eq!(flow.source, FlowSource::Legacy);
        assert_eq!(flow.path, layout::workflow_file(&dir));
        assert_eq!(flow.revision, Some(2));
        assert_eq!(flow.steps, 2);
        assert_eq!(flow.gates, 2);
        assert_eq!(flow.problem, None);
        assert!(flow.graph.is_some());
        assert_eq!(repo.flows_problem, None);
        assert_eq!(repo.gates, 2);
        let _ = fs::remove_dir_all(dir);
    }

    /// The flow summaries live in the window's snapshot, not on the board
    /// door: protocol 1 and schema version 1 keep the same repository payload.
    #[test]
    fn flow_summaries_do_not_change_the_board_door_payload() {
        let dir = scratch_dir("flow-door-shape");
        fs::create_dir_all(layout::dir(&dir)).expect(".flow folder");
        fs::write(
            layout::workflow_file(&dir),
            flow_toml("implement", 1, &gate("test")),
        )
        .expect("legacy flow");
        fs::write(
            layout::named_flow_file(&dir, "review"),
            flow_toml("review", 2, &gate("check")),
        )
        .expect("review flow");

        let snapshot = scan(std::slice::from_ref(&dir));
        let repo = &snapshot.repos[0];
        assert_eq!(repo.flows.len(), 2, "the snapshot carries both flows");
        let payload =
            serde_json::to_value(&snapshot.repos).expect("the board serializes to the door");
        let object = payload[0].as_object().expect("a repository object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["dirty", "gates", "name", "note", "path", "root", "runs"],
            "the board payload keeps exactly its existing repository fields"
        );

        let mut without_flows = repo.clone();
        without_flows.flows.clear();
        without_flows.flows_problem = Some("ignored on the wire".to_owned());
        assert_eq!(
            serde_json::to_value(repo).expect("repo json"),
            serde_json::to_value(&without_flows).expect("repo json"),
            "flow summaries and their problem are skipped on the wire"
        );
        assert_eq!(
            crate::door::PROTOCOL,
            1,
            "warp-flow's own door stays protocol 1"
        );
        assert_eq!(
            crate::door::SCHEMA_VERSION,
            1,
            "the board door schema stays version 1"
        );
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

    /// The run's title is data with a schema: `spec.md`'s front-matter
    /// `title:` names it, else the first `# ` heading, else the folder id. A
    /// section heading in the body never renames the run (audit F1).
    #[test]
    fn a_runs_title_reads_its_front_matter_then_the_heading_then_the_folder() {
        let dir = scratch_dir("run-title");
        let title_of = |spec: &str| {
            let issue = dir.join(".scratch/demo");
            let _ = fs::remove_dir_all(&issue);
            fs::create_dir_all(&issue).expect("issue folder");
            fs::write(issue.join("spec.md"), spec).expect("spec");
            let snapshot = scan(std::slice::from_ref(&dir));
            snapshot.repos[0].runs[0].title.clone()
        };

        assert_eq!(
            title_of(
                "---\ntitle: Real title\nstatus: ready-for-agent\n---\n\n\
                 # Implementation plan\n\nBody.\n"
            ),
            "Real title",
            "the front matter names the run, not the first section heading"
        );
        assert_eq!(
            title_of("---\nstatus: ready-for-agent\n---\n\n# Tidy the rail\n\nBody.\n"),
            "Tidy the rail",
            "no `title:` and a normal heading reads exactly as before"
        );
        assert_eq!(
            title_of("Just prose, no heading.\n"),
            "demo",
            "neither a title nor a heading keeps the folder id"
        );
        assert_eq!(
            title_of("---\ntitle: Real title\n\n# Tidy the rail\n"),
            "Tidy the rail",
            "a malformed front matter degrades to the body's heading"
        );

        let _ = fs::remove_dir_all(dir);
    }

    /// A door wait is a warning about the environment, not a person's turn:
    /// the record says `waiting_for: warp-agent`, the run stays out of the
    /// attention lanes, and an older record without the field reads the same
    /// from the engine's stop sentence.
    #[test]
    fn a_door_wait_reads_as_a_warning_not_waiting_on_a_person() {
        let dir = scratch_dir("door-wait");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        let record = |waiting_for: Option<&str>| {
            let field = waiting_for
                .map(|value| format!("waiting_for: {value}\n"))
                .unwrap_or_default();
            format!(
                "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
                 {field}started: 2026-01-01T00:00:00Z\nupdated: 2026-01-01T00:01:00Z\n---\n\n\
                 # Run: implement\n\n## Log\n\n\
                 | Step | Task | Attempt | Outcome | At |\n\
                 | --- | --- | --- | --- | --- |\n\n\
                 **Run stopped:** waiting for the warp-agent door: the door endpoint file \
                 /tmp/warp-agent/ipc.token is missing or empty\n"
            )
        };

        fs::write(issue.join("run.md"), record(Some("warp-agent"))).expect("run.md");
        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert!(run.waiting_for_door, "the typed field is read");
        assert_eq!(
            run.column,
            Column::Running,
            "a door wait stays in flight, not in an attention lane"
        );
        assert!(!run.needs_attention(), "the person is not being asked");

        fs::write(issue.join("run.md"), record(None)).expect("legacy run.md");
        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert!(
            run.waiting_for_door,
            "an older record's door sentence is the same wait"
        );
        assert_eq!(run.column, Column::Running);

        // A question wait still belongs to Waiting on you: the door marker is
        // not a blanket exemption for every waiting record.
        fs::create_dir_all(issue.join("questions")).expect("questions folder");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run: implement\n",
        )
        .expect("question run.md");
        fs::write(
            issue.join("questions/01.md"),
            "---\nkind: approve\noptions: yes, no\nasked_by: approve-plan\nstate: open\n---\n\n\
             # Question\n\nApprove?\n",
        )
        .expect("question");
        let snapshot = scan(std::slice::from_ref(&dir));
        let run = &snapshot.repos[0].runs[0];
        assert!(!run.waiting_for_door);
        assert_eq!(run.column, Column::Waiting);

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
    fn a_runs_attempt_budget_is_the_one_run_md_records() {
        // Task 10: the engine records the effective budget in `run.md`, so the
        // card reads it before any repair exists and keeps reading the record
        // over an older or edited repair's `of:`. A record without the field
        // still falls back to the newest repair.
        let dir = scratch_dir("recorded-budget");
        let issue = dir.join(".scratch/demo");
        fs::create_dir_all(issue.join("repairs")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nmax_attempts: 5\n\
             status: paused\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("run.md");
        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(
            snapshot.repos[0].runs[0].attempt_budget,
            Some(5),
            "run.md states the effective budget before any repair is written"
        );

        fs::write(
            issue.join("repairs/01.md"),
            "---\nstep: code\nattempt: 1\nof: 3\noutcome: blocked\n\
             at: 2026-01-01T00:01:00Z\n---\n\n# Repair\n\nreason\n",
        )
        .expect("repair");
        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(
            snapshot.repos[0].runs[0].attempt_budget,
            Some(5),
            "the recorded budget wins over a repair's older of:"
        );

        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\n---\n\n# Run\n",
        )
        .expect("old run.md");
        let snapshot = scan(std::slice::from_ref(&dir));
        assert_eq!(
            snapshot.repos[0].runs[0].attempt_budget,
            Some(3),
            "an old record without the field falls back to the repair's of:"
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
            agent: None,
            disable_mcp: false,
            command: None,
            command_windows: None,
            cwd: None,
            timeout_secs: None,
            depends_on: Some(Vec::new()),
            produces: None,
            edges: Vec::new(),
            per_task: false,
            ask: None,
            options: None,
            mode: None,
            push: false,
            on_conflict: None,
            on_gate_failed: None,
        }
    }

    /// An open question as the scan hands it to the views.
    fn open_question(asked_by: &str) -> Question {
        Question {
            path: PathBuf::from(format!("/tmp/questions/{asked_by}.md")),
            kind: "text".to_owned(),
            title: format!("Question for {asked_by}"),
            body: String::new(),
            asked_by: asked_by.to_owned(),
            task: None,
            options: Vec::new(),
        }
    }

    /// A waiting harness row is `Waiting` only while its question is open.
    /// Once the answer is written the question file is no longer open, the
    /// row must not leave the step saying "Waiting on you", and the log-only
    /// fallback and the graph-driven reading agree on the same fixture.
    #[test]
    fn an_answered_harness_question_is_not_waiting() {
        let step = harness_step("analyze");
        let rows = vec![row("analyze", "-", 1, "waiting")];
        let open = vec![open_question("analyze")];

        assert_eq!(
            step_state(&step, None, &rows, &open, RunState::Blocked, ""),
            StepState::Waiting,
            "the question file is still open"
        );
        assert_eq!(
            step_state(&step, None, &rows, &[], RunState::Blocked, ""),
            StepState::Done,
            "the answer is written, so the waiting row is spent"
        );
        assert_eq!(
            log_steps(&rows, &open)[0].state,
            StepState::Waiting,
            "the log-only fallback waits while the question is open"
        );
        assert_eq!(
            log_steps(&rows, &[])[0].state,
            StepState::Done,
            "the log-only fallback agrees the answered row is spent"
        );
    }

    /// A question step keeps its rule: an open question waits, a closed one
    /// is answered and the step is done.
    #[test]
    fn an_answered_question_step_is_done() {
        let mut step = harness_step("approve-plan");
        step.kind = StepKind::Question;
        step.skill = None;
        let rows = vec![row("approve-plan", "-", 1, "waiting")];
        let open = vec![open_question("approve-plan")];

        assert_eq!(
            step_state(&step, None, &rows, &open, RunState::Blocked, ""),
            StepState::Waiting,
            "an open question step waits"
        );
        assert_eq!(
            step_state(&step, None, &rows, &[], RunState::Blocked, ""),
            StepState::Done,
            "a closed question step is answered, not waiting"
        );
        assert_eq!(
            log_steps(&rows, &open)[0].state,
            StepState::Waiting,
            "the fallback agrees on the open question step"
        );
        assert_eq!(
            log_steps(&rows, &[])[0].state,
            StepState::Done,
            "the fallback agrees on the answered question step"
        );
    }

    /// Once the answer is in and the record names the step again, the record's
    /// present wins over the spent waiting row: the step is running.
    #[test]
    fn an_answered_harness_question_that_is_working_again_is_running() {
        let step = harness_step("analyze");
        let rows = vec![row("analyze", "-", 1, "waiting")];
        assert_eq!(
            step_state(&step, None, &rows, &[], RunState::Running, "analyze"),
            StepState::Running,
            "the resumed run names the step it is working on"
        );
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
            agent: None,
            disable_mcp: false,
            command: None,
            command_windows: None,
            cwd: None,
            timeout_secs: None,
            depends_on: Some(Vec::new()),
            produces: None,
            edges: Vec::new(),
            per_task: true,
            ask: None,
            options: None,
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

    #[test]
    fn the_remembered_sort_round_trips_by_its_stable_key() {
        for sort in RepoSort::ALL {
            let settings = Settings {
                repo_sort: sort,
                ..Settings::default()
            };
            let json = serde_json::to_value(&settings).expect("settings serialize");
            assert_eq!(
                json["repo_sort"],
                serde_json::Value::String(sort.key().to_owned()),
                "the sort is written as its stable key"
            );
            let back: Settings = serde_json::from_value(json).expect("settings deserialize");
            assert_eq!(back.repo_sort, sort);
        }
        // An older document without the key reads the default.
        let older: Settings = serde_json::from_str(r#"{"schema_version":1,"repos":[]}"#)
            .expect("an older settings document still reads");
        assert_eq!(older.repo_sort, RepoSort::AttentionFirst);
        // A key this build does not know reads the default rather than
        // refusing the whole document.
        let unknown: Settings = serde_json::from_str(r#"{"repo_sort":"sideways"}"#)
            .expect("an unknown sort still reads");
        assert_eq!(unknown.repo_sort, RepoSort::AttentionFirst);
    }

    #[test]
    fn the_cached_catalog_does_not_persist_agents() {
        let entry = CatalogEntry {
            id: "dsh".to_owned(),
            label: "DeepSeek Harness".to_owned(),
            models: Vec::new(),
            agents: vec![CatalogAgentEntry {
                name: "standard".to_owned(),
                mode: "primary".to_owned(),
                hidden: false,
            }],
        };
        let text = serde_json::to_string(&entry).expect("serializes");
        assert!(!text.contains("standard"), "{text}");
        let back: CatalogEntry = serde_json::from_str(&text).expect("deserializes");
        assert!(
            back.agents.is_empty(),
            "agents come from the live read, not the settings cache"
        );
    }

    #[test]
    fn the_last_view_round_trips_and_an_older_document_defaults() {
        let view = LastView {
            section: "repos".to_owned(),
            repo: Some(PathBuf::from("/repos/alpha")),
            run: Some(LastRunView {
                repo: PathBuf::from("/repos/alpha"),
                id: "demo".to_owned(),
                tab: "changes".to_owned(),
            }),
            filter: "attention-first".to_owned(),
        };
        let settings = Settings {
            last_view: Some(view.clone()),
            ..Settings::default()
        };
        let json = serde_json::to_value(&settings).expect("settings serialize");
        assert_eq!(json["last_view"]["section"], "repos");
        assert_eq!(json["last_view"]["run"]["tab"], "changes");
        let back: Settings = serde_json::from_value(json).expect("settings deserialize");
        assert_eq!(back.last_view, Some(view));

        let older: Settings = serde_json::from_str(r#"{"schema_version":1,"repos":[]}"#)
            .expect("an older document still reads");
        assert_eq!(older.last_view, None, "absent last view opens the default");
        let fresh = Settings::default();
        let json = serde_json::to_value(&fresh).expect("fresh settings serialize");
        assert!(
            json.get("last_view").is_none(),
            "no last view is written until one is remembered: {json}"
        );
    }
}
