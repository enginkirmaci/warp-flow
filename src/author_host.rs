//! The app's flow-authoring host: a background worker behind one explicit
//! **Generate with Warp Agent** action.
//!
//! The UI owns the description, the optional example and the composer state;
//! this host owns everything a draft needs off the UI thread:
//!
//! 1. resolve the target's git repository root and refuse a non-git folder
//!    (there is no unisolated authoring);
//! 2. fingerprint the target working tree, discover its `.flow/` flows with
//!    `flow-store`, and create a private temporary checkout seeded from the
//!    repository's tracked current files plus its current `.flow/`, outside
//!    the target tree;
//! 3. run one drafting session over the core [`warp_flow_core::author`]
//!    contract in that checkout, through [`DoorClient::ensure_started`] on
//!    this explicit path only (the shared headless companion helper; no GUI);
//! 4. remove the checkout, re-fingerprint the target and publish either the
//!    validated [`Draft`] or a typed/clear failure to the snapshot.
//!
//! One active draft per repository is kept by canonical target path. A second
//! [`AuthorHost::start`] for the same repository returns
//! [`AuthorStartError::Busy`] until the first finishes or its cancel clears
//! the worker. [`AuthorHost::cancel`] flips the shared [`DraftCancel`] the
//! core session polls; the worker interrupts the session, cleans up and
//! discards a result that arrives after the cancel. [`AuthorHost::shutdown`]
//! (called by the app's quit guard) cancels every worker and joins them.
//!
//! The target working tree and `.flow/` are hashed before and after every
//! exit path. A target that changed during drafting (including from a session
//! that ignored its working directory) fails the draft with
//! `the target repository ... changed`; a validated draft is never returned
//! over a changed target. This is a verification of the isolation expectation,
//! not an OS sandbox (ADR-0026, ADR-0029).
//!
//! # Injectable API for the UI and its tests
//!
//! The composer (Task 14) talks only to the [`Authoring`] trait:
//!
//! ```ignore
//! let host: Arc<dyn Authoring> = Arc::new(AuthorHost::new());
//! host.start(AuthorRequest::new(repo_root, description).with_example(example))?;
//! // poll host.snapshot(&repo_root) on the UI timer; phase moves
//! // Preparing -> Generating -> Done | Failed | Cancelled
//! if let Some(draft) = host.snapshot(&repo_root).and_then(|s| s.draft) {
//!     // show the validated draft; Add flow is flow-store's create_flow
//! }
//! host.cancel(&repo_root)?;
//! ```
//!
//! A UI probe swaps in a fake host by implementing [`Authoring`] over its own
//! scripted snapshots; it never needs a door, a door connection or the
//! companion. [`AuthorHost::with_runner`] is the lower-level seam used by this
//! module's probes: the workspace preparation, lifecycle and target
//! verification stay real while the drafting session itself is a closure. The
//! real runner is the only code here that calls [`DoorClient::ensure_started`].
//!
//! [`DoorClient::ensure_started`]: warp_flow_core::door::DoorClient::ensure_started

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use warp_flow_core::author::{
    self, Draft, DraftCancel, DraftError, DraftRequest, ExampleFlow, FlowContext,
};
use warp_flow_core::door::{DoorClient, DoorTimeouts, read_catalog};
use warp_flow_core::flows::FlowSet;
use warp_flow_core::run::timestamp;
use warp_flow_core::worktree::Repo;

/// How long [`AuthorHost::shutdown`] waits for every worker to stop.
///
/// A worker blocked in the shared companion ensure can take up to the
/// platform's 15-second start deadline before it observes the cancel and
/// removes its checkout; the default budget leaves room for that rather than
/// detaching a worker with its temporary checkout still on disk.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(20);

/// The prefix of every temporary draft checkout this host creates.
const WORKSPACE_PREFIX: &str = "warp-flow-draft";

/// How often the quit wait looks at a worker's join handle.
const JOIN_POLL: Duration = Duration::from_millis(10);

/// The outcome message for a cancel that arrived before the session started.
const CANCELLED_EARLY: &str = "draft generation was cancelled before the session started";

/// A counter for unique temporary folders and worker names in this process.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(0);

/// One draft's phase, from the app's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorPhase {
    /// The worker is resolving the repository and preparing the isolated
    /// checkout; no session exists yet.
    Preparing,
    /// The isolated checkout exists and the drafting session is running.
    Generating,
    /// A cancel was requested; the session is being interrupted and the
    /// checkout removed.
    Cancelling,
    /// A validated draft is ready in the snapshot.
    Done,
    /// The draft failed; the snapshot's `error` says why.
    Failed,
    /// The person cancelled; no draft was kept.
    Cancelled,
}

impl AuthorPhase {
    /// The lowercase word the UI and tests read.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Generating => "generating",
            Self::Cancelling => "cancelling",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether a worker is still active for this draft; a second start is
    /// busy until this is false.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Preparing | Self::Generating | Self::Cancelling)
    }
}

impl fmt::Display for AuthorPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the composer (Task 14) asks the host to generate.
///
/// The host fills in the target's existing flows, the door's catalog and the
/// isolated workspace itself; the UI never supplies a workspace or touches the
/// door. `description` must be non-empty and `target` is the repository root
/// the person is looking at.
#[derive(Debug, Clone)]
pub struct AuthorRequest {
    /// The target repository root. It is read-only context for the prompt and
    /// is never the session's working directory.
    pub target: PathBuf,
    /// What the person wants the flow to do.
    pub description: String,
    /// The existing flow the person chose as the example, when any.
    pub example: Option<ExampleFlow>,
    /// The caps for the drafting session's asynchronous halves.
    pub timeouts: DoorTimeouts,
}

impl AuthorRequest {
    /// A request for `target` with `description` and the default session caps.
    pub fn new(target: impl Into<PathBuf>, description: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            description: description.into(),
            example: None,
            timeouts: DoorTimeouts::default(),
        }
    }

    /// Attach the selected example workflow.
    pub fn with_example(mut self, example: ExampleFlow) -> Self {
        self.example = Some(example);
        self
    }

    /// Use shorter (or longer) session caps; probes shrink them.
    pub fn with_timeouts(mut self, timeouts: DoorTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// One repository's draft as the UI observes it, in memory only.
///
/// The snapshot never reads the filesystem: poll it like the run host. A
/// terminal phase (`Done`, `Failed`, `Cancelled`) is set only after the
/// workspace is removed and the target fingerprint has been checked, so a
/// finished snapshot carries the final cleanup warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorSnapshot {
    /// The canonical target repository root this draft belongs to.
    pub repo: PathBuf,
    /// Where the worker is now.
    pub phase: AuthorPhase,
    /// The temporary checkout this draft used, while active and after it
    /// finishes (for diagnostics and cleanup assertions). It is removed
    /// before a terminal phase is published unless cleanup failed.
    pub workspace: Option<PathBuf>,
    /// The selected example's `repo / flow` label, while generating and on a
    /// finished draft. Transient metadata only.
    pub based_on: Option<String>,
    /// The validated draft after `Done`; never present after a failure or a
    /// cancel, even when a late result arrived.
    pub draft: Option<Draft>,
    /// Why the draft failed or was cancelled, with any teardown notes. It is
    /// `None` while preparing/generating and after a clean `Done`.
    pub error: Option<String>,
    /// Teardown and workspace-cleanup notes that did not stop the draft from
    /// succeeding (on `Done`) or that must be shown beside a failed/cancelled
    /// outcome. Empty on a clean finish.
    pub cleanup_warnings: Vec<String>,
    /// When the worker started, RFC 3339 UTC.
    pub started: String,
    /// When the worker reached a terminal phase, RFC 3339 UTC.
    pub finished: Option<String>,
}

impl AuthorSnapshot {
    /// Whether a worker is still active for this draft.
    pub fn is_active(&self) -> bool {
        self.phase.is_active()
    }
}

/// Why [`AuthorHost::start`] refused to begin a draft at all.
///
/// A refusal that needs the repository or the worker (a non-git folder, a
/// failed session, a changed target) is published as a `Failed` snapshot
/// instead, because it runs off the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorStartError {
    /// The description was blank; nothing was spawned.
    EmptyDescription,
    /// The target path is missing, unreadable or not a folder; nothing was
    /// spawned.
    InvalidRepository {
        /// The refused target path.
        path: PathBuf,
        /// What was wrong with it.
        reason: String,
    },
    /// Another draft for this repository is still active.
    Busy {
        /// The canonical repository root.
        repo: PathBuf,
        /// The phase of the active draft.
        phase: AuthorPhase,
    },
    /// The worker thread could not be started.
    Worker {
        /// The canonical repository root.
        repo: PathBuf,
        /// The operating system's reason.
        reason: String,
    },
}

impl fmt::Display for AuthorStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyDescription => f.write_str(
                "a flow description is required; write what the flow should do before \
                 generating with Warp Agent",
            ),
            Self::InvalidRepository { path, reason } => {
                write!(
                    f,
                    "`{}` cannot be used as the authoring target: {reason}",
                    path.display()
                )
            }
            Self::Busy { repo, phase } => write!(
                f,
                "`{}` already has a draft being generated ({phase}); wait for it to finish or \
                 cancel it before generating another",
                repo.display()
            ),
            Self::Worker { repo, reason } => write!(
                f,
                "could not start the authoring worker for `{}`: {reason}",
                repo.display()
            ),
        }
    }
}

impl std::error::Error for AuthorStartError {}

/// Everything the worker prepared before the drafting session: the target
/// root, the discovered flow context, the isolated checkout and the selected
/// example. The real runner turns this into a core `DraftRequest`; a test
/// runner receives it directly.
#[derive(Debug, Clone)]
pub struct AuthorSessionInput {
    /// The canonical target repository root (read-only context).
    pub target: PathBuf,
    /// What the person wants the flow to do.
    pub description: String,
    /// The selected example workflow, when one was chosen.
    pub example: Option<ExampleFlow>,
    /// The target's existing flows as `flow-store` discovered them.
    pub existing: FlowContext,
    /// The isolated temporary checkout the session must work in.
    pub workspace: PathBuf,
    /// The session's asynchronous caps.
    pub timeouts: DoorTimeouts,
}

/// The blocking drafting seam. It runs on the worker thread with the isolated
/// workspace already prepared; the real one ([`AuthorHost::new`]) is the only
/// implementation that ensures the headless runtime.
pub type DraftRunner =
    dyn Fn(AuthorSessionInput, &DraftCancel) -> Result<Draft, DraftError> + Send + Sync;

/// What the composer and its probes call. A UI probe implements this trait to
/// script progress, drafts and errors without a door, a companion or a model.
pub trait Authoring: Send + Sync {
    /// Begin a draft for `request` on a worker; see [`AuthorHost::start`].
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError>;
    /// Ask the active draft for `repo` to cancel; see [`AuthorHost::cancel`].
    fn cancel(&self, repo: &Path) -> Result<(), String>;
    /// The draft for `repo`, if this host has one; see [`AuthorHost::snapshot`].
    fn snapshot(&self, repo: &Path) -> Option<AuthorSnapshot>;
    /// Every draft this host knows, ordered by repository; see
    /// [`AuthorHost::snapshots`].
    fn snapshots(&self) -> Vec<AuthorSnapshot>;
    /// Cancel every active draft and join its worker; see
    /// [`AuthorHost::shutdown`].
    fn shutdown(&self);
}

/// The app's authoring host: one worker per repository, at most one active
/// draft per repository, in memory only.
pub struct AuthorHost {
    runner: Arc<DraftRunner>,
    slots: Mutex<BTreeMap<PathBuf, Arc<AuthorSlot>>>,
}

impl Default for AuthorHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthorHost {
    /// A host whose explicit **Generate** path ensures warp-agent headlessly
    /// through [`DoorClient::ensure_started`] and runs the core session.
    ///
    /// Creating the host starts nothing; only [`AuthorHost::start`] reaches
    /// the runner, and the UI never calls the door itself.
    pub fn new() -> Self {
        Self::with_runner(real_draft)
    }

    /// A host whose drafting session is `runner` instead of the real door.
    ///
    /// The workspace preparation, cancellation, target verification and
    /// cleanup stay real; a probe uses this to hold a session open, return a
    /// scripted draft/error, or simulate a result that arrives after cancel.
    pub fn with_runner<F>(runner: F) -> Self
    where
        F: Fn(AuthorSessionInput, &DraftCancel) -> Result<Draft, DraftError>
            + Send
            + Sync
            + 'static,
    {
        Self {
            runner: Arc::new(runner),
            slots: Mutex::new(BTreeMap::new()),
        }
    }

    /// Begin generating a draft for `request` on a worker thread.
    ///
    /// Nothing starts until this explicit call. The target is canonicalized
    /// and must be an existing folder; resolving the git root, discovering
    /// flows, creating the isolated checkout and every session step happen on
    /// the worker. A second call for a repository whose draft is still active
    /// returns [`AuthorStartError::Busy`]. A finished draft for the same
    /// repository is replaced by the new one.
    pub fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        let AuthorRequest {
            target,
            description,
            example,
            timeouts,
        } = request;
        if description.trim().is_empty() {
            return Err(AuthorStartError::EmptyDescription);
        }
        let repo = target
            .canonicalize()
            .map_err(|error| AuthorStartError::InvalidRepository {
                path: target.clone(),
                reason: format!("it does not exist or cannot be resolved: {error}"),
            })?;
        let metadata =
            fs::metadata(&repo).map_err(|error| AuthorStartError::InvalidRepository {
                path: repo.clone(),
                reason: format!("it cannot be read: {error}"),
            })?;
        if !metadata.is_dir() {
            return Err(AuthorStartError::InvalidRepository {
                path: repo,
                reason: "it is not a folder".to_owned(),
            });
        }

        let mut slots = lock(&self.slots);
        if let Some(existing) = slots.get(&repo) {
            let phase = existing.shared.phase();
            if phase.is_active() {
                return Err(AuthorStartError::Busy {
                    repo: repo.clone(),
                    phase,
                });
            }
        }

        let shared = Arc::new(AuthorState::new(
            repo.clone(),
            example.as_ref().map(ExampleFlow::label),
        ));
        let worker = Arc::clone(&shared);
        let runner = Arc::clone(&self.runner);
        let worker_repo = repo.clone();
        let name = format!(
            "warp-flow-author-{}",
            NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
        );
        let handle = thread::Builder::new()
            .name(name)
            .spawn(move || {
                author_worker(worker, worker_repo, description, example, timeouts, runner);
            })
            .map_err(|error| AuthorStartError::Worker {
                repo: repo.clone(),
                reason: error.to_string(),
            })?;
        let old = slots.insert(
            repo,
            Arc::new(AuthorSlot {
                shared,
                join: Mutex::new(Some(handle)),
            }),
        );
        drop(slots);
        // A finished slot's worker may still be a few instructions from
        // returning; join it so its thread and join handle are released. It
        // has already published its terminal snapshot.
        if let Some(old) = old
            && let Some(handle) = lock(&old.join).take()
        {
            let _ = handle.join();
        }
        Ok(())
    }

    /// Ask the active draft for `repo` to cancel.
    ///
    /// The flag alone is not the outcome: the worker interrupts the session,
    /// removes the checkout, verifies the target and then publishes
    /// `Cancelled` (discarding any late draft). This method returns as soon as
    /// the request is recorded. Cancelling a draft that already finished is
    /// refused so a late cancel cannot rewrite a terminal snapshot.
    pub fn cancel(&self, repo: &Path) -> Result<(), String> {
        let key = key_for(repo);
        let slots = lock(&self.slots);
        let Some(slot) = slots.get(&key) else {
            return Err(format!(
                "no draft is being generated for `{}`",
                repo.display()
            ));
        };
        slot.shared.request_cancel()
    }

    /// The draft for `repo`, if this host has one, active or finished.
    ///
    /// `repo` is matched after canonicalization so a symlinked or
    /// non-normalized spelling finds the same slot.
    pub fn snapshot(&self, repo: &Path) -> Option<AuthorSnapshot> {
        let key = key_for(repo);
        let slots = lock(&self.slots);
        slots.get(&key).map(|slot| slot.shared.snapshot())
    }

    /// Every draft this host knows, ordered by repository root.
    pub fn snapshots(&self) -> Vec<AuthorSnapshot> {
        let slots = lock(&self.slots);
        slots.values().map(|slot| slot.shared.snapshot()).collect()
    }

    /// Cancel every active draft and join its worker, waiting up to
    /// [`DEFAULT_SHUTDOWN_TIMEOUT`].
    pub fn shutdown(&self) {
        self.shutdown_within(DEFAULT_SHUTDOWN_TIMEOUT);
    }

    /// [`AuthorHost::shutdown`] with an explicit wait budget.
    ///
    /// The cancel flag is set for every active worker first, so sessions are
    /// interrupted and checkouts removed concurrently; then each worker is
    /// joined until the budget expires. A worker that is still stuck at the
    /// deadline is left detached (the process is exiting) and its phase stays
    /// `Cancelling`; its snapshot is not rewritten with a late result.
    pub fn shutdown_within(&self, budget: Duration) {
        let slots: Vec<Arc<AuthorSlot>> = lock(&self.slots).values().cloned().collect();
        for slot in &slots {
            let _ = slot.shared.request_cancel();
        }
        let deadline = Instant::now() + budget;
        for slot in slots {
            let Some(handle) = lock(&slot.join).take() else {
                continue;
            };
            loop {
                if handle.is_finished() {
                    let _ = handle.join();
                    break;
                }
                if Instant::now() >= deadline {
                    tracing::warn!(
                        "authoring worker for `{}` did not stop within {budget:?}",
                        slot.shared.repo.display()
                    );
                    break;
                }
                thread::sleep(JOIN_POLL);
            }
        }
    }
}

impl Drop for AuthorHost {
    fn drop(&mut self) {
        // `shutdown_within` is idempotent (it takes each join handle once and
        // cancel flags ignore repeat cancels). Use a short bounded budget here
        // so dropping the last handle cancels active sessions and cleans their
        // checkouts without blocking forever on a stuck worker; explicit app
        // quit already ran the full `DEFAULT_SHUTDOWN_TIMEOUT` budget.
        self.shutdown_within(Duration::from_secs(2));
    }
}

impl Authoring for AuthorHost {
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        AuthorHost::start(self, request)
    }

    fn cancel(&self, repo: &Path) -> Result<(), String> {
        AuthorHost::cancel(self, repo)
    }

    fn snapshot(&self, repo: &Path) -> Option<AuthorSnapshot> {
        AuthorHost::snapshot(self, repo)
    }

    fn snapshots(&self) -> Vec<AuthorSnapshot> {
        AuthorHost::snapshots(self)
    }

    fn shutdown(&self) {
        AuthorHost::shutdown(self);
    }
}

/// The map's value: shared state plus the worker's join handle.
struct AuthorSlot {
    shared: Arc<AuthorState>,
    join: Mutex<Option<JoinHandle<()>>>,
}

/// One draft's shared state; the worker writes it and the snapshot reads it.
struct AuthorState {
    repo: PathBuf,
    based_on: Option<String>,
    cancel: DraftCancel,
    phase: Mutex<AuthorPhase>,
    workspace: Mutex<Option<PathBuf>>,
    draft: Mutex<Option<Draft>>,
    error: Mutex<Option<String>>,
    cleanup_warnings: Mutex<Vec<String>>,
    started: SystemTime,
    finished: Mutex<Option<SystemTime>>,
}

impl AuthorState {
    fn new(repo: PathBuf, based_on: Option<String>) -> Self {
        Self {
            repo,
            based_on,
            cancel: DraftCancel::new(),
            phase: Mutex::new(AuthorPhase::Preparing),
            workspace: Mutex::new(None),
            draft: Mutex::new(None),
            error: Mutex::new(None),
            cleanup_warnings: Mutex::new(Vec::new()),
            started: SystemTime::now(),
            finished: Mutex::new(None),
        }
    }

    fn phase(&self) -> AuthorPhase {
        *lock(&self.phase)
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn set_workspace(&self, path: &Path) {
        *lock(&self.workspace) = Some(path.to_path_buf());
    }

    /// Move to `Generating` unless a cancel has already taken the phase.
    fn begin_generating(&self) {
        let mut phase = lock(&self.phase);
        if *phase == AuthorPhase::Preparing {
            *phase = AuthorPhase::Generating;
        }
    }

    /// Request a cancel under the phase lock, so a worker finishing first is
    /// not left saying `Cancelling`.
    fn request_cancel(&self) -> Result<(), String> {
        let mut phase = lock(&self.phase);
        match *phase {
            AuthorPhase::Preparing | AuthorPhase::Generating => {
                self.cancel.cancel();
                *phase = AuthorPhase::Cancelling;
                Ok(())
            }
            AuthorPhase::Cancelling => Ok(()),
            finished => Err(format!(
                "no draft is being generated for `{}`; its last draft is {finished}",
                self.repo.display()
            )),
        }
    }

    fn finish_time(&self) {
        *lock(&self.finished) = Some(SystemTime::now());
    }

    fn finish_done(&self, draft: Draft, cleanup_warnings: Vec<String>) {
        *lock(&self.draft) = Some(draft);
        *lock(&self.error) = None;
        *lock(&self.cleanup_warnings) = cleanup_warnings;
        self.finish_time();
        *lock(&self.phase) = AuthorPhase::Done;
    }

    fn finish_failed(&self, error: String, cleanup_warnings: Vec<String>) {
        *lock(&self.draft) = None;
        *lock(&self.error) = Some(error);
        *lock(&self.cleanup_warnings) = cleanup_warnings;
        self.finish_time();
        *lock(&self.phase) = AuthorPhase::Failed;
    }

    fn finish_cancelled(&self, error: Option<String>, cleanup_warnings: Vec<String>) {
        *lock(&self.draft) = None;
        *lock(&self.error) = error;
        *lock(&self.cleanup_warnings) = cleanup_warnings;
        self.finish_time();
        *lock(&self.phase) = AuthorPhase::Cancelled;
    }

    fn snapshot(&self) -> AuthorSnapshot {
        // Read the payload before the phase: terminal phases are published
        // last by the worker, so a snapshot that sees `Done` also sees the
        // draft, warnings and finish time. Reading an older phase while the
        // worker is finishing is harmless (the next poll sees the terminal
        // one).
        let draft = lock(&self.draft).clone();
        let error = lock(&self.error).clone();
        let cleanup_warnings = lock(&self.cleanup_warnings).clone();
        let workspace = lock(&self.workspace).clone();
        let finished = lock(&self.finished).map(timestamp);
        let phase = self.phase();
        AuthorSnapshot {
            repo: self.repo.clone(),
            phase,
            workspace,
            based_on: self.based_on.clone(),
            draft,
            error,
            cleanup_warnings,
            started: timestamp(self.started),
            finished,
        }
    }
}

/// The worker: resolve, fingerprint, prepare the checkout, run `runner`,
/// remove the checkout, re-fingerprint and publish exactly one terminal state.
fn author_worker(
    shared: Arc<AuthorState>,
    target: PathBuf,
    description: String,
    example: Option<ExampleFlow>,
    timeouts: DoorTimeouts,
    runner: Arc<DraftRunner>,
) {
    let repo = match resolve_repository(&target) {
        Ok(repo) => repo,
        Err(error) => {
            shared.finish_failed(error, Vec::new());
            return;
        }
    };
    if shared.is_cancelled() {
        shared.finish_cancelled(Some(CANCELLED_EARLY.to_owned()), Vec::new());
        return;
    }
    let before = match target_fingerprint(&repo) {
        Ok(fingerprint) => fingerprint,
        Err(error) => {
            shared.finish_failed(
                format!(
                    "could not fingerprint the target repository `{}` before drafting: {error}",
                    repo.display()
                ),
                Vec::new(),
            );
            return;
        }
    };
    if shared.is_cancelled() {
        shared.finish_cancelled(Some(CANCELLED_EARLY.to_owned()), Vec::new());
        return;
    }
    let existing = match FlowSet::discover(&repo) {
        Ok(set) => FlowContext::from_set(&set),
        Err(error) => {
            shared.finish_failed(
                format!(
                    "could not read the target repository's flows in `{}`: {error}",
                    repo.display()
                ),
                Vec::new(),
            );
            return;
        }
    };
    if shared.is_cancelled() {
        shared.finish_cancelled(Some(CANCELLED_EARLY.to_owned()), Vec::new());
        return;
    }

    let mut workspace = match create_draft_workspace(&repo, &shared.cancel) {
        Ok(workspace) => workspace,
        Err(error) => {
            // Overlap is checked before any directory is created and any
            // partially prepared workspace is removed, but still compare the
            // target fingerprint on this early exit so a target change or
            // leftover residue is never silently skipped.
            let after = target_fingerprint(&repo);
            if let Some(problem) = target_change(&before, &after) {
                shared.finish_failed(
                    format!(
                        "could not prepare the isolated draft workspace and the target repository \
                         `{}` changed: {problem}. Workspace error: {error}",
                        repo.display()
                    ),
                    Vec::new(),
                );
            } else if shared.is_cancelled() {
                shared.finish_cancelled(Some(CANCELLED_EARLY.to_owned()), Vec::new());
            } else {
                shared.finish_failed(error, Vec::new());
            }
            return;
        }
    };
    shared.set_workspace(workspace.path());

    if shared.is_cancelled() {
        let cleanup_warnings = remove_workspace(&mut workspace);
        shared.finish_cancelled(
            Some(with_cleanup_warnings(
                CANCELLED_EARLY.to_owned(),
                &cleanup_warnings,
            )),
            cleanup_warnings,
        );
        return;
    }

    shared.begin_generating();
    let input = AuthorSessionInput {
        target: repo.clone(),
        description,
        example,
        existing,
        workspace: workspace.path().to_path_buf(),
        timeouts,
    };
    let outcome = runner(input, &shared.cancel);

    let cleanup_warnings = remove_workspace(&mut workspace);

    let after = target_fingerprint(&repo);
    if let Some(problem) = target_change(&before, &after) {
        let cause = match &outcome {
            Ok(_) => String::new(),
            Err(error) => format!(" The draft session also failed: {error}."),
        };
        shared.finish_failed(
            with_cleanup_warnings(
                format!(
                    "the target repository `{}` changed while the draft was being generated: \
                     {problem}. The target must stay untouched until the person presses Add \
                     flow; no draft was returned. Check the target's working tree and generate \
                     again once it is settled.{cause}",
                    repo.display()
                ),
                &cleanup_warnings,
            ),
            cleanup_warnings,
        );
        return;
    }

    let cancelled = shared.is_cancelled();
    match outcome {
        Ok(mut draft) => {
            if cancelled {
                shared.finish_cancelled(
                    Some(with_cleanup_warnings(
                        "draft generation was cancelled; the result that arrived afterwards was \
                         discarded"
                            .to_owned(),
                        &cleanup_warnings,
                    )),
                    cleanup_warnings,
                );
                return;
            }
            let mut all_warnings = draft.cleanup_warnings.clone();
            all_warnings.extend(cleanup_warnings.iter().cloned());
            if !cleanup_warnings.is_empty() {
                draft
                    .cleanup_warnings
                    .extend(cleanup_warnings.iter().cloned());
            }
            shared.finish_done(draft, all_warnings);
        }
        Err(error) => {
            if cancelled || matches!(&error, DraftError::Cancelled { .. }) {
                shared.finish_cancelled(
                    Some(with_cleanup_warnings(error.to_string(), &cleanup_warnings)),
                    cleanup_warnings,
                );
            } else {
                shared.finish_failed(
                    with_cleanup_warnings(error.to_string(), &cleanup_warnings),
                    cleanup_warnings,
                );
            }
        }
    }
}

/// Append workspace cleanup notes to an error so an error-only surface still
/// shows them; the snapshot also carries them in `cleanup_warnings`.
fn with_cleanup_warnings(message: String, cleanup_warnings: &[String]) -> String {
    if cleanup_warnings.is_empty() {
        message
    } else {
        format!("{message}; cleanup: {}", cleanup_warnings.join("; "))
    }
}

/// Remove the workspace and report a failure as a warning instead of losing it.
fn remove_workspace(workspace: &mut DraftWorkspace) -> Vec<String> {
    let taken = std::mem::replace(
        workspace,
        DraftWorkspace {
            path: PathBuf::new(),
            removed: true,
        },
    );
    match taken.remove() {
        Ok(()) => Vec::new(),
        Err(error) => vec![error],
    }
}

/// The real session seam: the only place this app ensures warp-agent for
/// authoring, and only because an explicit Generate reached this worker.
fn real_draft(input: AuthorSessionInput, cancel: &DraftCancel) -> Result<Draft, DraftError> {
    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the session started".to_owned(),
            cleanup: String::new(),
        });
    }
    // Explicit Generate only: ensure the protocol-4 headless runtime through
    // the shared platform helper. This never launches the GUI and never
    // replaces an old/unknown door.
    let client = DoorClient::ensure_started().map_err(door_error)?;
    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the session started".to_owned(),
            cleanup: String::new(),
        });
    }
    // The catalog is read passively after the explicit ensure (the editor's
    // catalog path calls the same passive read and never starts anything).
    let catalog = read_catalog().map_err(catalog_error)?;
    let mut request = DraftRequest::new(input.target, input.description, input.workspace);
    request.example = input.example;
    request.existing = input.existing;
    request.catalog = catalog;
    request.timeouts = input.timeouts;
    author::draft(&request, client, cancel)
}

/// Turn an ensure/connect failure into the typed draft error.
fn door_error(error: warp_flow_core::Error) -> DraftError {
    match error {
        warp_flow_core::Error::DoorUnavailable(reason) => DraftError::DoorUnavailable(reason),
        other => DraftError::Session {
            reason: format!("could not connect to warp-agent: {other}"),
            cleanup: String::new(),
        },
    }
}

/// Turn a catalog read failure into the typed draft error.
fn catalog_error(error: warp_flow_core::Error) -> DraftError {
    match error {
        warp_flow_core::Error::DoorUnavailable(reason) => DraftError::DoorUnavailable(reason),
        other => DraftError::Session {
            reason: format!("could not read the door's catalog: {other}"),
            cleanup: String::new(),
        },
    }
}

/// Resolve `target` to its git root, refusing a folder that is not a git
/// repository root. Authoring has no unisolated mode.
fn resolve_repository(target: &Path) -> Result<PathBuf, String> {
    let repo = match Repo::open(target) {
        Ok(repo) => repo,
        Err(error) => {
            let not_a_repo = matches!(
                &error,
                warp_flow_core::Error::Run(message)
                    if message.ends_with("is not a git repository")
            );
            if not_a_repo && !git_runs() {
                return Err(format!(
                    "flow authoring needs git to isolate the draft, but `git` could not be run \
                     for `{}`",
                    target.display()
                ));
            }
            return Err(format!(
                "`{}` is not a git repository; flow authoring needs a git repository root so \
                 the draft can run in an isolated checkout",
                target.display()
            ));
        }
    };
    let root = repo.root.canonicalize().unwrap_or(repo.root);
    let target = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    if root != target {
        return Err(format!(
            "`{}` is not the root of a git repository (the root is `{}`); ask for a draft from \
             the repository root so the draft can run in an isolated checkout",
            target.display(),
            root.display()
        ));
    }
    Ok(root)
}

/// Create a private temporary checkout outside `target`, seeded from the
/// repository's tracked current files plus its current `.flow/` folder.
fn create_draft_workspace(target: &Path, cancel: &DraftCancel) -> Result<DraftWorkspace, String> {
    let target = target
        .canonicalize()
        .map_err(|error| format!("could not resolve the target repository: {error}"))?;
    let base = checked_temp_base(&target, &std::env::temp_dir())?;
    let path = unique_workspace_path(&base)?;
    let mut workspace = DraftWorkspace::new(path);
    if overlaps(&target, workspace.path()) {
        let refused = workspace.path().to_path_buf();
        let cleanup = remove_workspace(&mut workspace);
        return Err(format!(
            "the temporary draft workspace `{}` would overlap the target repository `{}`; set \
             TMPDIR outside the repository and generate again{}",
            refused.display(),
            target.display(),
            cleanup_suffix(&cleanup)
        ));
    }
    if let Err(error) = seed_workspace(&target, workspace.path(), cancel) {
        let cleanup = remove_workspace(&mut workspace);
        return Err(format!(
            "could not prepare the isolated draft workspace for `{}`: {error}{}",
            target.display(),
            cleanup_suffix(&cleanup)
        ));
    }
    Ok(workspace)
}

/// Canonicalize and validate the temporary base folder **before** any
/// workspace directory is created in it.
///
/// A child workspace inside `base` can only land inside `target` when `base`
/// itself is `target` or inside `target` (`TMPDIR` pointing into the checkout).
/// An ancestor `base` such as `/tmp` is fine: a uniquely named child directory
/// under it is still outside `target`.
fn checked_temp_base(target: &Path, base: &Path) -> Result<PathBuf, String> {
    if !base.is_dir() {
        return Err(format!(
            "the system temporary folder `{}` is not available; flow authoring needs a \
             temporary folder outside the target repository",
            base.display()
        ));
    }
    let canonical_base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    if canonical_base == target || canonical_base.starts_with(target) {
        return Err(format!(
            "the temporary draft folder `{}` would overlap the target repository `{}`; set \
             TMPDIR outside the repository and generate again",
            canonical_base.display(),
            target.display()
        ));
    }
    Ok(canonical_base)
}

/// A unique directory name under `base`, created with owner-only permissions.
fn unique_workspace_path(base: &Path) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for _ in 0..32 {
        let ordinal = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(
            "{WORKSPACE_PREFIX}-{}-{nanos}-{ordinal}",
            std::process::id()
        ));
        match make_private_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "could not create an isolated draft workspace under `{}`: {error}",
                    base.display()
                ));
            }
        }
    }
    Err(format!(
        "could not find a free temporary draft workspace name under `{}`",
        base.display()
    ))
}

fn make_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    {
        fs::DirBuilder::new().create(path)
    }
}

/// Whether two existing paths overlap (equal, or one inside the other).
fn overlaps(target: &Path, workspace: &Path) -> bool {
    let target = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    workspace == target || workspace.starts_with(&target) || target.starts_with(&workspace)
}

fn cleanup_suffix(cleanup: &[String]) -> String {
    if cleanup.is_empty() {
        String::new()
    } else {
        format!("; cleanup: {}", cleanup.join("; "))
    }
}

/// Copy the tracked files (current contents, not HEAD) and the current
/// `.flow/` folder from `target` into `workspace`.
fn seed_workspace(target: &Path, workspace: &Path, cancel: &DraftCancel) -> Result<(), String> {
    if cancel.is_cancelled() {
        return Err("cancelled before the checkout was ready".to_owned());
    }
    for relative in tracked_files(target)? {
        if cancel.is_cancelled() {
            return Err("cancelled before the checkout was ready".to_owned());
        }
        if relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(format!(
                "git listed a path outside the repository: `{}`",
                relative.display()
            ));
        }
        copy_regular_file(&target.join(&relative), &workspace.join(&relative), target)?;
    }
    copy_flow_folder(target, workspace, cancel)
}

/// The repository's tracked files from the index, NUL-separated and relative
/// to the root. `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0` keep git from
/// refreshing the target's index while we read it.
fn tracked_files(target: &Path) -> Result<Vec<PathBuf>, String> {
    let output = git_command()
        .arg("-C")
        .arg(target)
        .args(["--no-optional-locks", "ls-files", "-z"])
        .output()
        .map_err(|error| format!("could not run git in `{}`: {error}", target.display()))?;
    if !output.status.success() {
        return Err(format!(
            "git could not list the repository's tracked files in `{}`: {}",
            target.display(),
            git_reason(&output)
        ));
    }
    paths_from_z(&output.stdout)
}

fn paths_from_z(bytes: &[u8]) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for entry in bytes.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        paths.push(path_from_bytes(entry)?);
    }
    Ok(paths)
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, String> {
    use std::os::unix::ffi::OsStrExt as _;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, String> {
    String::from_utf8(bytes.to_vec())
        .map(PathBuf::from)
        .map_err(|_| "git listed a path that is not valid UTF-8".to_owned())
}

/// Copy one tracked file's current contents into the workspace as a regular
/// file. Missing/deleted files, submodules and symlinks that escape the target
/// are skipped; a dotfile that points inside the target is copied by content
/// so no link in the workspace can write through to the target.
fn copy_regular_file(source: &Path, destination: &Path, target: &Path) -> Result<(), String> {
    let metadata = match fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "could not read `{}` in the target repository: {error}",
                source.display()
            ));
        }
    };
    let source = if metadata.file_type().is_symlink() {
        let Ok(resolved) = fs::canonicalize(source) else {
            return Ok(());
        };
        if !resolved.starts_with(target) {
            return Ok(());
        }
        match fs::metadata(&resolved) {
            Ok(metadata) if metadata.is_file() => resolved,
            _ => return Ok(()),
        }
    } else if metadata.is_file() {
        source.to_path_buf()
    } else {
        return Ok(());
    };
    copy_file(&source, destination)
}

fn copy_file(source: &Path, destination: &Path) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "could not create `{}` in the draft workspace: {error}",
                parent.display()
            )
        })?;
    }
    fs::copy(source, destination).map_err(|error| {
        format!(
            "could not copy `{}` into the draft workspace: {error}",
            source.display()
        )
    })?;
    Ok(())
}

/// Copy the target's current `.flow/` folder into the workspace, including
/// untracked flow files. A `.flow` folder that is itself a symlink outside the
/// target is refused (the checkout would not be seeded from the target's
/// flows); symlinked files outside the target are skipped.
fn copy_flow_folder(target: &Path, workspace: &Path, cancel: &DraftCancel) -> Result<(), String> {
    let source = warp_flow_core::layout::dir(target);
    let metadata = match fs::symlink_metadata(&source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "could not read the target's `.flow` folder `{}`: {error}",
                source.display()
            ));
        }
    };
    let source = if metadata.file_type().is_symlink() {
        let resolved = fs::canonicalize(&source).map_err(|error| {
            format!(
                "could not resolve the target's `.flow` folder `{}`: {error}",
                source.display()
            )
        })?;
        if !resolved.starts_with(target) {
            return Err(format!(
                "the target's `.flow` folder `{}` resolves outside the repository to `{}`; \
                 cannot seed an isolated checkout",
                source.display(),
                resolved.display()
            ));
        }
        resolved
    } else {
        source
    };
    let metadata = fs::metadata(&source).map_err(|error| {
        format!(
            "could not read the target's `.flow` folder `{}`: {error}",
            source.display()
        )
    })?;
    if !metadata.is_dir() {
        return Err(format!(
            "`{}` is not a folder; cannot seed the isolated checkout",
            source.display()
        ));
    }
    let destination = workspace.join(warp_flow_core::layout::DIR);
    fs::create_dir_all(&destination).map_err(|error| {
        format!(
            "could not create `{}` in the draft workspace: {error}",
            destination.display()
        )
    })?;
    copy_directory(&source, &destination, target, cancel)
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    target: &Path,
    cancel: &DraftCancel,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(source)
        .map_err(|error| format!("could not read `{}`: {error}", source.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("could not read `{}`: {error}", source.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if cancel.is_cancelled() {
            return Err("cancelled before the checkout was ready".to_owned());
        }
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let metadata = match fs::symlink_metadata(&from) {
            Ok(metadata) => metadata,
            Err(error) => {
                return Err(format!("could not read `{}`: {error}", from.display()));
            }
        };
        if metadata.file_type().is_symlink() {
            let Ok(resolved) = fs::canonicalize(&from) else {
                continue;
            };
            if !resolved.starts_with(target) {
                continue;
            }
            let Ok(metadata) = fs::metadata(&resolved) else {
                continue;
            };
            if metadata.is_file() {
                copy_file(&resolved, &to)?;
            }
        } else if metadata.is_dir() {
            fs::create_dir_all(&to).map_err(|error| {
                format!(
                    "could not create `{}` in the draft workspace: {error}",
                    to.display()
                )
            })?;
            copy_directory(&from, &to, target, cancel)?;
        } else if metadata.is_file() {
            copy_file(&from, &to)?;
        }
    }
    Ok(())
}

/// A private temporary checkout that removes itself if the worker unwinds
/// before its explicit cleanup.
struct DraftWorkspace {
    path: PathBuf,
    removed: bool,
}

impl DraftWorkspace {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            removed: false,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn remove(mut self) -> Result<(), String> {
        match remove_workspace_tree(&self.path) {
            Ok(()) => {
                self.removed = true;
                Ok(())
            }
            Err(error) => Err(format!(
                "could not remove the temporary draft workspace `{}`: {error}",
                self.path.display()
            )),
        }
    }
}

impl Drop for DraftWorkspace {
    fn drop(&mut self) {
        if !self.removed {
            let _ = remove_workspace_tree(&self.path);
        }
    }
}

/// Remove a temporary tree, making our own read-only debris writable and
/// retrying once. The path is always a workspace this host created, never the
/// target repository.
fn remove_workspace_tree(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(first) => {
            make_writable(path);
            fs::remove_dir_all(path).map_err(|_| first)
        }
    }
}

fn make_writable(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        return;
    }
    let _ = fs::set_permissions(path, writable(metadata.permissions()));
    if metadata.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
}

fn writable(mut permissions: fs::Permissions) -> fs::Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(permissions.mode() | 0o700);
    }
    #[cfg(not(unix))]
    {
        permissions.set_readonly(false);
    }
    permissions
}

/// How many entries a tree fingerprint keeps before it fails. A repository
/// larger than this is still a valid target; the cap only protects the hash
/// walk from a pathological folder name loop no ordinary checkout has.
const FINGERPRINT_SCAN_CAP: u64 = 1_000_000;

/// The FNV-1a 64-bit digest of `root`'s working tree: every entry except
/// `.git` metadata, sorted per folder, with file contents, symlink targets and
/// directory names counted. `.flow/` is part of the working tree and therefore
/// included. Used only in memory to compare the target before and after a
/// draft.
fn target_fingerprint(root: &Path) -> Result<String, String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("could not resolve `{}`: {error}", root.display()))?;
    let mut digest = Digest::new();
    let mut stack = vec![(root.clone(), PathBuf::new())];
    let mut seen = 0_u64;
    while let Some((directory, relative_directory)) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&directory)
            .map_err(|error| format!("could not read `{}`: {error}", directory.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("could not read `{}`: {error}", directory.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            // Git metadata is not part of the working tree; everything else,
            // including `.flow/` even when ignored, is.
            if name == ".git" {
                continue;
            }
            seen += 1;
            if seen > FINGERPRINT_SCAN_CAP {
                return Err(format!(
                    "more than {FINGERPRINT_SCAN_CAP} entries under `{}`; the working tree is \
                     too large to verify",
                    root.display()
                ));
            }
            let path = entry.path();
            let relative = if relative_directory.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                relative_directory.join(&name)
            };
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| format!("could not read `{}`: {error}", path.display()))?;
            if metadata.file_type().is_dir() {
                digest.bytes(b"d");
                digest.path(&relative);
                stack.push((path, relative));
            } else if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path)
                    .map_err(|error| format!("could not read `{}`: {error}", path.display()))?;
                digest.bytes(b"l");
                digest.path(&relative);
                digest.path(&target);
            } else if metadata.file_type().is_file() {
                digest.bytes(b"f");
                digest.path(&relative);
                digest.u64(metadata.len());
                let mut file = fs::File::open(&path)
                    .map_err(|error| format!("could not read `{}`: {error}", path.display()))?;
                let mut buffer = [0_u8; 64 * 1024];
                loop {
                    let read = file
                        .read(&mut buffer)
                        .map_err(|error| format!("could not read `{}`: {error}", path.display()))?;
                    if read == 0 {
                        break;
                    }
                    digest.bytes(&buffer[..read]);
                }
            } else {
                digest.bytes(b"o");
                digest.path(&relative);
            }
        }
    }
    Ok(digest.finish())
}

/// Compare two fingerprints of the same target; `None` means identical.
fn target_change(before: &str, after: &Result<String, String>) -> Option<String> {
    match after {
        Ok(fingerprint) if fingerprint == before => None,
        Ok(fingerprint) => Some(format!(
            "its fingerprint changed from `{before}` to `{fingerprint}`"
        )),
        Err(error) => Some(format!(
            "its fingerprint could not be checked afterwards: {error}"
        )),
    }
}

/// A tiny deterministic digest; files are hashed as bytes, not as UTF-8.
struct Digest(u64);

impl Digest {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn path(&mut self, path: &Path) {
        let bytes = path_bytes(path);
        self.u64(bytes.len() as u64);
        self.bytes(&bytes);
    }

    fn finish(self) -> String {
        format!("{:016x}", self.0)
    }
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt as _;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().as_bytes().to_vec()
}

/// A git child with no console and no optional index locks.
fn git_command() -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    warpui_kit_platform::process::hide_console(&mut command);
    command
}

/// Whether git can be run at all, asked only after `Repo::open` said the
/// folder is not a repository (which is also its message for a missing git).
fn git_runs() -> bool {
    git_command()
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn git_reason(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("git failed")
        .to_owned()
}

/// A canonical slot key, or the path as given when it cannot be resolved.
fn key_for(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Lock a mutex, treating a poisoned lock as a plain value: a panicked worker
/// must not take the window down with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique directory under the system temp directory, removed on drop.
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "warp-flow-author-host-unit-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("unit test directory");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn fingerprints_ignore_git_metadata_but_see_the_working_tree_and_flow() {
        let dir = TempDir::new();
        let root = dir.path().join("repo");
        fs::create_dir_all(root.join(".git")).expect("git folder");
        fs::create_dir_all(root.join(".flow")).expect("flow folder");
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").expect("git head");
        fs::write(root.join("readme.md"), "one\n").expect("readme");
        fs::write(root.join(".flow/workflow.toml"), "schema = 3\n").expect("flow");

        let before = target_fingerprint(&root).expect("the tree fingerprints");
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/other\n").expect("git head moves");
        assert_eq!(
            target_fingerprint(&root).expect("the tree fingerprints"),
            before,
            "git metadata is not the working tree"
        );

        fs::write(root.join(".flow/named.toml"), "schema = 3\n").expect("new flow");
        let changed = target_fingerprint(&root).expect("the tree fingerprints");
        assert_ne!(changed, before, "a new .flow file is a change");

        fs::write(root.join("readme.md"), "two\n").expect("readme changes");
        let changed_again = target_fingerprint(&root).expect("the tree fingerprints");
        assert_ne!(changed_again, changed, "a content change is a change");
    }

    #[test]
    fn a_target_change_is_reported_from_either_fingerprint_side() {
        let same = Ok("abc".to_owned());
        assert!(target_change("abc", &same).is_none());
        let changed = target_change("abc", &Ok("def".to_owned())).expect("changed");
        assert!(changed.contains("changed from `abc` to `def`"), "{changed}");
        let failed = target_change("abc", &Err("read failed".to_owned())).expect("unchecked");
        assert!(failed.contains("could not be checked"), "{failed}");
    }

    #[test]
    fn a_cleanup_failure_is_reported_and_not_swallowed() {
        let dir = TempDir::new();
        let workspace = dir.path().join("workspace");
        fs::create_dir(&workspace).expect("workspace");
        // Replace the directory with a file: removing it as a directory fails
        // and must be surfaced rather than ignored.
        fs::remove_dir(&workspace).expect("remove workspace");
        fs::write(&workspace, "not a directory\n").expect("file at workspace path");
        let error = DraftWorkspace::new(workspace.clone())
            .remove()
            .expect_err("the cleanup fails");
        assert!(
            error.contains("could not remove the temporary draft workspace"),
            "{error}"
        );
        let _ = fs::remove_file(&workspace);
    }

    #[test]
    fn temp_base_overlap_is_refused_before_any_directory_is_created() {
        let dir = TempDir::new();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join("tmp")).expect("nested tmp folder");
        let target = repo.canonicalize().expect("canonical target");

        let inside = repo.join("tmp");
        let error = checked_temp_base(&target, &inside).expect_err("base inside target is refused");
        assert!(error.contains("overlap"), "{error}");
        assert!(error.contains("TMPDIR"), "{error}");

        let missing_inside = repo.join("tmp/nested-not-yet-made");
        assert!(checked_temp_base(&target, &missing_inside).is_err());
        assert!(
            !missing_inside.exists(),
            "no directory was created inside the target"
        );
        assert_eq!(
            fs::read_dir(&inside).expect("read tmp").count(),
            0,
            "tmp stayed empty"
        );

        // An ancestor temp folder (like `/tmp` for a repo under `/tmp`) is
        // fine: its uniquely named child workspaces are outside `target`.
        let parent_base = checked_temp_base(&target, dir.path()).expect("ancestor base is allowed");
        assert_eq!(
            parent_base,
            dir.path().canonicalize().expect("canonical dir")
        );
    }

    #[test]
    fn dropping_the_host_cancels_active_drafts_and_shutdown_is_idempotent() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

        let dir = TempDir::new();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).expect("repo folder");
        let init = git_command()
            .arg("-C")
            .arg(&repo)
            .args(["init", "--quiet"])
            .status()
            .expect("git init runs");
        assert!(init.success(), "target is a git repository");

        let make_runner = |started: Arc<AtomicBool>, cancelled: Arc<AtomicBool>| {
            move |_input: AuthorSessionInput, cancel: &DraftCancel| {
                started.store(true, AtomicOrdering::SeqCst);
                while !cancel.is_cancelled() {
                    thread::sleep(Duration::from_millis(5));
                }
                cancelled.store(true, AtomicOrdering::SeqCst);
                Err(DraftError::NoSessionModel("cancelled".to_owned()))
            }
        };
        let wait_started = |started: &Arc<AtomicBool>| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !started.load(AtomicOrdering::SeqCst) {
                assert!(Instant::now() < deadline, "runner never started");
                thread::sleep(Duration::from_millis(10));
            }
        };

        // 1. Dropping the last handle cancels and joins the active worker.
        let started = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let host =
            AuthorHost::with_runner(make_runner(Arc::clone(&started), Arc::clone(&cancelled)));
        host.start(AuthorRequest::new(&repo, "Draft a flow before drop"))
            .expect("draft starts");
        wait_started(&started);
        drop(host);
        assert!(
            cancelled.load(AtomicOrdering::SeqCst),
            "Drop cancelled the active runner and waited for it to stop"
        );

        // 2. An explicit shutdown followed by Drop is idempotent and prompt.
        let started_second = Arc::new(AtomicBool::new(false));
        let cancelled_second = Arc::new(AtomicBool::new(false));
        let host_second = AuthorHost::with_runner(make_runner(
            Arc::clone(&started_second),
            Arc::clone(&cancelled_second),
        ));
        host_second
            .start(AuthorRequest::new(
                &repo,
                "Draft a flow before explicit shutdown",
            ))
            .expect("second draft starts");
        wait_started(&started_second);
        host_second.shutdown_within(Duration::from_secs(2));
        assert!(cancelled_second.load(AtomicOrdering::SeqCst));
        let began = Instant::now();
        drop(host_second);
        assert!(began.elapsed() < Duration::from_millis(500));
    }
}
