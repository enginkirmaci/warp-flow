//! The engine host: the app is the process that drives a run (decision 17).
//!
//! The host owns one blocking engine per issue folder on a `std::thread`, and
//! it holds the three things the UI shares with that worker: the control value
//! the worker reads at every step boundary, the log ring that taps the engine's
//! [`LogSink`], and a snapshot that S4b can publish on warp-flow's door without
//! a second translation.
//!
//! Nothing here is a gpui type: the window polls [`Host::snapshot`] in memory
//! and renders it, and a headless probe drives the same host through
//! [`Host::with_factory`] with a fake driver instead of warp-agent's door.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use warp_flow_core::artifact::Document;
use warp_flow_core::control::{SharedControl, Signal};
use warp_flow_core::door::DoorHarnessFactory;
use warp_flow_core::prepare::{Prepared, prepare, prepare_with_flow};
pub use warp_flow_core::review::{
    ApproveHeldResultApplied, ApproveHeldResultEligibility, ApproveHeldResultOutcome,
    RequestChangesApplied, RequestChangesEligibility, RequestChangesOutcome, RerunFromStepApplied,
    RerunFromStepEligibility, RerunFromStepOutcome, RestartFromCodeApplied,
    RestartFromCodeEligibility, RestartFromCodeOutcome, RestoreLastGoodApplied,
    RestoreLastGoodEligibility, RestoreLastGoodOutcome, ReviewEligibility, SkipTaskApplied,
    SkipTaskEligibility, SkipTaskOutcome,
};
use warp_flow_core::run::{
    LogSink, ResumeReason, RunStatus, closed_record_refusal, is_closed_record, timestamp,
};

/// The version of the snapshot document S4b publishes on the door.
pub const SCHEMA_VERSION: u32 = 1;

/// How often the window re-reads the in-memory snapshot. The engine's files
/// are still scanned on the store's slower interval; this only copies memory.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// How many engine log lines the host keeps per run. The oldest fall off first.
pub const LOG_CAPACITY: usize = 500;

/// How many of the newest log lines a snapshot carries.
pub const LOG_TAIL: usize = 120;

/// How long [`Host::shutdown`] waits for the workers to reach a boundary.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// One run's phase, from the app's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// The worker is being started; the engine has not reported yet.
    Starting,
    /// The engine is driving the run.
    Running,
    /// A pause was requested; the engine stops at the next step boundary.
    Pausing,
    /// The engine stopped at a boundary because a person paused it.
    Paused,
    /// The run waits on a question.
    Waiting,
    /// The host is stopping the run (the app is quitting).
    Finishing,
    /// Every step finished.
    Done,
    /// No step can advance.
    Blocked,
    /// A person abandoned the run.
    Abandoned,
    /// The worker returned an error, or the engine returned a status it cannot
    /// mean.
    Failed,
}

impl Phase {
    /// The string the snapshot and the door use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Pausing => "pausing",
            Self::Paused => "paused",
            Self::Waiting => "waiting",
            Self::Finishing => "finishing",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Abandoned => "abandoned",
            Self::Failed => "failed",
        }
    }

    /// Whether a worker is driving (or about to drive) this run.
    pub fn is_driving(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Pausing)
    }

    /// The phase an engine result leaves the run in.
    fn from_status(status: RunStatus) -> Self {
        match status {
            RunStatus::Running => Self::Failed,
            RunStatus::Waiting => Self::Waiting,
            RunStatus::Paused => Self::Paused,
            RunStatus::Abandoned => Self::Abandoned,
            RunStatus::Blocked => Self::Blocked,
            RunStatus::Done => Self::Done,
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether a worker starts a fresh run or continues `run.md`'s record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveMode {
    /// A fresh run: `Runner::new`.
    Fresh,
    /// A run resumed from its record: `Runner::resume`, continuing the
    /// budgets the record already spent unless the caller says otherwise.
    Resume(ResumeReason),
}

impl DriveMode {
    /// Whether this worker continues a record rather than starting one.
    pub fn is_resume(self) -> bool {
        matches!(self, Self::Resume(_))
    }

    /// The reason the engine is handed for a resume; a fresh run has none, so
    /// it gets the answer that never widens a budget.
    pub fn resume_reason(self) -> ResumeReason {
        match self {
            Self::Fresh => ResumeReason::Continue,
            Self::Resume(reason) => reason,
        }
    }
}

/// What [`Host::answer`] did once the answer was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerOutcome {
    /// The answer was written and this window's engine is continuing the run.
    Resumed,
    /// The answer was written, but no engine of this window was waiting on it,
    /// so the run continues when whoever drives it resumes.
    Recorded,
}

/// Why a typed review action did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewActionError {
    /// The engine refused the action; the sentence says why and what to do
    /// next, and the engine wrote nothing.
    Refused {
        /// One actionable sentence from the engine.
        reason: String,
    },
    /// A worker is already actively driving the run or its repository; the UI
    /// can offer the action again after that worker stops.
    Driving {
        /// One actionable sentence naming the in-flight run and its phase.
        reason: String,
    },
    /// The host could not prepare the run or the engine failed while applying
    /// the action; the message is the engine's own.
    Engine(String),
}

impl fmt::Display for ReviewActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { reason } | Self::Driving { reason } => f.write_str(reason),
            Self::Engine(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ReviewActionError {}

/// Everything a [`Driver`] may use. The real driver builds a `Runner`; a probe
/// builds whatever proves the host without a model.
pub struct DriverContext {
    /// The canonical issue folder the run drives.
    pub issue: PathBuf,
    /// Everything `core::prepare` validated.
    pub prepared: Arc<Prepared>,
    /// Fresh or resumed.
    pub mode: DriveMode,
    /// The value the engine reads at each step boundary.
    pub control: SharedControl,
    /// The engine's log tap.
    pub log: LogRing,
}

/// The blocking engine behind the host's worker thread.
///
/// The real implementation is [`EngineDriver`], which builds a
/// [`Runner`] with a `DoorHarness`; a probe passes a fake through
/// [`Host::with_factory`].
pub trait Driver: Send {
    /// Drive the run to its next stopping point and report the engine's status.
    fn run(&mut self) -> warp_flow_core::Result<RunStatus>;
}

/// How a [`Host`] builds a driver for one run. The factory runs **inside** the
/// worker thread, so connecting to the door never blocks the UI.
pub type DriverFactory =
    dyn Fn(DriverContext) -> warp_flow_core::Result<Box<dyn Driver + Send>> + Send + Sync;

/// The real driver: connect to warp-agent's door, then drive a `Runner`.
struct EngineDriver {
    context: DriverContext,
}

impl Driver for EngineDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        // one door connection per dispatched step: a run may have several
        // steps in flight, and one client's event stream cannot serve two
        // sessions
        let mut factory = DoorHarnessFactory::ensure_started();
        if let Some(policy) = self.context.prepared.policy.clone() {
            factory = factory.with_flow_agent(policy, self.context.prepared.repo.root.clone());
        }
        let config = self.context.prepared.config_with_factory(
            factory,
            Box::new(self.context.log.clone()),
            Box::new(self.context.control.clone()),
            self.context.mode.resume_reason(),
        );
        // `Prepared::runner_with_factory` is the pairing the CLI uses: the
        // engine validates the graph, the issue folder **and the working
        // tree**, so this driver cannot start a run the engine would refuse.
        // Assembling a `Runner` by hand here used to skip the last check.
        let mut runner = self.context.prepared.runner_with_factory(config)?;
        runner.run()
    }
}

/// Build the real driver, used by [`Host::new`].
fn engine_driver(context: DriverContext) -> warp_flow_core::Result<Box<dyn Driver + Send>> {
    Ok(Box::new(EngineDriver { context }))
}

/// The engine's log, kept in a shared ring buffer: newest last, capped at
/// [`LOG_CAPACITY`], readable as the last [`LOG_TAIL`] lines by a snapshot.
#[derive(Debug, Clone)]
pub struct LogRing {
    lines: Arc<Mutex<VecDeque<String>>>,
    capacity: usize,
}

impl LogRing {
    /// A ring that keeps the newest `capacity` lines.
    pub fn new(capacity: usize) -> Self {
        Self {
            lines: Arc::new(Mutex::new(VecDeque::with_capacity(capacity))),
            capacity,
        }
    }

    /// Append one line, dropping the oldest once the ring is full.
    pub fn push(&self, line: impl Into<String>) {
        let mut lines = lock(&self.lines);
        if self.capacity == 0 {
            return;
        }
        if lines.len() == self.capacity {
            lines.pop_front();
        }
        lines.push_back(line.into());
    }

    /// How many lines the ring holds now (at most its capacity).
    pub fn len(&self) -> usize {
        lock(&self.lines).len()
    }

    /// Whether the ring holds no line.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every line the ring holds, oldest first.
    pub fn lines(&self) -> Vec<String> {
        lock(&self.lines).iter().cloned().collect()
    }

    /// The newest `count` lines, still oldest first.
    pub fn tail(&self, count: usize) -> Vec<String> {
        let lines = lock(&self.lines);
        let start = lines.len().saturating_sub(count);
        lines.iter().skip(start).cloned().collect()
    }
}

impl LogSink for LogRing {
    fn write_line(&mut self, line: &str) {
        self.push(line);
    }
}

/// One run as an in-memory snapshot: what S4b publishes and what the window
/// renders. It never reads the filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSnapshot {
    /// The issue folder the run drives (canonical).
    pub issue: PathBuf,
    /// The repository root.
    pub repo: PathBuf,
    /// The issue's title, from `spec.md`.
    pub title: String,
    /// The app's phase for this run.
    pub phase: Phase,
    /// The engine's last status, when it has reported one: the same vocabulary
    /// the scan reads from `run.md`, so the window compares one enum.
    pub status: Option<crate::store::RunState>,
    /// When the host started driving, RFC 3339 UTC.
    pub started: String,
    /// When the worker finished, RFC 3339 UTC.
    pub finished: Option<String>,
    /// Why the worker failed, when it did.
    pub error: Option<String>,
    /// The newest engine log lines, oldest first.
    pub log: Vec<String>,
}

impl RunSnapshot {
    /// Whether a worker is driving this run.
    pub fn is_driving(&self) -> bool {
        self.phase.is_driving()
    }
}

/// Every run this host has driven in this session, active or finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostSnapshot {
    /// The document version, for the door (S4b) and host snapshot consumers.
    pub schema_version: u32,
    /// The runs, ordered by issue folder.
    pub runs: Vec<RunSnapshot>,
}

impl Default for HostSnapshot {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            runs: Vec::new(),
        }
    }
}

impl HostSnapshot {
    /// The run for `issue`, if this host has one.
    pub fn run(&self, issue: &Path) -> Option<&RunSnapshot> {
        self.runs.iter().find(|run| run.issue == issue)
    }

    /// The run currently being driven in `repo`, if there is one.
    ///
    /// `repo` is the resolved git root of the configured repository. Comparing
    /// resolved roots matters: a configured child checkout under another
    /// repository is a different repository, not a run of its parent.
    pub fn active_for(&self, repo: &Path) -> Option<&RunSnapshot> {
        self.runs
            .iter()
            .find(|run| run.is_driving() && run.repo == repo)
    }

    /// The run a worker is driving that holds `repo_root`'s run lock, by the
    /// same rule [`Host::begin`] refuses a second run with: the resolved repo
    /// matches, or the run's issue folder lives under it. The UI reads this to
    /// disable Start/Resume and name the active run before the click instead
    /// of letting the host refuse after it.
    pub fn driving_in_repo(&self, repo_root: &Path) -> Option<&RunSnapshot> {
        self.runs.iter().find(|run| {
            run.is_driving() && (run.repo == repo_root || run.issue.starts_with(repo_root))
        })
    }

    /// Every run a worker is driving right now.
    pub fn driving(&self) -> impl Iterator<Item = &RunSnapshot> {
        self.runs.iter().filter(|run| run.is_driving())
    }

    /// The window-title and activity-chip phrase: `Driving 001-demo`, or
    /// `Driving 2 runs` when several are moving.
    ///
    /// Both cases carry the word: a bare count reads as an unfinished sentence,
    /// and the design's activity phrases are always count (or name) plus word.
    pub fn driving_label(&self) -> Option<String> {
        let mut driving = self.driving();
        let first = driving.next()?;
        let more = driving.count();
        let name = first
            .issue
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| first.issue.display().to_string());
        Some(if more == 0 {
            format!("Driving {name}")
        } else {
            format!("Driving {} runs", more + 1)
        })
    }
}

/// The app's shared engine state: one run per repository at a time, kept by
/// issue folder in memory.
pub struct Host {
    factory: Arc<DriverFactory>,
    runs: Mutex<BTreeMap<PathBuf, Arc<RunSlot>>>,
    shutting_down: AtomicBool,
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

impl Host {
    /// A host that drives runs with warp-agent's door.
    pub fn new() -> Self {
        Self::with_factory(engine_driver)
    }

    /// A host that builds its drivers with `factory`.
    ///
    /// The factory is called on the run's worker thread with everything the
    /// driver may use. A probe passes a fake so it never needs warp-agent on
    /// the machine.
    pub fn with_factory<F>(factory: F) -> Self
    where
        F: Fn(DriverContext) -> warp_flow_core::Result<Box<dyn Driver + Send>>
            + Send
            + Sync
            + 'static,
    {
        Self {
            factory: Arc::new(factory),
            runs: Mutex::new(BTreeMap::new()),
            shutting_down: AtomicBool::new(false),
        }
    }

    /// Start a fresh run for `issue`, on a worker thread.
    ///
    /// Everything is prepared and validated first, so a bad workflow, a gate
    /// that is not defined or a dirty working tree is a `start` error the run
    /// screen can show, never a panic and never a half-started run.
    pub fn start(&self, issue: &Path) -> std::result::Result<(), String> {
        self.begin(issue, DriveMode::Fresh, None, None)
    }

    /// Start a fresh run for `issue` with an explicit flow selection.
    ///
    /// `flow` names a flow in the repository by its identity: a named flow's
    /// id, or the legacy flow's embedded `Workflow.name` (ADR-0028). A flow
    /// selection is resolved only while the issue is unpinned; an existing
    /// `<issue>/workflow.toml` always wins, and a selection naming a different
    /// flow is refused by the engine with a message naming the pinned flow and
    /// the requested one. The refusal surfaces as the run's failed phase error,
    /// like every other preparation failure in [`Host::start`]. `None` applies
    /// the default resolution rule, so it behaves exactly like [`Host::start`].
    ///
    /// Resume and retry never take a selection: once an issue is pinned, its
    /// copy is the run's only workflow source.
    pub fn start_with_flow(
        &self,
        issue: &Path,
        flow: Option<&str>,
    ) -> std::result::Result<(), String> {
        self.begin(issue, DriveMode::Fresh, flow, None)
    }

    /// Continue `issue`'s run from `run.md`, on a worker thread.
    pub fn resume(&self, issue: &Path) -> std::result::Result<(), String> {
        self.begin(issue, DriveMode::Resume(ResumeReason::Continue), None, None)
    }

    /// Continue a blocked run because a person pressed Retry.
    ///
    /// This is the one resume that opens a new attempt window, and the only
    /// caller that may ask for it: the engine reads the reason and clears the
    /// budgets, recording the retry in `run.md`. Every other resume — a pause
    /// continued, a question answered, a takeover, an abandon being recorded —
    /// goes through [`Host::resume`] and keeps the budgets already spent.
    pub fn retry(&self, issue: &Path) -> std::result::Result<(), String> {
        self.begin(issue, DriveMode::Resume(ResumeReason::Retry), None, None)
    }

    /// Ask a driven run to pause at its next step boundary.
    ///
    /// The request is a value the worker reads; it stops no session mid-step.
    /// A request that arrives when the run waits on a question (no worker is
    /// running) is written to `run.md` as `status: paused` instead of being
    /// left as a control signal a later Resume would clear.
    pub fn pause(&self, issue: &Path) -> std::result::Result<(), String> {
        let issue = canonical_issue(issue);
        let runs = lock(&self.runs);
        let Some(slot) = runs.get(&issue) else {
            return Err(format!(
                "No run here is being driven (`{}`).",
                issue.display()
            ));
        };
        slot.shared.request_pause()
    }

    /// Abandon `issue`'s run at its next step boundary.
    ///
    /// A run with a worker is asked and stops at its boundary, as before. A run
    /// whose worker is gone — waiting on a question, paused, blocked — has
    /// nobody to ask, and only the engine may write `run.md`, so this starts a
    /// resume worker whose control value is already [`Signal::Abandon`]: the
    /// engine's first step-boundary check records the abandon before any step
    /// runs (decision 17's seam, used for a second verb).
    pub fn abandon(&self, issue: &Path) -> std::result::Result<(), String> {
        let issue = canonical_issue(issue);
        // A closed record has nothing left to abandon, and its status is the
        // record's final word: refuse it like every other verb rather than
        // starting a synthetic resume worker it would only decline to drive.
        if let Some(status) = closed_record_status(&issue) {
            return Err(closed_record_refusal(&issue_id(&issue), &status));
        }
        let shared = {
            let runs = lock(&self.runs);
            runs.get(&issue).map(|slot| Arc::clone(&slot.shared))
        };
        match shared {
            Some(shared) if shared.phase().is_driving() => shared.request_abandon(),
            // A worker that is gone is resumed only to record the abandon. A
            // run this window never drove — a paused record opened after a
            // restart — takes the same path: the engine writes the status and
            // runs no step before it reads the signal.
            // `begin` also pre-checks an external `run_driver` lock before it
            // resets any slot, so an abandon never races a live CLI driver.
            // The abandon is recorded, never a retry: resuming to write the
            // status must not open the attempt window a person did not open.
            _ => self.begin(
                &issue,
                DriveMode::Resume(ResumeReason::Continue),
                None,
                Some(Signal::Abandon),
            ),
        }
    }

    /// Write an answer back into one of this issue's question files.
    ///
    /// The host owns the write so the run screen and, in S4b, warp-flow's door
    /// share one writer; the engine owns every other transition.
    ///
    /// A run this window drove to its question is resumed here: the answer is
    /// the only thing the engine was waiting for, and nobody else is at that
    /// issue folder, so making a person press Resume as well would be a second
    /// step for one act. A run this window never drove belongs to whoever does
    /// drive it — the headless CLI — so its answer is only recorded and that
    /// driver continues the run.
    pub fn answer(
        &self,
        issue: &Path,
        question: &Path,
        text: &str,
    ) -> std::result::Result<AnswerOutcome, String> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("Warp Flow is shutting down; answers are no longer accepted.".to_owned());
        }
        let issue = canonical_issue(issue);
        let question = resolve_question(&issue, question)?;
        let waiting = {
            let runs = lock(&self.runs);
            runs.get(&issue)
                .is_some_and(|slot| slot.shared.phase() == Phase::Waiting)
        };
        if !waiting {
            let repo = warp_flow_core::worktree::Repo::open(&issue)
                .ok()
                .map(|repo| repo.root);
            if let Some(owner) = warp_flow_core::lock::run_driver(repo.as_deref(), &issue) {
                return Err(format!(
                    "Another warp-flow process is already driving `{id}` ({owner}); refusing to \
                     write an answer while it holds the run lock.",
                    id = issue_id(&issue)
                ));
            }
        }
        answer_question(&question, text)?;
        if !waiting {
            return Ok(AnswerOutcome::Recorded);
        }
        // A failed resume leaves the answer in place and the run waiting; the
        // run screen offers Resume, and that press reports the reason.
        match self.resume(&issue) {
            Ok(()) => Ok(AnswerOutcome::Resumed),
            Err(_) => Ok(AnswerOutcome::Recorded),
        }
    }

    /// The engine's read-only answer to which review actions apply to `task`.
    ///
    /// The query reads the pinned workflow, `run.md`, the task files and the
    /// open question files; it writes nothing and starts no worker. While any
    /// worker of this host is actively driving the run or its repository the
    /// query refuses, so a view disables the action instead of racing the
    /// engine.
    pub fn review_eligibility(
        &self,
        issue: &Path,
        task: u32,
    ) -> std::result::Result<ReviewEligibility, ReviewActionError> {
        let issue = canonical_issue(issue);
        let refusal = {
            let runs = lock(&self.runs);
            driving_refusal(&runs, &issue)
        };
        if let Some(reason) = refusal {
            return Ok(ReviewEligibility {
                task,
                request_changes: RequestChangesEligibility::Refused {
                    reason: reason.clone(),
                },
                restart_from_code: RestartFromCodeEligibility::Refused {
                    reason: reason.clone(),
                },
                restore_last_good: RestoreLastGoodEligibility::Refused {
                    reason: reason.clone(),
                },
                approve_held_result: ApproveHeldResultEligibility::Refused {
                    reason: reason.clone(),
                },
                skip_task: SkipTaskEligibility::Refused { reason },
            });
        }
        warp_flow_core::review::eligibility(&issue, task)
            .map_err(|error| ReviewActionError::Engine(error.to_string()))
    }

    /// The engine's read-only, run-scoped answer to whether the held result
    /// can be approved now.
    ///
    /// This is the companion to [`Host::review_eligibility`] for surfaces that
    /// hold a run rather than a selected task; the task-scoped query carries
    /// the same verdict in its `approve_held_result` field. Like that query it
    /// writes nothing and starts no worker; while any worker of this host is
    /// actively driving the run or its repository it reports the in-flight
    /// refusal so a view disables the action instead of racing the engine.
    pub fn held_result_eligibility(
        &self,
        issue: &Path,
    ) -> std::result::Result<ApproveHeldResultEligibility, ReviewActionError> {
        let issue = canonical_issue(issue);
        let refusal = {
            let runs = lock(&self.runs);
            driving_refusal(&runs, &issue)
        };
        if let Some(reason) = refusal {
            return Ok(ApproveHeldResultEligibility::Refused { reason });
        }
        warp_flow_core::review::held_result_eligibility(&issue)
            .map_err(|error| ReviewActionError::Engine(error.to_string()))
    }

    /// Send one task back along its completed review step's `verdict_changes`
    /// edge through the engine.
    ///
    /// The action runs on a host worker under the host's per-repository lock:
    /// the worker prepares the run, invokes the engine's Request changes
    /// action and, when the engine applies it, drives the run along the edge's
    /// target. A refused action, a busy worker and a preparation/engine
    /// failure are returned to the caller; a failure while the continuation
    /// drives surfaces through [`Host::snapshot`] and the engine log, as every
    /// host worker does.
    pub fn request_changes(
        &self,
        issue: &Path,
        task: u32,
        note: &str,
    ) -> std::result::Result<RequestChangesApplied, ReviewActionError> {
        let note = note.trim();
        if note.is_empty() {
            return Err(ReviewActionError::Refused {
                reason: "Write what should change before sending it back.".to_owned(),
            });
        }
        self.review_action(
            issue,
            ReviewAction::RequestChanges {
                task,
                note: note.to_owned(),
            },
        )
        .map(|applied| match applied {
            ReviewActionApplied::RequestChanges(applied) => applied,
            ReviewActionApplied::RestartFromCode(_)
            | ReviewActionApplied::RestoreLastGood(_)
            | ReviewActionApplied::ApproveHeldResult(_)
            | ReviewActionApplied::SkipTask(_)
            | ReviewActionApplied::RerunFromStep(_) => {
                unreachable!("request_changes dispatches the Request changes verb")
            }
        })
    }

    /// Reopen one task's code lane with a fresh attempt window through the
    /// engine.
    ///
    /// The action runs on a host worker under the host's per-repository lock:
    /// the worker prepares the run, invokes the engine's Restart from code
    /// action and, when the engine applies it, drives the run from the reopened
    /// code step. A refused action, a busy worker and a preparation/engine
    /// failure are returned to the caller; a failure while the continuation
    /// drives surfaces through [`Host::snapshot`] and the engine log, as every
    /// host worker does.
    pub fn restart_from_code(
        &self,
        issue: &Path,
        task: u32,
    ) -> std::result::Result<RestartFromCodeApplied, ReviewActionError> {
        self.review_action(issue, ReviewAction::RestartFromCode { task })
            .map(|applied| match applied {
                ReviewActionApplied::RestartFromCode(applied) => applied,
                ReviewActionApplied::RequestChanges(_)
                | ReviewActionApplied::RestoreLastGood(_)
                | ReviewActionApplied::ApproveHeldResult(_)
                | ReviewActionApplied::SkipTask(_)
                | ReviewActionApplied::RerunFromStep(_) => {
                    unreachable!("restart_from_code dispatches the Restart from code verb")
                }
            })
    }

    /// Discard one task's uncommitted and committed work back to its base
    /// state and leave the run paused at code, through the engine.
    ///
    /// The action runs on a host worker under the host's per-repository lock:
    /// the worker prepares the run and invokes the engine's Restore last good
    /// action. An accepted action is already durable and Paused in `run.md`;
    /// the worker records the paused phase and returns without building a
    /// driver or starting a session. A refused action, a busy worker and a
    /// preparation/engine failure are returned to the caller.
    pub fn restore_last_good(
        &self,
        issue: &Path,
        task: u32,
    ) -> std::result::Result<RestoreLastGoodApplied, ReviewActionError> {
        self.review_action(issue, ReviewAction::RestoreLastGood { task })
            .map(|applied| match applied {
                ReviewActionApplied::RestoreLastGood(applied) => applied,
                ReviewActionApplied::RequestChanges(_)
                | ReviewActionApplied::RestartFromCode(_)
                | ReviewActionApplied::ApproveHeldResult(_)
                | ReviewActionApplied::SkipTask(_)
                | ReviewActionApplied::RerunFromStep(_) => {
                    unreachable!("restore_last_good dispatches the Restore last good verb")
                }
            })
    }

    /// Approve a result the earlier `approve-result` `no` left on hold.
    ///
    /// The action is run-scoped and runs on a host worker under the host's
    /// per-repository lock: the worker prepares the run, invokes the engine's
    /// Approve held result action and, when the engine applies it, drives the
    /// continuation from the satisfied result gate so cleanup follows the
    /// documented summary -> approve-result -> cleanup order. A refused action,
    /// a busy worker and a preparation/engine failure are returned to the
    /// caller; a failure while the continuation drives surfaces through
    /// [`Host::snapshot`] and the engine log, as every host worker does.
    pub fn approve_held_result(
        &self,
        issue: &Path,
    ) -> std::result::Result<ApproveHeldResultApplied, ReviewActionError> {
        self.review_action(issue, ReviewAction::ApproveHeldResult)
            .map(|applied| match applied {
                ReviewActionApplied::ApproveHeldResult(applied) => applied,
                ReviewActionApplied::RequestChanges(_)
                | ReviewActionApplied::RestartFromCode(_)
                | ReviewActionApplied::RestoreLastGood(_)
                | ReviewActionApplied::SkipTask(_)
                | ReviewActionApplied::RerunFromStep(_) => {
                    unreachable!("approve_held_result dispatches the Approve held result verb")
                }
            })
    }

    /// Record a durable skip disposition on one task through the engine.
    ///
    /// The action runs on a host worker under the host's per-repository lock:
    /// the worker prepares the run, invokes the engine's Skip task action and,
    /// when the engine applies it, drives the continuation (a skip parks one
    /// task so the rest of the run can proceed, and a run with only skipped
    /// tasks remaining may finish). A refused action, a busy worker and a
    /// preparation/engine failure are returned to the caller; a failure while
    /// the continuation drives surfaces through [`Host::snapshot`] and the
    /// engine log, as every host worker does.
    pub fn skip_task(
        &self,
        issue: &Path,
        task: u32,
        reason: &str,
    ) -> std::result::Result<SkipTaskApplied, ReviewActionError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(ReviewActionError::Refused {
                reason: "Write why the task is being skipped before skipping it.".to_owned(),
            });
        }
        self.review_action(
            issue,
            ReviewAction::SkipTask {
                task,
                reason: reason.to_owned(),
            },
        )
        .map(|applied| match applied {
            ReviewActionApplied::SkipTask(applied) => applied,
            ReviewActionApplied::RequestChanges(_)
            | ReviewActionApplied::RestartFromCode(_)
            | ReviewActionApplied::RestoreLastGood(_)
            | ReviewActionApplied::ApproveHeldResult(_)
            | ReviewActionApplied::RerunFromStep(_) => {
                unreachable!("skip_task dispatches the Skip task verb")
            }
        })
    }

    /// The engine's read-only, run-scoped answer to whether `step` can be
    /// rerun from now.
    ///
    /// Like [`Host::held_result_eligibility`] it writes nothing and starts no
    /// worker; while any worker of this host is actively driving the run or its
    /// repository it reports the in-flight refusal so a view disables the
    /// action instead of racing the engine.
    pub fn rerun_from_step_eligibility(
        &self,
        issue: &Path,
        step: &str,
    ) -> std::result::Result<RerunFromStepEligibility, ReviewActionError> {
        let issue = canonical_issue(issue);
        let refusal = {
            let runs = lock(&self.runs);
            driving_refusal(&runs, &issue)
        };
        if let Some(reason) = refusal {
            return Ok(RerunFromStepEligibility::Refused { reason });
        }
        warp_flow_core::review::rerun_from_step_eligibility(&issue, step)
            .map_err(|error| ReviewActionError::Engine(error.to_string()))
    }

    /// Rerun a run from `step` through the engine, driving the continuation.
    ///
    /// The action runs on a host worker under the host's per-repository lock:
    /// the worker prepares the run, invokes the engine's Rerun from step action
    /// (which records `step_windows: <step>@<row index>` and un-completes the
    /// target and its enabled downstream closure) and, when applied, drives the
    /// run from the reopened target. A refused action, a busy worker and a
    /// preparation/engine failure are returned to the caller.
    pub fn rerun_from_step(
        &self,
        issue: &Path,
        step: &str,
    ) -> std::result::Result<RerunFromStepApplied, ReviewActionError> {
        self.review_action(
            issue,
            ReviewAction::RerunFromStep {
                step: step.to_owned(),
            },
        )
        .map(|applied| match applied {
            ReviewActionApplied::RerunFromStep(applied) => applied,
            ReviewActionApplied::RequestChanges(_)
            | ReviewActionApplied::RestartFromCode(_)
            | ReviewActionApplied::RestoreLastGood(_)
            | ReviewActionApplied::ApproveHeldResult(_)
            | ReviewActionApplied::SkipTask(_) => {
                unreachable!("rerun_from_step dispatches the Rerun from step verb")
            }
        })
    }

    /// Dispatch one typed review verb on a host worker under the repository
    /// lock.
    ///
    /// The runs lock is held across the busy check and thread spawn, then
    /// dropped while the worker prepares and applies the action so a slow
    /// action never locks out snapshots or other verbs. It is re-locked only
    /// to install the worker handle. The worker reports the engine's decision
    /// before it drives, which lets validation/refusal results be returned
    /// while the continuation stays asynchronous.
    fn review_action(
        &self,
        issue: &Path,
        action: ReviewAction,
    ) -> std::result::Result<ReviewActionApplied, ReviewActionError> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(ReviewActionError::Refused {
                reason: "Warp Flow is shutting down; review actions are no longer accepted."
                    .to_owned(),
            });
        }
        let issue = canonical_issue(issue);
        let id = issue_id(&issue);
        let (shared, handle, receiver) = {
            let runs = lock(&self.runs);
            if self.shutting_down.load(Ordering::SeqCst) {
                return Err(ReviewActionError::Refused {
                    reason: "Warp Flow is shutting down; review actions are no longer accepted."
                        .to_owned(),
                });
            }
            if let Some(reason) = driving_refusal(&runs, &issue) {
                return Err(ReviewActionError::Driving { reason });
            }
            let repo_root = enclosing_repo(&issue);
            let shared = match runs.get(&issue) {
                Some(slot) => Arc::clone(&slot.shared),
                None => Arc::new(RunState::new(&issue, &repo_root, &id)),
            };
            let (sender, receiver) = mpsc::channel();
            let factory = Arc::clone(&self.factory);
            let worker = Arc::clone(&shared);
            let name = format!("warp-flow-review-{}", worker.id());
            let worker_issue = issue.clone();
            let handle = thread::Builder::new()
                .name(name)
                .spawn(move || review_worker(worker_issue, action, worker, factory, sender))
                .map_err(|error| {
                    ReviewActionError::Engine(format!(
                        "could not start a review worker for `{id}`: {error}"
                    ))
                })?;
            (shared, handle, receiver)
        };

        let report = receiver.recv_timeout(Duration::from_secs(120));
        match report {
            Ok(ReviewWorkerReport::Applied(applied)) => {
                let mut runs = lock(&self.runs);
                install_worker(&mut runs, issue, Arc::clone(&shared), Some(handle));
                Ok(applied)
            }
            Ok(ReviewWorkerReport::Refused { reason }) => {
                let _ = handle.join();
                Err(ReviewActionError::Refused { reason })
            }
            Ok(ReviewWorkerReport::Failed(message)) => {
                let _ = handle.join();
                {
                    let mut runs = lock(&self.runs);
                    install_worker(&mut runs, issue, shared, None);
                }
                Err(ReviewActionError::Engine(message))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Keep the handle in the slot so shutdown and the slot count
                // still know about a worker that is merely slow; never block
                // the caller on joining it.
                let mut runs = lock(&self.runs);
                install_worker(&mut runs, issue, Arc::clone(&shared), Some(handle));
                drop(runs);
                Err(ReviewActionError::Engine(format!(
                    "the review worker for `{id}` did not report within 120 seconds"
                )))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                Err(ReviewActionError::Engine(format!(
                    "the review worker for `{id}` stopped before reporting its action"
                )))
            }
        }
    }

    /// The in-memory snapshot the window renders and the door publishes. It
    /// never touches the filesystem.
    pub fn snapshot(&self) -> HostSnapshot {
        let runs = lock(&self.runs);
        HostSnapshot {
            schema_version: SCHEMA_VERSION,
            runs: runs.values().map(|slot| slot.shared.snapshot()).collect(),
        }
    }

    /// The run currently being driven in `repo`, for the board's mark.
    pub fn active_for(&self, repo: &Path) -> Option<RunSnapshot> {
        self.snapshot().active_for(repo).cloned()
    }

    /// The phase of `issue`'s run, if this host has it.
    pub fn phase(&self, issue: &Path) -> Option<Phase> {
        let issue = canonical_issue(issue);
        lock(&self.runs).get(&issue).map(|slot| slot.shared.phase())
    }

    /// Request an abandon from every driven run and join the workers, waiting
    /// at most [`DEFAULT_SHUTDOWN_TIMEOUT`].
    pub fn shutdown(&self) {
        self.shutdown_within(DEFAULT_SHUTDOWN_TIMEOUT);
    }

    /// [`Host::shutdown`] with an explicit wait budget.
    ///
    /// A worker inside a long gate cannot be killed safely; it is asked to stop
    /// at its next boundary and joined until the budget runs out. After that the
    /// handle is released, because a blocking engine has no cancellation point
    /// the host can reach.
    pub fn shutdown_within(&self, budget: Duration) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let slots: Vec<Arc<RunSlot>> = lock(&self.runs).values().cloned().collect();
        for slot in &slots {
            if slot.shared.phase().is_driving() {
                slot.shared.set_phase(Phase::Finishing);
                slot.shared.control.request(Signal::Abandon);
            }
        }
        let deadline = Instant::now() + budget;
        for slot in slots {
            let handle = lock(&slot.join).take();
            let Some(handle) = handle else {
                continue;
            };
            loop {
                if handle.is_finished() {
                    let _ = handle.join();
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Build and start one worker, fresh or resumed.
    fn begin(
        &self,
        issue: &Path,
        mode: DriveMode,
        flow: Option<&str>,
        initial: Option<Signal>,
    ) -> std::result::Result<(), String> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("Warp Flow is shutting down; no new run can start.".to_owned());
        }
        let issue = canonical_issue(issue);
        let id = issue_id(&issue);
        // The checks that decide whether a run may start at all are cheap
        // reads; the preparation that reads and validates the checkout runs on
        // the worker, so a slow disk never holds the frame that pressed Start.
        let repo_root = enclosing_repo(&issue);
        // A closed record — finished, merged, abandoned or won't-fix — is not
        // restarted, resumed, retried or abandoned by any verb; the sentence
        // names its status so a person sees why.
        if let Some(status) = closed_record_status(&issue) {
            return Err(closed_record_refusal(&id, &status));
        }
        if mode.is_resume() && !issue.join("run.md").is_file() {
            return Err(format!(
                "`{id}` has no run record to resume; start it instead."
            ));
        }
        // A live external driver (the CLI or another window) holds the run
        // lock; refuse before resetting a slot or spawning a worker that
        // would only fail on `RunLock::acquire` after returning Ok here.
        let repo = warp_flow_core::worktree::Repo::open(&issue)
            .ok()
            .map(|repo| repo.root);
        if let Some(owner) = warp_flow_core::lock::run_driver(repo.as_deref(), &issue) {
            return Err(format!(
                "Another warp-flow process is already driving `{id}` ({owner})."
            ));
        }
        let mut runs = lock(&self.runs);
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("Warp Flow is shutting down; no new run can start.".to_owned());
        }
        if let Some(active) = runs.values().find(|slot| {
            let phase = slot.shared.phase();
            (phase.is_driving() || phase == Phase::Finishing)
                && (slot.shared.repo() == repo_root || slot.shared.issue.starts_with(&repo_root))
        }) {
            let driving = active.shared.id();
            return Err(format!(
                "{} is already driving `{driving}`; one run per repository at a time.",
                repo_root.display()
            ));
        }
        // A fresh start rewrites `run.md` from row one. Doing that over an
        // existing record would erase its attempts, its questions and the
        // repairs a person is reading; the record says which verb applies.
        if mode == DriveMode::Fresh && issue.join("run.md").is_file() {
            return Err(format!(
                "`{id}` already has a run record; resume it instead of starting over."
            ));
        }

        let state = match (mode, runs.get(&issue)) {
            (DriveMode::Resume(_), Some(slot)) if !slot.shared.phase().is_driving() => {
                slot.shared.restart();
                Arc::clone(&slot.shared)
            }
            _ => Arc::new(RunState::new(&issue, &repo_root, &id)),
        };

        // A request that arrives before the worker exists is the worker's
        // first reading: an abandon asked for on a waiting run must not be
        // cleared by `restart`, and must be in place before the engine starts.
        if let Some(signal) = initial {
            state.control.request(signal);
        }

        let context_issue = issue.clone();
        // The engine resolves the selection on the worker thread; own the id
        // so the thread closure does not borrow the caller's `&str`.
        let selection = flow.map(str::to_owned);
        let factory = Arc::clone(&self.factory);
        let worker = Arc::clone(&state);
        let name = format!("warp-flow-run-{}", worker.id());
        let handle = thread::Builder::new()
            .name(name)
            .spawn(move || {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Preparation is the worker's first job: it reads the issue
                    // and its workflow and pins the graph the run will use. The
                    // dirty-tree rule is not repeated here on purpose — the engine
                    // owns it in `Runner::build`, so a driver that forgets it
                    // cannot start a run the merge queue would refuse later. Every
                    // refusal is the run's error and a failed phase, which the
                    // window already draws.
                    let prepared = match prepare_with_flow(&context_issue, selection.as_deref()) {
                        Ok(prepared) => prepared,
                        Err(error) => {
                            fail_run(&worker, error.to_string());
                            return;
                        }
                    };
                    if let Err(error) = prepared.pin_workflow() {
                        fail_run(&worker, error.to_string());
                        return;
                    }
                    worker.set_repo(&prepared.repo.root);
                    worker.set_title(&prepared.title);
                    let context = DriverContext {
                        issue: prepared.issue.clone(),
                        prepared: Arc::new(prepared),
                        mode,
                        control: worker.control.clone(),
                        log: worker.log.clone(),
                    };
                    let outcome = match factory(context) {
                        Ok(mut driver) => {
                            // The factory is what connects to the door, so the run
                            // is still `starting` until the engine is built.
                            worker.set_phase(Phase::Running);
                            driver.run()
                        }
                        Err(error) => Err(error),
                    };
                    match outcome {
                        Ok(status @ RunStatus::Running) => {
                            worker.set_status(Some(status));
                            worker.set_error(Some(
                                "the engine returned while the run was still running".to_owned(),
                            ));
                            worker.set_phase(Phase::Failed);
                        }
                        Ok(status) => {
                            worker.set_status(Some(status));
                            worker.set_phase(Phase::from_status(status));
                        }
                        Err(error) => {
                            worker.set_error(Some(error.to_string()));
                            worker.set_phase(Phase::Failed);
                        }
                    }
                    worker.finish();
                }));
                if let Err(payload) = run {
                    record_worker_panic(&worker, payload);
                }
            })
            .map_err(|error| format!("could not start a worker for `{id}`: {error}"))?;

        runs.insert(
            issue,
            Arc::new(RunSlot {
                shared: Arc::clone(&state),
                join: Mutex::new(Some(handle)),
            }),
        );
        Ok(())
    }
}

/// One review verb the host dispatches on a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReviewAction {
    /// Request changes for one task, with the person's non-empty note.
    RequestChanges { task: u32, note: String },
    /// Restart one task's code lane with a fresh attempt window.
    RestartFromCode { task: u32 },
    /// Discard one task's work back to its base and pause at code.
    RestoreLastGood { task: u32 },
    /// Approve the result an earlier `approve-result` `no` left on hold.
    ApproveHeldResult,
    /// Skip one task as wontfix with the person's required reason.
    SkipTask { task: u32, reason: String },
    /// Rerun the run from one step with a fresh attempt window.
    RerunFromStep { step: String },
}

impl ReviewAction {
    /// Invoke the engine's review action for this verb.
    fn apply(&self, issue: &Path) -> warp_flow_core::Result<ReviewActionDecision> {
        match self {
            Self::RequestChanges { task, note } => {
                match warp_flow_core::review::request_changes(issue, *task, note)? {
                    RequestChangesOutcome::Applied(applied) => Ok(ReviewActionDecision::Continue(
                        ReviewActionApplied::RequestChanges(applied),
                    )),
                    RequestChangesOutcome::Refused { reason } => {
                        Ok(ReviewActionDecision::Refused { reason })
                    }
                }
            }
            Self::RestartFromCode { task } => {
                match warp_flow_core::review::restart_from_code(issue, *task)? {
                    RestartFromCodeOutcome::Applied(applied) => Ok(ReviewActionDecision::Continue(
                        ReviewActionApplied::RestartFromCode(applied),
                    )),
                    RestartFromCodeOutcome::Refused { reason } => {
                        Ok(ReviewActionDecision::Refused { reason })
                    }
                }
            }
            Self::RestoreLastGood { task } => {
                match warp_flow_core::review::restore_last_good(issue, *task)? {
                    RestoreLastGoodOutcome::Applied(applied) => Ok(ReviewActionDecision::Paused(
                        ReviewActionApplied::RestoreLastGood(applied),
                    )),
                    RestoreLastGoodOutcome::Refused { reason } => {
                        Ok(ReviewActionDecision::Refused { reason })
                    }
                }
            }
            Self::ApproveHeldResult => {
                match warp_flow_core::review::approve_held_result(issue)? {
                    // An approval satisfies the result gate; the worker drives
                    // the continuation so cleanup follows summary ->
                    // approve-result -> cleanup.
                    ApproveHeldResultOutcome::Applied(applied) => {
                        Ok(ReviewActionDecision::Continue(
                            ReviewActionApplied::ApproveHeldResult(applied),
                        ))
                    }
                    ApproveHeldResultOutcome::Refused { reason } => {
                        Ok(ReviewActionDecision::Refused { reason })
                    }
                }
            }
            Self::SkipTask { task, reason } => {
                match warp_flow_core::review::skip_task(issue, *task, reason)? {
                    // A skip parks one task so the rest of the run continues,
                    // and a run with only skipped tasks remaining may finish.
                    SkipTaskOutcome::Applied(applied) => Ok(ReviewActionDecision::Continue(
                        ReviewActionApplied::SkipTask(applied),
                    )),
                    SkipTaskOutcome::Refused { reason } => {
                        Ok(ReviewActionDecision::Refused { reason })
                    }
                }
            }
            Self::RerunFromStep { step } => {
                match warp_flow_core::review::rerun_from_step(issue, step)? {
                    RerunFromStepOutcome::Applied(applied) => Ok(ReviewActionDecision::Continue(
                        ReviewActionApplied::RerunFromStep(applied),
                    )),
                    RerunFromStepOutcome::Refused { reason } => {
                        Ok(ReviewActionDecision::Refused { reason })
                    }
                }
            }
        }
    }
}

/// The engine's decision for one dispatched review verb.
enum ReviewActionDecision {
    /// The action applied and the run should be driven on.
    Continue(ReviewActionApplied),
    /// The action applied and left the run paused at code: no driver starts.
    Paused(ReviewActionApplied),
    /// The engine refused and wrote nothing.
    Refused { reason: String },
}

/// The applied payload of a review verb, one variant per action.
enum ReviewActionApplied {
    RequestChanges(RequestChangesApplied),
    RestartFromCode(RestartFromCodeApplied),
    RestoreLastGood(RestoreLastGoodApplied),
    ApproveHeldResult(ApproveHeldResultApplied),
    SkipTask(SkipTaskApplied),
    RerunFromStep(RerunFromStepApplied),
}

/// What the review worker reports to the caller before driving (or exiting).
enum ReviewWorkerReport {
    /// The action applied; the worker is about to drive (or is already
    /// driving) the continuation.
    Applied(ReviewActionApplied),
    /// The engine refused the action and touched nothing.
    Refused { reason: String },
    /// Preparation or the engine action failed; the worker recorded the
    /// failure in its run state.
    Failed(String),
}

/// The host worker behind a review action: prepare the run, apply the verb
/// through the engine, report the decision, then drive the continuation when
/// the action says work should continue. A panic never leaves the run
/// `Starting`/`Running` or drops the report sender without a reply.
fn review_worker(
    issue: PathBuf,
    action: ReviewAction,
    worker: Arc<RunState>,
    factory: Arc<DriverFactory>,
    report: mpsc::Sender<ReviewWorkerReport>,
) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        review_worker_run(&issue, &action, &worker, &factory, &report);
    }));
    if let Err(payload) = outcome {
        let message = format!("review worker panicked: {}", panic_message(payload));
        worker.set_error(Some(message.clone()));
        worker.set_phase(Phase::Failed);
        worker.finish();
        let _ = report.send(ReviewWorkerReport::Failed(message));
    }
}

fn review_worker_run(
    issue: &Path,
    action: &ReviewAction,
    worker: &Arc<RunState>,
    factory: &Arc<DriverFactory>,
    report: &mpsc::Sender<ReviewWorkerReport>,
) {
    let previous_phase = worker.phase();
    let prepared = match prepare(issue) {
        Ok(prepared) => prepared,
        Err(error) => {
            let message = error.to_string();
            fail_run(worker, message.clone());
            let _ = report.send(ReviewWorkerReport::Failed(message));
            return;
        }
    };
    let decision = match action.apply(&prepared.issue) {
        Ok(decision) => decision,
        Err(error) => {
            let message = error.to_string();
            // A failed precondition or lock/eligibility error leaves `run.md`
            // untouched; keep the in-memory run in its pre-action non-driving
            // phase too rather than publishing a failed drive that never ran.
            worker.set_phase(non_driving_phase(&worker.issue, previous_phase));
            let _ = report.send(ReviewWorkerReport::Failed(message));
            return;
        }
    };
    let applied = match decision {
        ReviewActionDecision::Refused { reason } => {
            let _ = report.send(ReviewWorkerReport::Refused { reason });
            return;
        }
        ReviewActionDecision::Continue(applied) => applied,
        ReviewActionDecision::Paused(applied) => {
            // The engine already recorded the run Paused at the task's code
            // step. Publish that state and return without a driver: Restore
            // last good starts no session; a later Resume is what reruns code.
            worker.set_repo(&prepared.repo.root);
            worker.set_title(&prepared.title);
            worker.restart();
            worker.set_status(Some(RunStatus::Paused));
            worker.set_phase(Phase::Paused);
            worker.finish();
            let _ = report.send(ReviewWorkerReport::Applied(applied));
            return;
        }
    };
    // The engine action already required the pinned workflow (it refuses
    // before writing when the copy is missing), so only the drive's own
    // preparation remains here.
    worker.set_repo(&prepared.repo.root);
    worker.set_title(&prepared.title);
    worker.restart();
    let _ = report.send(ReviewWorkerReport::Applied(applied));
    let context = DriverContext {
        issue: prepared.issue.clone(),
        prepared: Arc::new(prepared),
        mode: DriveMode::Resume(ResumeReason::Continue),
        control: worker.control.clone(),
        log: worker.log.clone(),
    };
    let outcome = match factory(context) {
        Ok(mut driver) => {
            worker.set_phase(Phase::Running);
            driver.run()
        }
        Err(error) => Err(error),
    };
    match outcome {
        Ok(status @ RunStatus::Running) => {
            worker.set_status(Some(status));
            worker.set_error(Some(
                "the engine returned while the run was still running".to_owned(),
            ));
            worker.set_phase(Phase::Failed);
        }
        Ok(status) => {
            worker.set_status(Some(status));
            worker.set_phase(Phase::from_status(status));
        }
        Err(error) => {
            worker.set_error(Some(error.to_string()));
            worker.set_phase(Phase::Failed);
        }
    }
    worker.finish();
}

/// Restore a non-driving phase when a precondition failed before any engine
/// drive started. A fresh `RunState` starts as `Starting` (`is_driving`), so
/// read `run.md` for its real phase instead of leaving it `Starting`.
fn non_driving_phase(issue: &Path, fallback: Phase) -> Phase {
    if !fallback.is_driving() {
        return fallback;
    }
    let status = Document::read(issue.join("run.md"))
        .ok()
        .and_then(|document| {
            document
                .front
                .get("status")
                .map(str::trim)
                .map(str::to_owned)
        });
    match status.as_deref() {
        Some("paused") => Phase::Paused,
        Some("waiting") => Phase::Waiting,
        Some("blocked") => Phase::Blocked,
        Some("abandoned") | Some("wontfix") => Phase::Abandoned,
        Some("done") | Some("merged") => Phase::Done,
        _ => Phase::Failed,
    }
}

/// A readable message from a caught panic payload.
fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_owned()
    }
}

/// Record an unwinding run worker so `phase` never stays `Starting`/`Running`.
fn record_worker_panic(worker: &RunState, payload: Box<dyn std::any::Any + Send>) {
    fail_run(
        worker,
        format!(
            "the run worker stopped unexpectedly: {}",
            panic_message(payload)
        ),
    );
}

/// The sentence refusing a review action while another worker drives the
/// repository, with the in-flight run and its phase named.
fn driving_refusal(runs: &BTreeMap<PathBuf, Arc<RunSlot>>, issue: &Path) -> Option<String> {
    let repo_root = enclosing_repo(issue);
    let active = runs.values().find(|slot| {
        slot.shared.phase().is_driving()
            && (slot.shared.repo() == repo_root || slot.shared.issue.starts_with(&repo_root))
    })?;
    Some(format!(
        "`{}` is already driving `{}` ({}); one run per repository at a time — wait for it to \
         stop before taking a review action.",
        repo_root.display(),
        active.shared.id(),
        active.shared.phase()
    ))
}

/// Put the action worker's join handle in the host map, creating the slot when
/// this issue had no run before.
fn install_worker(
    runs: &mut BTreeMap<PathBuf, Arc<RunSlot>>,
    issue: PathBuf,
    shared: Arc<RunState>,
    join: Option<JoinHandle<()>>,
) {
    match runs.get(&issue) {
        Some(slot) => *lock(&slot.join) = join,
        None => {
            runs.insert(
                issue,
                Arc::new(RunSlot {
                    shared,
                    join: Mutex::new(join),
                }),
            );
        }
    }
}

/// The issue folder's name, for messages and the window title.
fn issue_id(issue: &Path) -> String {
    issue
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| issue.display().to_string())
}

/// Resolve a caller's `question` spelling to the one file under `issue` it may
/// name, or refuse it.
///
/// This is the **only** resolver: the door's `question` parameter and the run
/// screen's card both come through here, and both write with
/// [`answer_question`] afterwards. It is deliberately strict, because the answer
/// path rewrites the file it is handed as YAML front matter:
///
/// - the issue folder is canonicalized first, so a symlinked checkout still
///   compares as one folder;
/// - the candidate is joined to the issue folder when relative (`questions/01.md`
///   and a bare `01.md` — which lives in `questions/` — both work), and then
///   canonicalized, so `..`, a symlink and an odd spelling all resolve before
///   containment is judged. `Path::starts_with` is a *component* comparison
///   and would accept `/repo/.scratch/demo/../../../../home/user/.profile`;
/// - the canonical result must be **inside** the canonical issue folder's
///   `questions/` folder, must be a regular file, and must be named `*.md`.
///   The answer path rewrites the target's front matter, so a document beside
///   `questions/` — `spec.md`, `run.md`, a task file — is never a question.
///
/// # Errors
///
/// Returns the sentence the door answers with when the path is outside the
/// folder, does not exist, is not a regular file, or is not a question file.
pub fn resolve_question(issue: &Path, question: &Path) -> std::result::Result<PathBuf, String> {
    let folder = issue.canonicalize().map_err(|error| {
        format!(
            "{} is not a readable issue folder: {error}",
            issue.display()
        )
    })?;
    let candidate = if question.is_absolute() {
        question.to_path_buf()
    } else if question.components().count() > 1 {
        folder.join(question)
    } else {
        folder.join("questions").join(question)
    };
    // Canonicalize *after* the join: `..` and a symlink are resolved here, so
    // the containment test below sees the file's real location.
    let resolved = candidate.canonicalize().map_err(|_| {
        format!(
            "{} is not a question in {}",
            candidate.display(),
            folder.display()
        )
    })?;
    let questions_dir = folder.join("questions");
    let questions_meta = std::fs::symlink_metadata(&questions_dir).map_err(|_| {
        format!(
            "{} is not a question in {}",
            candidate.display(),
            folder.display()
        )
    })?;
    // A real `questions/` directory, not a symlink to the issue folder or one
    // of its neighbours: canonicalizing a symlink would make `spec.md` and
    // `run.md` "inside questions" and let an answer rewrite them.
    if !questions_meta.file_type().is_dir() || questions_meta.file_type().is_symlink() {
        return Err(format!(
            "{} is not a question in {}",
            candidate.display(),
            folder.display()
        ));
    }
    let questions = questions_dir.canonicalize().map_err(|_| {
        format!(
            "{} is not a question in {}",
            candidate.display(),
            folder.display()
        )
    })?;
    // `Path::starts_with` compares components, so this is now a real
    // containment test: the resolved path came from canonicalization, and its
    // components no longer carry `..`. The question must also live under the
    // issue folder's `questions/`, not beside it: answering rewrites the
    // target's front matter, and `spec.md` or `run.md` is not a question.
    if !resolved.starts_with(&folder)
        || resolved == folder
        || !resolved.starts_with(&questions)
        || resolved == questions
    {
        return Err(format!(
            "{} is not a question in {}",
            candidate.display(),
            folder.display()
        ));
    }
    let metadata = std::fs::metadata(&resolved).map_err(|error| {
        format!(
            "{} is not a question in {}: {error}",
            candidate.display(),
            folder.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "{} is not a question file; a question is a regular .md file",
            resolved.display()
        ));
    }
    if resolved
        .extension()
        .and_then(|extension| extension.to_str())
        != Some("md")
    {
        return Err(format!(
            "{} is not a question file; a question is a regular .md file",
            resolved.display()
        ));
    }
    Ok(resolved)
}

/// Write an answer into an open question file: `answer:` set, `state:
/// answered`, through core's atomic document write.
///
/// A question whose `state` is present and is not `open` (`answered`,
/// `consumed`, …) is refused without touching the file: rewriting a consumed
/// gate answer would break the engine's once-only contract. A file with no
/// `state` key at all is accepted for legacy hand-written question files.
/// Answers are capped at [`warp_flow_core::graph::MAX_TEXT_ANSWER_CHARS`]
/// characters so no caller writes text the engine would then refuse.
pub fn answer_question(question: &Path, answer: &str) -> std::result::Result<(), String> {
    let max_chars = warp_flow_core::graph::MAX_TEXT_ANSWER_CHARS;
    if answer.chars().count() > max_chars {
        return Err(format!(
            "Answer is too long ({} characters; at most {max_chars} are allowed).",
            answer.chars().count()
        ));
    }
    let mut document = Document::read(question).map_err(|error| error.to_string())?;
    if let Some(state) = document.front.get("state")
        && state.trim() != "open"
    {
        return Err(format!(
            "This question is not open (state: `{}`); its recorded answer cannot be overwritten.",
            state.trim()
        ));
    }
    document.front.set("answer", answer);
    document.front.set("state", "answered");
    document
        .write_atomic(question)
        .map_err(|error| error.to_string())
}

/// One run's worker state; the snapshot reads it and the worker writes it.
struct RunState {
    issue: PathBuf,
    /// The checkout the worker's `prepare` confirmed. A `Mutex` because the
    /// provisional value comes from a file check before the worker reads the
    /// repository, and the snapshot may be read in between.
    repo: Mutex<PathBuf>,
    /// The issue's own title, from `spec.md`; the folder's name until the
    /// worker has prepared it.
    title: Mutex<String>,
    phase: Mutex<Phase>,
    status: Mutex<Option<RunStatus>>,
    error: Mutex<Option<String>>,
    started: SystemTime,
    finished: Mutex<Option<SystemTime>>,
    log: LogRing,
    control: SharedControl,
}

impl RunState {
    fn new(issue: &Path, repo: &Path, title: &str) -> Self {
        Self {
            issue: issue.to_path_buf(),
            repo: Mutex::new(repo.to_path_buf()),
            title: Mutex::new(title.to_owned()),
            phase: Mutex::new(Phase::Starting),
            status: Mutex::new(None),
            error: Mutex::new(None),
            started: SystemTime::now(),
            finished: Mutex::new(None),
            log: LogRing::new(LOG_CAPACITY),
            control: SharedControl::new(),
        }
    }

    /// The issue folder's name, for messages and the window title.
    fn id(&self) -> String {
        self.issue
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.issue.display().to_string())
    }

    fn repo(&self) -> PathBuf {
        lock(&self.repo).clone()
    }

    fn set_repo(&self, repo: &Path) {
        *lock(&self.repo) = repo.to_path_buf();
    }

    fn title(&self) -> String {
        lock(&self.title).clone()
    }

    fn set_title(&self, title: &str) {
        *lock(&self.title) = title.to_owned();
    }

    fn phase(&self) -> Phase {
        *lock(&self.phase)
    }

    fn set_phase(&self, phase: Phase) {
        *lock(&self.phase) = phase;
    }

    fn set_status(&self, status: Option<RunStatus>) {
        *lock(&self.status) = status;
    }

    fn set_error(&self, error: Option<String>) {
        *lock(&self.error) = error;
    }

    /// The worker stopped: record when, unless a previous resume already did.
    fn finish(&self) {
        *lock(&self.finished) = Some(SystemTime::now());
    }

    /// Prepare this run for another worker, keeping its log and start time.
    fn restart(&self) {
        self.control.clear();
        self.set_status(None);
        self.set_error(None);
        *lock(&self.finished) = None;
        self.set_phase(Phase::Starting);
    }

    /// Ask a driving worker to pause, moving the request and the phase under
    /// one lock so a worker that finishes first is not left saying `Pausing`.
    fn request_pause(&self) -> std::result::Result<(), String> {
        let mut phase = lock(&self.phase);
        match *phase {
            Phase::Starting | Phase::Running => {
                self.control.request(Signal::Pause);
                *phase = Phase::Pausing;
                Ok(())
            }
            // Already on its way: pressing pause twice is not an error.
            Phase::Pausing | Phase::Paused => Ok(()),
            Phase::Waiting => {
                // No worker is running to read a control signal: write
                // `status: paused` into `run.md` so the durable record and the
                // board's 2 s scan agree with the host's `Paused` phase. Keep
                // the control value clear — a pending Pause here used to be
                // either wiped by Resume's `restart()` or, if re-applied,
                // pause the resumed run again at its first boundary instead of
                // letting Resume continue it.
                let path = self.issue.join("run.md");
                let mut document = Document::read(&path).map_err(|error| {
                    format!("could not read run.md to record the pause: {error}")
                })?;
                if is_closed_record(&document) {
                    return Err(
                        "This run's record is already closed; there is nothing to pause."
                            .to_owned(),
                    );
                }
                document.front.set("status", "paused");
                document
                    .write_atomic(&path)
                    .map_err(|error| format!("could not write the pause to run.md: {error}"))?;
                self.control.clear();
                *phase = Phase::Paused;
                self.set_status(Some(RunStatus::Paused));
                Ok(())
            }
            Phase::Finishing | Phase::Done | Phase::Blocked | Phase::Abandoned | Phase::Failed => {
                Err("This run is not being driven; there is nothing to pause.".to_owned())
            }
        }
    }

    /// Ask a driving worker to abandon, with the same one-lock phase check.
    fn request_abandon(&self) -> std::result::Result<(), String> {
        let phase = lock(&self.phase);
        if !phase.is_driving() {
            return Err("This run is not being driven; there is nothing to abandon.".to_owned());
        }
        self.control.request(Signal::Abandon);
        Ok(())
    }

    fn snapshot(&self) -> RunSnapshot {
        RunSnapshot {
            issue: self.issue.clone(),
            repo: self.repo(),
            title: self.title(),
            phase: self.phase(),
            status: lock(&self.status).map(crate::store::RunState::from),
            started: timestamp(self.started),
            finished: lock(&self.finished).map(timestamp),
            error: lock(&self.error).clone(),
            log: self.log.tail(LOG_TAIL),
        }
    }
}

/// The map's value: the shared run state plus the worker's join handle.
struct RunSlot {
    shared: Arc<RunState>,
    join: Mutex<Option<JoinHandle<()>>>,
}

/// The status of a closed `run.md` record: one of the closed words and owing
/// no record commit (ADR-0032).
fn closed_record_status(issue: &Path) -> Option<String> {
    let document = Document::read(issue.join("run.md")).ok()?;
    if !is_closed_record(&document) {
        return None;
    }
    document.front.get("status").map(str::to_owned)
}

/// A path with its symlinks resolved when possible, so two ways of naming the
/// same issue folder share one map key and one comparison.
fn canonical_issue(issue: &Path) -> PathBuf {
    issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf())
}

/// The checkout an issue folder belongs to, by the `.git` every checkout has.
///
/// The worker's `prepare` confirms it; this copy exists so the checks in
/// [`Host::begin`] can name the repository before a worker exists. A folder
/// that is not inside a checkout falls back to its parent, which is the best
/// identity the host can offer and enough for the one-run-per-repo check.
fn enclosing_repo(issue: &Path) -> PathBuf {
    issue
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
        .or_else(|| issue.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| issue.to_path_buf())
}

/// Stop a run whose preparation or driver could not start.
///
/// The window already draws a failed phase's error, so a refusal that used to
/// be a `start` return value is visible there instead.
fn fail_run(worker: &RunState, error: String) {
    worker.set_error(Some(error));
    worker.set_phase(Phase::Failed);
    worker.finish();
}

/// Lock a mutex, treating a poisoned lock as a plain value: a panicked worker
/// must not take the window down with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_question_name_is_the_one_in_questions() {
        // Both legitimate forms the task requires: `questions/01.md` and a
        // bare `01.md`, which lives in `questions/`. The door probe covers the
        // folder-relative one end to end; this pins the bare name to the same
        // file the run screen's card carries.
        let dir =
            std::env::temp_dir().join(format!("warp-flow-host-question-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("questions")).expect("questions folder");
        let question = dir.join("questions/01.md");
        std::fs::write(&question, "---\nstate: open\n---\n\n# Question 01\n")
            .expect("question file");

        let resolved = resolve_question(&dir, Path::new("01.md")).expect("a bare name resolves");
        assert_eq!(
            resolved,
            question.canonicalize().expect("canonical question")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_question_must_live_under_questions() {
        let dir = std::env::temp_dir().join(format!(
            "warp-flow-host-question-shape-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("questions")).expect("questions folder");
        std::fs::write(dir.join("spec.md"), "# Spec\n").expect("spec");
        std::fs::write(dir.join("run.md"), "---\nstatus: running\n---\n# Run\n").expect("run.md");

        for spelling in [
            PathBuf::from("../spec.md"),
            PathBuf::from("../run.md"),
            dir.join("spec.md"),
        ] {
            let error = resolve_question(&dir, &spelling)
                .expect_err("a document outside questions/ is not a question");
            assert!(error.contains("is not a question in"), "{error}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_questions_folder_cannot_reach_documents_beside_it() {
        let dir = std::env::temp_dir().join(format!(
            "warp-flow-host-question-symlink-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("issue folder");
        std::fs::write(dir.join("spec.md"), "# Spec\n").expect("spec");
        std::os::unix::fs::symlink(".", dir.join("questions"))
            .expect("questions points at the issue folder");

        let error = resolve_question(&dir, Path::new("spec.md"))
            .expect_err("a symlinked questions folder is not a question directory");
        assert!(error.contains("is not a question in"), "{error}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_ring_keeps_the_newest_lines_in_order() {
        let ring = LogRing::new(3);
        for line in ["one", "two", "three", "four"] {
            ring.push(line);
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.lines(), ["two", "three", "four"]);
        assert_eq!(ring.tail(2), ["three", "four"]);
        assert_eq!(ring.tail(9), ["two", "three", "four"]);
    }

    #[test]
    fn a_snapshot_names_every_run_and_its_schema() {
        let snapshot = HostSnapshot::default();
        assert_eq!(snapshot.schema_version, SCHEMA_VERSION);
        assert!(snapshot.runs.is_empty());
        assert_eq!(snapshot.driving_label(), None);
    }

    /// One run, as the snapshot holds it: the fields the label reads.
    fn driving_run(issue: &str, phase: Phase) -> RunSnapshot {
        RunSnapshot {
            issue: PathBuf::from(format!("/repos/demo/.scratch/{issue}")),
            repo: PathBuf::from("/repos/demo"),
            title: issue.to_owned(),
            phase,
            status: None,
            started: String::new(),
            finished: None,
            error: None,
            log: Vec::new(),
        }
    }

    #[test]
    fn one_driving_run_is_named_and_several_are_counted_with_the_word() {
        // The design's activity phrase is a count or a name plus a word; a
        // bare "Driving 2" reads as an unfinished sentence in the title bar
        // and in the OS title.
        let mut snapshot = HostSnapshot::default();
        snapshot.runs.push(driving_run("001-demo", Phase::Running));
        assert_eq!(
            snapshot.driving_label().as_deref(),
            Some("Driving 001-demo")
        );

        snapshot
            .runs
            .push(driving_run("002-other", Phase::Starting));
        assert_eq!(snapshot.driving_label().as_deref(), Some("Driving 2 runs"));

        snapshot.runs.push(driving_run("003-third", Phase::Pausing));
        assert_eq!(snapshot.driving_label().as_deref(), Some("Driving 3 runs"));

        // A finished run is not driving, so it is not counted.
        snapshot.runs.push(driving_run("004-done", Phase::Done));
        assert_eq!(snapshot.driving_label().as_deref(), Some("Driving 3 runs"));
    }

    #[test]
    fn active_for_matches_the_resolved_root_not_a_nested_repository() {
        let mut snapshot = HostSnapshot::default();
        snapshot.runs.push(driving_run("001-demo", Phase::Running));

        assert!(
            snapshot.active_for(Path::new("/repos/demo")).is_some(),
            "the run's own root is active"
        );
        assert!(
            snapshot
                .active_for(Path::new("/repos/demo/inner"))
                .is_none(),
            "a configured checkout nested inside the running repository is separate"
        );
    }

    #[test]
    fn driving_in_repo_names_the_run_that_holds_the_repositories_lock() {
        let mut snapshot = HostSnapshot::default();
        snapshot.runs.push(driving_run("001-demo", Phase::Running));
        // `driving_in_repo` follows the rule `Host::begin` refuses with:
        // a matching resolved root or an issue folder under that root.
        let active = snapshot
            .driving_in_repo(Path::new("/repos/demo"))
            .expect("the running run holds the repository");
        assert_eq!(active.issue, PathBuf::from("/repos/demo/.scratch/001-demo"));
        assert!(
            snapshot
                .driving_in_repo(Path::new("/repos/other"))
                .is_none(),
            "another repository is not blocked by this run"
        );
        // A finished run names nothing: the lock it held is released.
        let mut finished = HostSnapshot::default();
        finished.runs.push(driving_run("001-demo", Phase::Done));
        assert!(finished.driving_in_repo(Path::new("/repos/demo")).is_none());
    }

    #[test]
    fn every_phase_has_a_stable_word() {
        let words: Vec<&str> = [
            Phase::Starting,
            Phase::Running,
            Phase::Pausing,
            Phase::Paused,
            Phase::Waiting,
            Phase::Finishing,
            Phase::Done,
            Phase::Blocked,
            Phase::Abandoned,
            Phase::Failed,
        ]
        .iter()
        .map(|phase| phase.as_str())
        .collect();
        assert_eq!(
            words,
            [
                "starting",
                "running",
                "pausing",
                "paused",
                "waiting",
                "finishing",
                "done",
                "blocked",
                "abandoned",
                "failed"
            ]
        );
    }

    #[test]
    fn only_starting_running_and_pausing_are_driving() {
        assert!(Phase::Starting.is_driving());
        assert!(Phase::Running.is_driving());
        assert!(Phase::Pausing.is_driving());
        for phase in [
            Phase::Paused,
            Phase::Waiting,
            Phase::Finishing,
            Phase::Done,
            Phase::Blocked,
            Phase::Abandoned,
            Phase::Failed,
        ] {
            assert!(!phase.is_driving(), "{phase}");
        }
    }

    #[test]
    fn answer_question_refuses_non_open_and_overlong_answers() {
        let dir = std::env::temp_dir().join(format!(
            "warp-flow-host-answer-state-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let question = dir.join("01.md");

        for state in ["consumed", "answered"] {
            let original = format!("---\nstate: {state}\nanswer: no\n---\n\n# Gate\n");
            std::fs::write(&question, &original).expect("question");
            let error = answer_question(&question, "yes").expect_err("non-open refused");
            assert!(error.contains(state), "{error}");
            assert_eq!(
                std::fs::read_to_string(&question).expect("read back"),
                original,
                "a refused answer never rewrites the file"
            );
        }

        std::fs::write(&question, "---\nkind: approve\n---\n\n# Legacy\n")
            .expect("legacy question");
        answer_question(&question, "yes").expect("a file without state is legacy-open");
        assert_eq!(
            Document::read(&question).expect("parse").front.get("state"),
            Some("answered")
        );

        std::fs::write(&question, "---\nkind: text\nstate: open\n---\n\n# Text\n")
            .expect("open question");
        let over = "é".repeat(warp_flow_core::graph::MAX_TEXT_ANSWER_CHARS + 1);
        let error = answer_question(&question, &over).expect_err("overlong refused");
        assert!(error.contains("4000"), "{error}");
        assert_eq!(
            Document::read(&question).expect("parse").front.get("state"),
            Some("open")
        );
        let exact = "é".repeat(warp_flow_core::graph::MAX_TEXT_ANSWER_CHARS);
        answer_question(&question, &exact).expect("exact char limit accepted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pausing_a_waiting_run_records_paused_without_a_stale_control_signal() {
        let dir = std::env::temp_dir().join(format!(
            "warp-flow-host-waiting-pause-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        std::fs::write(dir.join("run.md"), "---\nstatus: waiting\n---\n\n# Run\n").expect("run.md");
        let state = RunState::new(&dir, &dir, "title");
        state.set_phase(Phase::Waiting);

        state.request_pause().expect("pause a waiting run");
        assert_eq!(state.phase(), Phase::Paused);
        assert_eq!(state.control.pending(), Signal::Continue);
        assert_eq!(
            Document::read(dir.join("run.md"))
                .expect("parse")
                .front
                .get("status"),
            Some("paused")
        );

        // A later Resume calls `restart` and continues to its end rather than
        // consuming a leftover Pause at the first boundary.
        state.restart();
        assert_eq!(state.phase(), Phase::Starting);
        assert_eq!(state.control.pending(), Signal::Continue);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_caught_worker_panic_leaves_failed_phase_and_finished_time() {
        let dir = std::env::temp_dir().join(format!("warp-flow-host-panic-{}", std::process::id()));
        let worker = RunState::new(&dir, &dir, "title");
        worker.set_phase(Phase::Running);

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> () {
            panic!("factory exploded");
        }));
        if let Err(payload) = outcome {
            record_worker_panic(&worker, payload);
        }
        assert_eq!(worker.phase(), Phase::Failed);
        assert!(!worker.phase().is_driving());
        assert!(lock(&worker.finished).is_some());
        assert!(
            lock(&worker.error)
                .as_deref()
                .is_some_and(|error| error.contains("factory exploded"))
        );

        assert_eq!(panic_message(Box::new("borrowed".to_owned())), "borrowed");
        assert_eq!(panic_message(Box::new(42usize)), "unknown panic");
    }
}
