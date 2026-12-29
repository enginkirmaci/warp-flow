//! A run's identity: its configuration, its status and its record.
//!
//! [`Runner`] is the state machine the other modules drive. Whoever holds the
//! `&mut Runner` is the scheduler thread; the modules beside this one borrow it
//! for one boundary at a time and never hand it to a worker.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::*;

/// The attempt budget a run starts with; a repair is one more attempt.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;

/// Where the engine writes its human-readable log lines.
///
/// The app points this at the run screen's log pane; tests point it at a
/// [`MemoryLog`]. The engine also writes every attempt to `run.md`, which is the
/// durable record.
pub trait LogSink {
    /// Append one line.
    fn write_line(&mut self, line: &str);
}

/// A log sink that drops every line.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullLog;

impl LogSink for NullLog {
    fn write_line(&mut self, _line: &str) {}
}

/// A log sink that keeps every line in memory, shareable with the caller.
///
/// Cloning a `MemoryLog` shares the same buffer, so a caller can keep reading
/// while a [`Runner`] owns the sink.
#[derive(Debug, Clone, Default)]
pub struct MemoryLog {
    lines: Arc<Mutex<Vec<String>>>,
}

impl MemoryLog {
    /// An empty log.
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of every line written so far.
    pub fn lines(&self) -> Vec<String> {
        let guard = self
            .lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    }
}

impl LogSink for MemoryLog {
    fn write_line(&mut self, line: &str) {
        let mut guard = self
            .lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.push(line.to_owned());
    }
}

/// Where a run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// The engine is working.
    Running,
    /// The run is paused on an open question.
    Waiting,
    /// The run stopped at a step boundary because a person asked it to pause.
    Paused,
    /// The run stopped at a step boundary because a person abandoned it.
    Abandoned,
    /// The run cannot continue; a repair budget ran out or no step can advance.
    Blocked,
    /// Every step finished.
    Done,
}

impl RunStatus {
    /// The string `run.md` records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::Abandoned => "abandoned",
            Self::Blocked => "blocked",
            Self::Done => "done",
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether a `run.md` `status:` word closes the record for good.
///
/// `done` and `merged` finished the run; `abandoned` and `wontfix` were closed
/// by a person. None of the four can be started, resumed, retried or abandoned
/// again: the host and the CLI refuse them by name, and the runner marks a
/// closed record so `run()` drives no step and writes nothing.
pub fn is_closed_status(status: &str) -> bool {
    matches!(status, "done" | "merged" | "abandoned" | "wontfix")
}

/// The sentence every surface returns when it is asked to start, resume, retry
/// or abandon a closed record. It names the record's status so the refusal says
/// why.
pub fn closed_record_refusal(id: &str, status: &str) -> String {
    format!("`{id}` is closed (`{status}`); there is nothing to start, resume, retry or abandon.")
}

/// Whether a live engine process holds the run lock for `issue`.
///
/// RSK-06: `run.md`'s `running:` field is what a crashed engine leaves behind,
/// so it is trusted only while this answers true. An issue outside a repository
/// keeps its lock in the issue folder (the same choice [`Runner::build`] makes);
/// inside a repository `RunLock`'s `resolve_acquire_folder` resolves `.git/` or
/// `.scratch/` to the repository's common git directory. A holder whose owner
/// line names another issue in the same repository does not make this issue's
/// `running:` label live; a holder naming no issue (legacy) still counts.
pub(crate) fn live_run_holder(issue: &Path) -> bool {
    let repo = crate::worktree::Repo::open(issue)
        .ok()
        .map(|repo| repo.root);
    crate::lock::live_driver_for(repo.as_deref(), issue).is_some()
}

/// The engine status a closed record stands for: a finished record (`done`,
/// `merged`) reads as [`RunStatus::Done`], one a person stopped (`abandoned`,
/// `wontfix`) as [`RunStatus::Abandoned`]. `None` for any other word.
pub(crate) fn closed_run_status(status: &str) -> Option<RunStatus> {
    match status {
        "done" | "merged" => Some(RunStatus::Done),
        "abandoned" | "wontfix" => Some(RunStatus::Abandoned),
        _ => None,
    }
}

/// The engine status a `run.md` status word names, including the engine's
/// non-closed `closing` word. `None` for an unknown word.
pub(crate) fn run_status_of_word(status: &str) -> Option<RunStatus> {
    match status.trim() {
        "running" => Some(RunStatus::Running),
        "waiting" => Some(RunStatus::Waiting),
        "paused" => Some(RunStatus::Paused),
        "abandoned" | "wontfix" => Some(RunStatus::Abandoned),
        "blocked" => Some(RunStatus::Blocked),
        "done" | "merged" | "closing" => Some(RunStatus::Done),
        _ => None,
    }
}

/// Why a caller is continuing a record that already exists.
///
/// Only a person's retry of a blocked run opens a new attempt window, and
/// `run.md` records it as a `retried:` row. Every other resume — a pause
/// continued, a question answered, a crash restart, an abandon being recorded —
/// keeps the budgets the record has already spent. The engine cannot read the
/// reason off the record's status, because these paths all resume through the
/// same `status: blocked` or `status: paused` document; the caller is the only
/// one that knows what it is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResumeReason {
    /// Continue the run as it stands: the attempts and edge rounds already
    /// spent still count.
    #[default]
    Continue,
    /// A person's retry of a blocked run: the attempt budgets start again at
    /// 1, and `run.md` says who retried what and when.
    Retry,
}

/// The front-matter field that records an engine commit obligation (ADR-0032).
pub(crate) const PENDING_COMMIT_KEY: &str = "pending_commit";

/// The status word a record carries while its closing commit is still owed.
///
/// It is not one of the four closed words, so the CLI and app do not present
/// the run as finished while `pending_commit: done` remains. A record written
/// by an older engine with `status: done` and the marker is still treated as
/// owing its commit by [`Runner::load_run`].
pub(crate) const PENDING_CLOSE_STATUS: &str = "closing";

/// One of the engine's two record-commit obligations (ADR-0032).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingCommit {
    /// The opening `flow: issue <slug>` commit is owed.
    Issue,
    /// The closing `flow: done <slug>` commit is owed.
    Done,
}

impl PendingCommit {
    /// The word recorded in `run.md`'s `pending_commit:` field.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Done => "done",
        }
    }

    /// Parse the recorded word; an unknown word is not an obligation.
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "issue" => Some(Self::Issue),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    /// The commit subject for the obligation, unchanged from the two commit
    /// points the engine has always written.
    pub(crate) fn message(self, issue: &str) -> String {
        match self {
            Self::Issue => format!("flow: issue {issue}"),
            Self::Done => format!("flow: done {issue}"),
        }
    }
}

/// The pending commit obligation a parsed `run.md` records, if any.
///
/// Exposed for the CLI and app so they can avoid presenting a record with
/// `pending_commit: done` as finished without re-reading the engine's rules.
pub fn pending_commit_of(document: &Document) -> Option<&str> {
    let value = document.front.get(PENDING_COMMIT_KEY)?.trim();
    PendingCommit::parse(value).map(PendingCommit::as_str)
}

/// Whether a parsed `run.md` is a closed record: its status is one of the
/// closed words and it owes no record commit.
pub fn is_closed_record(document: &Document) -> bool {
    let status = document.front.get("status").map(str::trim).unwrap_or("");
    is_closed_status(status) && pending_commit_of(document).is_none()
}

/// What a [`Runner`] needs to drive a workflow.
pub struct RunnerConfig<H> {
    /// The issue folder (`.scratch/<feature-slug>`).
    pub issue: PathBuf,
    /// The workflow graph for this run.
    pub workflow: Workflow,
    /// The flow's agent policy pinned for this run, when the flow has one.
    ///
    /// It is validated against the workflow when the runner is built, and
    /// `run.md` records its agent and revision as `policy: <agent>@<rev>`.
    pub policy: Option<Policy>,
    /// Builds one harness per dispatched step.
    ///
    /// [`RunnerConfig::new`] wraps a single harness in a shared factory;
    /// [`RunnerConfig::with_factory`] takes one that opens a fresh connection
    /// per step, which is what the app needs.
    pub factory: Option<Arc<dyn HarnessFactory<Harness = H> + Send + Sync>>,
    /// How many attempts one step gets before the run blocks.
    pub max_attempts: u32,
    /// The directory harness steps work in.
    pub workdir: PathBuf,
    /// The repository the per-task worktrees and the merge queue operate on.
    ///
    /// With `None`, every step runs in `workdir` and a `merge` step cannot run;
    /// that is the S1 behavior the engine's unit tests still use. With a
    /// repository, a per-task step runs in the task's worktree.
    pub repo: Option<Repo>,
    /// What tells the engine to pause or abandon at a step boundary.
    ///
    /// [`RunnerConfig::new`] installs [`KeepGoing`], so a caller that does not
    /// care about control behaves exactly as it did before the seam existed.
    pub control: Box<dyn Control>,
    /// Where the engine writes its log lines.
    pub log: Box<dyn LogSink>,
    /// Whether the runner refuses to start on a working tree that is dirty
    /// outside the engine's own `.scratch/` area (AGENTS.md, decision 13).
    ///
    /// This is the engine's invariant, not a driver's: a merge queue refuses a
    /// dirty checkout, so a run that starts over someone else's uncommitted
    /// work would only fail mid-run with `DirtyMain`, after its sessions have
    /// run. [`RunnerConfig::new`] and [`RunnerConfig::with_factory`] default it
    /// to `true`; a probe that deliberately drives a synthetic tree turns it
    /// off rather than assembling a `Runner` around the check.
    pub require_clean: bool,
    /// Why this config continues an existing record, when it does.
    ///
    /// Both constructors default it to [`ResumeReason::Continue`], which is the
    /// answer that cannot widen a budget by accident. A caller that resumes a
    /// blocked record because a person pressed Retry states
    /// [`ResumeReason::Retry`] here; a resumed record is then the one place the
    /// engine opens a new attempt window.
    pub resume: ResumeReason,
}

impl<H: Harness> RunnerConfig<H> {
    /// A config with the default attempt budget, the issue folder as the work
    /// directory, and a sink that drops the log.
    pub fn new(issue: impl Into<PathBuf>, workflow: Workflow, harness: H) -> Self
    where
        H: Clone + Send + Sync + 'static,
    {
        let issue = issue.into();
        Self {
            workdir: issue.clone(),
            issue,
            workflow,
            policy: None,
            factory: Some(Arc::new(SharedHarness(harness))),
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            repo: None,
            control: Box::new(KeepGoing),
            log: Box::new(NullLog),
            require_clean: true,
            resume: ResumeReason::Continue,
        }
    }

    /// A config whose harnesses come from `factory`, one per dispatched step.
    pub fn with_factory(
        issue: impl Into<PathBuf>,
        workflow: Workflow,
        factory: impl HarnessFactory<Harness = H> + Send + Sync + 'static,
    ) -> Self {
        let issue = issue.into();
        Self {
            workdir: issue.clone(),
            issue,
            workflow,
            policy: None,
            factory: Some(Arc::new(factory)),
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            repo: None,
            control: Box::new(KeepGoing),
            log: Box::new(NullLog),
            require_clean: true,
            resume: ResumeReason::Continue,
        }
    }
}

/// Drives a workflow over one issue folder.
///
/// Steps whose dependencies are met are dispatched together, up to the
/// workflow's `max_parallel`, with two rules that are not choices: two steps
/// that would run in the same folder never run at once, and a merge step is a
/// barrier — it waits for everything in flight and starts nothing while it
/// runs, because the merge queue refuses a checkout with uncommitted work.
pub struct Runner<H> {
    pub(crate) issue: PathBuf,
    pub(crate) workflow: Workflow,
    /// The flow's agent policy pinned for this run, when the flow has one.
    ///
    /// The runtime agent resolution reads it to tell the flow's own agent from
    /// a manually named one; `run.md` records its agent and revision.
    pub(crate) policy: Option<Policy>,
    /// Builds one harness per dispatched step: a run with several steps in
    /// flight needs one door connection each.
    pub(crate) harness_factory: Arc<dyn HarnessFactory<Harness = H> + Send + Sync>,
    pub(crate) max_attempts: u32,
    pub(crate) workdir: PathBuf,
    pub(crate) repo: Option<Repo>,
    pub(crate) control: Box<dyn Control>,
    pub(crate) log: Box<dyn LogSink>,
    pub(crate) status: RunStatus,
    /// Set when `load_run` read a closed record (`done`, `merged`, `abandoned`,
    /// `wontfix`): `run()` returns this status without running a step or
    /// writing `run.md`.
    pub(crate) closed: Option<RunStatus>,
    /// Task worktrees already created or found, by task number.
    pub(crate) worktrees: BTreeMap<u32, TaskWorktree>,
    /// Steps that have no outstanding work: every non-per-task step, and the
    /// per-task steps whose work is complete for every task (see `graph_done`).
    pub(crate) done: BTreeSet<String>,
    /// The same set for a step above the merge queue, which does not count the
    /// tasks the queue is about to unblock (see `graph_done_before_merge`).
    pub(crate) premerge_done: BTreeSet<String>,
    /// Per-task steps that finished, by step id and task number.
    pub(crate) completed: BTreeMap<String, BTreeSet<u32>>,
    /// Attempts spent, by step id and task number (`None` for a step that runs
    /// once). A dispatched step reads its next attempt from here, so a failure
    /// that earns a retry does not start again at 1.
    pub(crate) attempts: BTreeMap<(String, Option<u32>), u32>,
    /// Ready-to-write rows of `run.md`'s log table, oldest first.
    pub(crate) rows: Vec<String>,
    /// The step the engine is on, written into `run.md`'s `step:` at each step
    /// start. Without it a run that is mid-step reads like one that has not
    /// started the next step yet, which is what a screen without a live
    /// session shows.
    pub(crate) current_step: Option<String>,
    /// Questions this run has asked and is waiting on, by step id and task
    /// number, with the file that holds the open question.
    ///
    /// A question is asked once: this is what stops a later pass from writing
    /// a second file for one decision while the first is still open.
    pub(crate) pending_questions: BTreeMap<(String, Option<u32>), PathBuf>,
    /// When this run started, as an RFC 3339 UTC timestamp.
    pub(crate) started: String,
    /// Sentences the run record carries besides the stopping reason.
    ///
    /// A run whose issue folder is outside its repository can never commit its
    /// record to `main`, and a person reading `run.md` needs that stated rather
    /// than inferred from a merge that quietly declined. Each note is rendered
    /// once, as a `**Record:**` line, and kept for the life of the run.
    pub(crate) record: Vec<String>,
    /// Why the run stopped, rendered into `run.md` when it is not `Done`.
    pub(crate) note: Option<String>,
    /// Whether [`Runner::resume`] loaded an existing log; `run` continues it
    /// instead of starting over.
    pub(crate) resumed: bool,
    /// Retries of a blocked run, oldest first as `step @ timestamp`.
    ///
    /// A retry opens a new attempt window, so the log's attempt numbers start
    /// again at 1; this list is the record that says why (AGENTS.md).
    pub(crate) retried: Vec<String>,
    /// Restarts from code, oldest first, as `step@task @ timestamp (reason)`.
    ///
    /// A Restart from code opens a fresh attempt window for one task's lane,
    /// not the whole run; this list is the durable record that says why the
    /// window opened and keeps earlier windows' history readable.
    pub(crate) restarted: Vec<String>,
    /// Restores to last good, oldest first, as `step@task @ timestamp (reason)`.
    ///
    /// A Restore last good resets one task's branch to its base and opens a
    /// fresh attempt window for its lane; this list is the durable record of
    /// the decision, separate from Restart from code's list so a replay can
    /// tell what discarded the work.
    pub(crate) restored: Vec<String>,
    /// Fresh per-task attempt windows opened by Restart from code, by task.
    ///
    /// Each window names the code step and the row boundary before which the
    /// task's lane attempts and edge rounds belong to the previous window.
    pub(crate) task_windows: BTreeMap<u32, TaskWindow>,
    /// Fresh attempt windows opened by Rerun from step, in record order.
    pub(crate) step_windows: Vec<StepWindow>,
    /// Whether the run's result is on hold after an `approve-result` `no`.
    ///
    /// The durable marker is `held_result: true` in `run.md`'s front matter.
    /// While it is set the run stays Blocked: the question was consumed, no
    /// new one is opened and cleanup cannot start until a later
    /// [`crate::review::approve_held_result`] action clears it.
    pub(crate) held_result: bool,
    /// Why this runner continues an existing record; see [`ResumeReason`].
    pub(crate) resume: ResumeReason,
    /// Rows before this index belong to an earlier attempt window: a person's
    /// retry of a blocked run resets the rework edge budgets with the attempt
    /// budgets, and this is where the new window starts.
    pub(crate) edge_floor: usize,
    /// The cross-process claim on this run, held until the runner drops.
    pub(crate) _run_lock: crate::lock::RunLock,
    /// Steps that fell back to the harness default agent because their flow
    /// agent was not available, as `step=agent` entries, in first-seen order.
    ///
    /// `run.md` records the list in `agent_fallback`, and a resume reads it
    /// back so the warning outlives the app that saw it.
    pub(crate) agent_fallback: Vec<String>,
    /// Whether the run stopped because warp-agent's door was unavailable
    /// before a session existed. This is a wait for the environment, not a
    /// step failure or a question for a person; `run.md` records it as
    /// `waiting_for: warp-agent` so the app can show a warning.
    pub(crate) door_wait: bool,
    /// A typed door-unavailable error raised by an inline (merge-turn) step.
    ///
    /// An inline step returns `StepRun::Blocked` because the merge turn owns
    /// the shape of that outcome; this field tells the scheduler that the
    /// block was the door being unavailable, so the run waits instead of
    /// blocking and no attempt, repair or edge is recorded.
    pub(crate) inline_door_wait: Option<Error>,
    /// The durable record-commit obligation recorded in `run.md`
    /// (`pending_commit: issue` or `done`, ADR-0032). Set before the commit is
    /// attempted and cleared only after it succeeds.
    pub(crate) pending_commit: Option<PendingCommit>,
    /// The question file this run recorded it is waiting on, relative to the
    /// issue folder (ADR-0031). `None` for a legacy record: its answer is read
    /// with the newest-file rule until the next wait binds one.
    pub(crate) waiting_question: Option<String>,
    /// The nonce the recorded waiting question file must carry. `None` when
    /// the record predates the binding.
    pub(crate) waiting_nonce: Option<String>,
    /// The SHA-256 hex digest of the pinned `workflow.toml` recorded in
    /// `run.md` (ADR-0031), fixed when this runner opens the record so a pin
    /// edited during the run cannot be laundered by a later engine write.
    pub(crate) pin_hash: Option<String>,
    /// The pinned agent policy's content hash recorded in `run.md` (ADR-0031),
    /// fixed the same way.
    pub(crate) policy_hash: Option<String>,
    /// Whether the current merge turn stopped to wait for a person to merge a
    /// pull request (ADR-0035). The wait is not a failed attempt: the evidence
    /// writer records it as `waiting`, and no row or repair is written.
    pub(crate) pr_waiting: bool,
}

/// One failed attempt, as the repair record and the log need it.
pub(crate) struct Failure {
    pub(crate) outcome: FailureOutcome,
    pub(crate) summary: String,
    pub(crate) detail: Option<String>,
}

/// The word a failed attempt records in its repair and in `run.md`.
///
/// The words are the on-disk protocol: a person reads a repair's `outcome:`
/// front matter, and the app's store parses the log table's outcome column with
/// exactly these words, so the engine's writer and `src/store.rs`'s reader must
/// not disagree. An enum makes a typo a compile error and keeps the vocabulary
/// in one place; [`FailureOutcome::as_str`] is the one writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureOutcome {
    /// A harness session could not finish.
    Blocked,
    /// A gate command exited non-zero, or the cleanup could not finish.
    Failed,
    /// The task's branch has no commits that `main` lacks.
    Empty,
    /// The merge's rebase or merge conflicted.
    Conflicted,
    /// A gate the merge ran on the rebased branch failed.
    GateFailed,
    /// The main checkout has uncommitted work.
    Dirty,
}

impl FailureOutcome {
    /// Every word the engine can write, for the parser's error and its tests.
    const ALL: [Self; 6] = [
        Self::Blocked,
        Self::Failed,
        Self::Empty,
        Self::Conflicted,
        Self::GateFailed,
        Self::Dirty,
    ];

    /// The word written into the repair and the run's log row.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Empty => "empty",
            Self::Conflicted => "conflicted",
            Self::GateFailed => "gate-failed",
            Self::Dirty => "dirty",
        }
    }
}

impl std::str::FromStr for FailureOutcome {
    type Err = Error;

    /// The enum for a word read back from a repair or a log row.
    ///
    /// A word this build does not know is an error rather than a guess: a
    /// reader that cannot classify the record should say so.
    fn from_str(word: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|outcome| outcome.as_str() == word)
            .ok_or_else(|| {
                Error::Run(format!(
                    "`{word}` is not a failure outcome; expected one of: {}",
                    Self::ALL.map(Self::as_str).join(", ")
                ))
            })
    }
}

/// Whether a failed attempt may have another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// The step may run again while its attempt budget lasts.
    WhileBudget,
    /// No retry: the failure ends the step and stops the run, because the
    /// step's own loop — its rework budget — has run its course.
    Never,
}

/// One row of `run.md`'s log table, as resume reads it back.
pub(crate) struct LogRow {
    /// The row as it was written, with its line ending, so it can be kept.
    pub(crate) line: String,
    /// The step id in the first column.
    pub(crate) step: String,
    /// The task number in the second column, or `None` for `-`.
    pub(crate) task: Option<u32>,
    /// The row's durable identity in the third column.
    ///
    /// For a harness, gate, merge, cleanup or summary row this is the durable
    /// round number (`attempts/` suffix) of the attempt; for a `sent-back`
    /// row it is the round the rework edge took; a question step's row keeps
    /// its answer-window number.
    pub(crate) attempt: u32,
    /// The outcome in the fourth column.
    pub(crate) outcome: String,
}

impl LogRow {
    /// Parse one `| Step | Task | Attempt | Outcome | At |` row.
    ///
    /// Anything that is not a five-column row — the header, the separator, or
    /// prose around the table — is not a row and is skipped by the caller.
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let trimmed = line.trim();
        let inner = trimmed.strip_prefix('|')?.strip_suffix('|')?;
        let cells: Vec<&str> = inner.split('|').map(str::trim).collect();
        if cells.len() != 5 || cells[0].is_empty() || cells[0] == "Step" {
            return None;
        }
        if cells[0].chars().all(|character| character == '-') {
            return None;
        }
        let task = match cells[1] {
            "-" | "" => None,
            text => Some(text.parse::<u32>().ok()?),
        };
        Some(Self {
            line: format!("{trimmed}\n"),
            step: cells[0].to_owned(),
            task,
            attempt: cells[2].parse::<u32>().unwrap_or(1),
            outcome: cells[3].to_owned(),
        })
    }
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// Validate the graph and the gate wiring, and check the issue folder parses.
    ///
    /// A config built with [`RunnerConfig::new`] carries one harness, which is
    /// shared by every step it dispatches; a config built with
    /// [`RunnerConfig::with_factory`] builds a fresh one per step.
    pub fn new(config: RunnerConfig<H>) -> Result<Self>
    where
        H: Clone + Sync,
    {
        Self::build(config)
    }

    /// The one constructor: validate, then assemble.
    pub(crate) fn build(config: RunnerConfig<H>) -> Result<Self> {
        let RunnerConfig {
            issue,
            workflow,
            policy,
            factory,
            max_attempts,
            workdir,
            repo,
            control,
            log,
            require_clean,
            resume,
        } = config;

        // Per-task harness sessions run in a task worktree, while the prompt
        // names the issue folder and the files under it. Resolve the folder
        // once here so a path the driver took from the terminal cannot be
        // read relative to that worktree: the prompt, its attachments, the
        // task file and the run record all name the main checkout's folder.
        let issue = issue.canonicalize().unwrap_or(issue);

        if max_attempts == 0 {
            return Err(Error::Run("max_attempts must be at least 1".to_owned()));
        }
        workflow.validate()?;
        // Runner builds on a pinned graph; never block an existing pin on the
        // fresh-pin-only disable-mcp harness rule (abandon resumes here too).
        crate::prepare::validate_runtime_readiness(&workflow, true)?;
        if let Some(policy) = &policy {
            policy.validate(&workflow, &workflow.name)?;
        }
        for step in &workflow.steps {
            if step.kind == StepKind::Merge && repo.is_none() {
                return Err(Error::Run(format!(
                    "step `{}` merges a task branch, but the runner has no repository",
                    step.id
                )));
            }
            if step.kind == StepKind::Cleanup && repo.is_none() {
                return Err(Error::Run(format!(
                    "step `{}` removes task worktrees, but the runner has no repository",
                    step.id
                )));
            }
        }
        if !issue.is_dir() {
            return Err(Error::malformed_file(
                "issue folder",
                &issue,
                "not a directory",
            ));
        }
        Issue::open(&issue)?;

        // Pin digests are fixed when the runner opens the issue and verified
        // against the record when it already carries them (ADR-0031). A pin
        // edited while the run is live stays mismatched on the next load
        // instead of being re-hashed into the record by a later write.
        let mut pin_hash = None;
        let mut policy_hash = None;
        let record_path = issue.join("run.md");
        if let Ok(text) = std::fs::read_to_string(&record_path)
            && let Ok(document) = Document::parse(&text)
        {
            crate::prepare::verify_pin_hashes(&issue, &document)?;
            pin_hash = document
                .front
                .get(crate::prepare::PIN_HASH_KEY)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            policy_hash = document
                .front
                .get(crate::prepare::POLICY_HASH_KEY)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
        }
        if pin_hash.is_none() {
            pin_hash = crate::prepare::pinned_workflow_hash(&issue)?;
        }
        if policy_hash.is_none()
            && let Some(policy) = &policy
        {
            policy_hash =
                crate::prepare::pinned_policy_hash_for_write(&issue, Some(&policy.agent))?;
        }

        // The dirty-tree rule is the engine's, not a driver's (AGENTS.md,
        // decision 13). It was enforced by the two drivers before this, so a
        // future driver could assemble a `Runner` by hand, start on someone
        // else's uncommitted work, spend its sessions, and only learn at the
        // merge, where `DirtyMain` refuses a checkout the run cannot clean.
        //
        // The start preflight also refuses any checkout that is not on `main`
        // (including a detached HEAD) before a session can start: the commit
        // points and the merge queue only work on `main` (EN-03). The branch
        // check is the engine's invariant whether or not a probe opts out of
        // the dirty-tree check.
        if let Some(repo) = &repo {
            crate::prepare::require_main_checkout(&repo.root)?;
        }
        if require_clean && let Some(repo) = &repo {
            crate::prepare::require_clean_tree(&repo.root)?;
        }

        let Some(factory) = factory else {
            return Err(Error::Run(
                "the runner config carries neither a harness nor a factory".to_owned(),
            ));
        };
        // One run per repository, across processes: the host's own check only
        // sees this process, so the lock is what stops the CLI and a window
        // from writing the same issue folder at once.
        // A repository lock lives inside `.git/`, where it cannot make the
        // checkout dirty — `resolve_acquire_folder` resolves the `.git/` or
        // `.scratch/` folder below to the repository's common git directory,
        // shared with linked worktrees. A run without a repository (the
        // engine's unit tests) keeps its lock in the issue folder, which is
        // already the engine's. `acquire_for` records `issue` on the owner
        // line so `live_run_holder` can tell this issue's driver apart from
        // another issue's driver sharing the repository lock.
        let lock_folder = match &repo {
            Some(repo) if repo.root.join(".git").is_dir() => repo.root.join(".git"),
            Some(repo) => repo.root.join(".scratch"),
            None => issue.clone(),
        };
        let run_lock = crate::lock::RunLock::acquire_for(&lock_folder, &issue)?;

        let mut runner = Self {
            issue,
            workflow,
            policy,
            harness_factory: factory,
            max_attempts,
            workdir,
            repo,
            control,
            log,
            status: RunStatus::Running,
            closed: None,
            worktrees: BTreeMap::new(),
            done: BTreeSet::new(),
            premerge_done: BTreeSet::new(),
            completed: BTreeMap::new(),
            attempts: BTreeMap::new(),
            rows: Vec::new(),
            current_step: None,
            pending_questions: BTreeMap::new(),
            started: timestamp(SystemTime::now()),
            record: Vec::new(),
            note: None,
            resumed: false,
            retried: Vec::new(),
            restarted: Vec::new(),
            restored: Vec::new(),
            task_windows: BTreeMap::new(),
            step_windows: Vec::new(),
            held_result: false,
            resume,
            edge_floor: 0,
            _run_lock: run_lock,
            agent_fallback: Vec::new(),
            door_wait: false,
            inline_door_wait: None,
            pending_commit: None,
            waiting_question: None,
            waiting_nonce: None,
            pin_hash,
            policy_hash,
            pr_waiting: false,
        };
        let warnings = runner
            .repo
            .as_ref()
            .map(|repo| crate::prepare::preflight_warnings(&repo.root))
            .unwrap_or_default();
        for warning in warnings {
            runner.log_line(&format!("warning: {warning}"));
        }
        Ok(runner)
    }

    /// Build a runner whose harnesses come from `factory`, one per step.
    ///
    /// This is the app's path: a door harness cannot be cloned, and a run with
    /// several steps in flight needs one connection each.
    pub fn with_factory(config: RunnerConfig<H>) -> Result<Self> {
        Self::build(config)
    }

    /// Continue the run `run.md` records, with harnesses from a factory.
    pub fn resume_with_factory(config: RunnerConfig<H>) -> Result<Self> {
        let mut runner = Self::build(config)?;
        runner.load_run()?;
        Ok(runner)
    }

    /// Open the issue folder and continue the run `run.md` records.
    ///
    /// The log table's rows are loaded in order: a `done`, `passed` or `merged`
    /// row makes its step complete, and a later row for the same step and task
    /// clears that again. A missing `run.md` is simply a fresh run. The
    /// existing rows are kept and new rows are appended to them.
    pub fn resume(config: RunnerConfig<H>) -> Result<Self> {
        let mut runner = Self::build(config)?;
        runner.load_run()?;
        Ok(runner)
    }

    /// The run's current status; `Running` before [`Runner::run`] returns.
    pub fn status(&self) -> RunStatus {
        self.status
    }

    /// The harness, for tests that inspect what was called.
    pub fn harness(&self) -> H {
        self.harness_factory
            .build()
            .expect("a shared harness builds")
    }

    /// Drive the workflow until it finishes, pauses on a question or blocks.
    ///
    /// A runner built by [`Runner::new`] starts a fresh run and rewrites
    /// `run.md`; a runner built by [`Runner::resume`] continues the log it
    /// loaded instead.
    pub fn run(&mut self) -> Result<RunStatus> {
        // A closed record is never driven again: `load_run` read its status and
        // marked the runner, so a direct resume keeps the file as it was
        // instead of running steps or rewriting it as `running`.
        if let Some(status) = self.closed {
            return Ok(status);
        }
        if !self.resumed {
            self.start()?;
        }
        self.drive()
    }

    /// Append one line to the run's log sink.
    pub(crate) fn log_line(&mut self, line: &str) {
        self.log.write_line(line);
    }
}

#[cfg(test)]
pub(crate) mod tests;
