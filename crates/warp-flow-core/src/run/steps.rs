//! One step's attempts: what a worker is handed, and what comes back.
//!
//! A dispatched job carries everything the harness call needs and nothing that
//! touches the issue folder; every write stays on the scheduler thread.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::*;

/// One step handed to a worker: everything the harness call needs, and nothing
/// that touches the issue folder.
///
/// The worker does the session and reports back; every write to the issue
/// folder stays on the scheduler thread. That is what keeps `run.md` a
/// single-writer document and `questions/` numbering collision-free while
/// several steps are in flight.
pub(crate) struct StepJob {
    /// The step to run.
    pub(crate) step: Step,
    /// The task it runs for, when the step is per task.
    pub(crate) task: Option<Task>,
    /// Which attempt this is, from 1.
    pub(crate) attempt: u32,
    /// The directory the step works in.
    pub(crate) workdir: PathBuf,
    /// What the worker does: a harness session, or a gate command.
    pub(crate) work: StepWork,
}

/// The work one dispatched step does, decided on the scheduler thread so the
/// worker needs no access to the runner.
pub(crate) enum StepWork {
    /// A harness session, with the prompt it reads.
    Harness { prompt: String },
    /// A gate command, with its `cwd` already resolved against the workdir.
    Gate { gate: crate::gate::Gate },
    /// The run's closing housekeeping: the resolved tasks whose worktrees and
    /// branches the worker removes (ADR-0021).
    Cleanup { repo: Repo, tasks: Vec<Task> },
}

impl StepWork {
    /// The outcome a failure of this work records.
    pub(crate) fn failure_outcome(&self) -> FailureOutcome {
        match self {
            Self::Harness { .. } => FailureOutcome::Blocked,
            Self::Gate { .. } => FailureOutcome::Failed,
            Self::Cleanup { .. } => FailureOutcome::Failed,
        }
    }
}

/// What a worker reports back for one job.
pub(crate) struct StepReport {
    /// The job this answers.
    pub(crate) step: String,
    /// The task, when the step is per task.
    pub(crate) task: Option<u32>,
    /// Which attempt it was.
    pub(crate) attempt: u32,
    /// The outcome a failure records: a gate fails, a session blocks.
    pub(crate) failure_outcome: FailureOutcome,
    /// The outcome, or the error that stopped the session.
    pub(crate) result: Result<StepOutcome>,
    /// The session the harness ran, for the scheduler to write. `None` for a
    /// gate, a cleanup, or a harness that failed before it opened a session.
    pub(crate) session: Option<SessionRecord>,
    /// The open question files as they stood before the session started.
    ///
    /// A harness step only asked when a question appears or changes during its
    /// attempt; a file left open by another run is not this attempt's ask.
    pub(crate) questions_before: Option<std::collections::BTreeMap<PathBuf, Vec<u8>>>,
    /// The produced artifact's contents before the session started, when the
    /// step declares `produces`.
    ///
    /// The scheduler compares it with the file after the attempt, so an older
    /// artifact that a failed attempt never rewrote is not archived as this
    /// attempt's output.
    pub(crate) artifact_before: Option<String>,
    /// The attempt's durable evidence facts: timing, gate command/exit/tail,
    /// session id. Written by the scheduler, never by the worker.
    pub(crate) evidence: AttemptEvidence,
}

/// The evidence one attempt returns to the scheduler, before the scheduler
/// adds the step identity and the run-row outcome.
#[derive(Clone, Debug, Default)]
pub(crate) struct AttemptEvidence {
    /// When the attempt started, RFC 3339 UTC.
    pub(crate) started: String,
    /// When the attempt finished, RFC 3339 UTC.
    pub(crate) finished: String,
    /// How long the attempt actively ran, in milliseconds.
    pub(crate) duration_ms: u64,
    /// Human wait time for a question, in milliseconds.
    pub(crate) waited_ms: Option<u64>,
    /// The gate's command.
    pub(crate) command: Option<String>,
    /// The gate's exit code.
    pub(crate) exit_code: Option<i32>,
    /// The gate's last 20 output lines.
    pub(crate) output: Option<String>,
    /// The gate's bounded full output, before redaction; the scheduler writes
    /// it as `attempts/<name>-a<round>-gate.log` and records its path.
    pub(crate) output_log: Option<String>,
    /// Whether the gate's output exceeded the log bound and only its end is
    /// kept.
    pub(crate) output_truncated: bool,
    /// The harness session id.
    pub(crate) session: Option<String>,
    /// The harness agent the attempt actually ran as, when it was a named one.
    pub(crate) agent: Option<String>,
    /// The agent the step asked for when it fell back to the harness default.
    pub(crate) agent_requested: Option<String>,
    /// The fallback reason word, when the attempt fell back.
    pub(crate) agent_fallback: Option<String>,
    /// The merge commit a merge landed.
    pub(crate) commit: Option<String>,
}

/// One job in flight and the live evidence the scheduler keeps for it.
///
/// The evidence is written once at dispatch and refreshed from the worker's
/// progress slot only when the harness observes a new session or state, so a
/// long session shows its real start, session id and last known state in
/// `steps/<step>.md` while `run.md`'s log has no row for it yet.
struct RunningJob {
    step: String,
    task: Option<u32>,
    slot: Arc<Mutex<crate::harness::SessionProgress>>,
    evidence: crate::evidence::StepEvidence,
}

/// A step's attempt loop outcome.
pub(crate) enum StepRun {
    Done,
    /// The step is waiting on an open question; the path is the file that holds
    /// it, so the run can name what it waits for without asking again.
    Waiting(PathBuf),
    Blocked,
    /// The step took an edge whose budget was spent with `on_exhausted =
    /// "block"`: the run stops here, and the status is already recorded.
    Stopped(RunStatus),
    /// The step took one of its edges: the work went back to the target, and
    /// the step itself is not done — the span it cleared includes it.
    Looped,
}

/// One harness attempt's result, before the step's loop turns it into a row.
pub(crate) enum Attempt {
    /// The session finished and wrote whatever the step asked for.
    Done {
        /// The declared artifact's bytes before the session started. Analyze's
        /// plan check uses them to refuse a raw `spec.md` left as it was found.
        artifact_before: Option<String>,
    },
    /// The session wrote a question and stopped: the run waits on a person,
    /// and the step is not done (ADR-0025).
    Waiting(PathBuf),
    /// The session itself reported it could not finish (`StepOutcome::Blocked`):
    /// a `when = "blocked"` edge may fire (ADR-0023).
    Blocked(Failure),
    /// The attempt failed at the transport/spawn boundary, or its question
    /// file could not be read or bound: retried while the budget lasts, and
    /// never fires a `blocked` edge.
    Failed(Failure),
    /// A deterministic pre-session refusal (`disable_mcp` door refusal):
    /// record one failed attempt and repair and block immediately, never
    /// spending the retry budget on an identical refusal.
    Refused(Failure),
    /// The warp-agent door was unavailable before a session was created: the
    /// step waits for the door instead of spending an attempt (ADR-0011).
    Unavailable(Error),
}

/// The reason inside a typed door-unavailable error, when the error is one.
pub(crate) fn door_unavailable_reason(error: &Error) -> Option<&str> {
    match error {
        Error::DoorUnavailable(reason) => Some(reason),
        _ => None,
    }
}

/// Whether the error is a clean `disable_mcp` door refusal that cannot be
/// repaired by spending more attempts on the same pinned flow.
pub(crate) fn mcp_disable_refusal(error: &Error) -> bool {
    matches!(error, Error::McpDisableRefused { .. })
}

/// A step and task as a short log label: `code/01`, or `analyze`.
pub(crate) fn step_label(step: &Step, task: Option<&Task>) -> String {
    match task {
        Some(task) => format!("{}/{:02}", step.id, task.number),
        None => step.id.clone(),
    }
}

/// The name of the artifact `step` writes, relative to the issue folder.
///
/// A step that runs once per task writes one artifact per task, so `review.md`
/// becomes `review-01.md` and three tasks never overwrite one file. The prompt
/// and the verdict read both go through this one helper, so the file a session
/// is told to write and the file the engine reads cannot disagree.
pub(crate) fn artifact_name(step: &Step, task: Option<&Task>) -> Option<String> {
    artifact_name_for(step, task.map(|task| task.number))
}

/// [`artifact_name`] by task number, for a prompt that names a per-task
/// sender's artifact for a run-wide target.
pub(crate) fn artifact_name_for(step: &Step, task: Option<u32>) -> Option<String> {
    let produces = step.produces.as_deref()?;
    Some(match (step.per_task, task) {
        (true, Some(number)) => with_task_number(produces, number),
        _ => produces.to_owned(),
    })
}

/// The question file a harness session is told to write, relative to
/// `questions/`.
///
/// A per-task session writes one file per task (`ask-code-task-01.md`); a
/// run-wide session writes `ask-code.md`. The prompt and the reader both go
/// through this helper so the file the session is told to write is the file the
/// engine looks for.
pub(crate) fn question_file_name(step: &Step, task: Option<&Task>) -> String {
    match task {
        Some(task) => format!("ask-{}-task-{:02}.md", step.id, task.number),
        None => format!("ask-{}.md", step.id),
    }
}

/// `review.md` → `review-01.md`, keeping any folder the path already names.
pub(crate) fn with_task_number(produces: &str, number: u32) -> String {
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

/// One job as `run.md`'s `running:` names it: `code@01` for a task's job, the
/// bare step id for a step that runs once.
///
/// The `@task` suffix is not decoration: the store's reader splits every entry
/// on `@` to find the step it names, so two tasks' jobs of one step are two
/// distinct entries instead of the literal `code, code`.
pub(crate) fn running_label(step: &str, task: Option<u32>) -> String {
    match task {
        Some(number) => format!("{step}@{number:02}"),
        None => step.to_owned(),
    }
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// The run loop proper, without the fresh-run reset.
    pub(crate) fn drive(&mut self) -> Result<RunStatus> {
        // A task a session or a forged record marked resolved without a
        // verified merge is treated as unresolved before any queue work is
        // settled (ADR-0031).
        self.reconcile_unverified_resolved()?;
        // A hand-written `wontfix` without the engine's skip marker is a
        // request, not a completed disposition (ADR-0033): block before any
        // step runs and name the Skip task action that records it.
        if let Some(status) = self.block_bare_wontfix()? {
            return Ok(status);
        }
        // A recorded push obligation is settled before anything else: the
        // task may already be resolved from a local landing whose push failed
        // (or crashed) and no ordinary step would run again. A push that still
        // fails blocks here; a successful one clears the marker so the run can
        // finish only with the remote up to date.
        if let Some(status) = self.settle_pending_pushes()? {
            return Ok(status);
        }
        loop {
            let mut issue = Issue::open(&self.issue)?;
            if self.reconcile_unverified_resolved()? {
                issue = Issue::open(&self.issue)?;
            }
            if let Some(status) = self.block_bare_wontfix()? {
                return Ok(status);
            }
            let mut ran = false;

            // One pass over the ready steps. A step that needs the scheduler
            // itself — a question, a merge — runs inline and may end the run; a
            // harness or gate step is dispatched, and its report is applied
            // before the next pass.
            // A per-task step is done for the graph once every task has it, and
            // a step after the task lanes waits for exactly that. Folding it in
            // here, before the candidates are computed, is what lets `bump` and
            // `summary` run once at the end instead of never.
            self.done = self.graph_done(&issue);
            self.premerge_done = self.graph_done_before_merge(&issue);
            let candidates = self.candidate_ids();
            let mut jobs: Vec<StepJob> = Vec::new();
            let mut busy: BTreeSet<PathBuf> = BTreeSet::new();
            // A per-task step is one candidate but many jobs: one per ready
            // task it has not run for. That is what lets two tasks' work be in
            // flight at once.
            let mut work: Vec<(Step, Option<Task>)> = Vec::new();
            for id in &candidates {
                let Some(step) = self.workflow.step(id).cloned() else {
                    continue;
                };
                // A held result keeps cleanup waiting even if a record was
                // edited to look as though the gate were satisfied: only the
                // later approval may clear the marker and unblock cleanup.
                if self.held_result && step.kind == StepKind::Cleanup {
                    continue;
                }
                if step.per_task {
                    let tasks: Vec<Task> = self
                        .ready_tasks(&issue)
                        .into_iter()
                        .filter(|task| {
                            !self
                                .completed
                                .get(&step.id)
                                .is_some_and(|numbers| numbers.contains(&task.number))
                                && self.deps_met(&step, Some(task.number))
                        })
                        .cloned()
                        .collect();
                    for task in tasks {
                        work.push((step.clone(), Some(task)));
                    }
                } else if self.deps_met(&step, None) {
                    work.push((step, None));
                }
            }
            // A harness step that asked a question is not dispatched again: the
            // session stopped for a person, and the next session starts only
            // once the answer is in the file (ADR-0025). The `waiting` row is
            // what tells this run's ask from a stale file an older run left.
            let mut runnable = Vec::with_capacity(work.len());
            let mut waiting_on_session = Vec::new();
            for (step, task) in work {
                if self.session_waiting(&step, task.as_ref())?.is_none() {
                    runnable.push((step, task));
                } else {
                    waiting_on_session.push((step, task));
                }
            }
            let had_runnable = !runnable.is_empty();
            let work = runnable;
            for (step, task) in work {
                // The one control read of this boundary: before the step runs,
                // never inside it. A pause therefore stops between two steps and
                // leaves `run.md` saying what happened, not what was requested.
                if let Some(status) = self.control_at_boundary(&step, task.as_ref())? {
                    return Ok(status);
                }

                // A question stops its own dependents and nothing else. It is
                // asked alone — there is no session to put beside it — and a
                // later pass that finds its file still open does not ask again:
                // the answer arrives in that file, not in `run.md`. Steps that
                // depend on it never become candidates while it is open, which
                // is all the blocking it needs.
                if step.kind == StepKind::Question {
                    let key = (step.id.clone(), task.as_ref().map(|task| task.number));
                    if self.pending_questions.contains_key(&key) {
                        // An answer may have arrived while other work ran; if
                        // it did not, there is nothing to do in this pass.
                        if self
                            .answered_waiting_question(&step, task.as_ref())?
                            .is_none()
                        {
                            continue;
                        }
                        self.pending_questions.remove(&key);
                    }
                    // Work already collected in this pass is dispatched before
                    // the question is asked, so the record's rows and the
                    // question's arrival stay in the order they happened.
                    if !jobs.is_empty() {
                        break;
                    }
                    match self.run_step(&step, task.as_ref())? {
                        StepRun::Done => {
                            ran = true;
                            self.mark_done(&step, task.as_ref());
                            issue = Issue::open(&self.issue)?;
                        }
                        StepRun::Waiting(path) => {
                            self.pending_questions.insert(key, path);
                            ran = true;
                        }
                        // The answer sent the work back: the step is not done
                        // and must not be marked so, because the span it
                        // cleared includes it.
                        StepRun::Looped => {
                            ran = true;
                            issue = Issue::open(&self.issue)?;
                        }
                        StepRun::Blocked => {
                            self.status = RunStatus::Blocked;
                            self.write_run()?;
                            self.log_line("run blocked");
                            return Ok(RunStatus::Blocked);
                        }
                        // An edge whose budget was spent with `on_exhausted =
                        // "block"` has already recorded the run's status.
                        StepRun::Stopped(status) => return Ok(status),
                    }
                    continue;
                }

                // The deterministic summary writes one file in the issue folder
                // from the record the run already has; it runs inline like a
                // question or a merge, with no session and no worker.
                if step.kind == StepKind::Summary {
                    if !jobs.is_empty() {
                        break;
                    }
                    match self.run_step(&step, task.as_ref())? {
                        StepRun::Done => {
                            ran = true;
                            self.mark_done(&step, task.as_ref());
                            issue = Issue::open(&self.issue)?;
                        }
                        StepRun::Blocked => {
                            self.status = RunStatus::Blocked;
                            self.write_run()?;
                            self.log_line("run blocked");
                            return Ok(RunStatus::Blocked);
                        }
                        StepRun::Stopped(status) => return Ok(status),
                        // The engine-written report has no question and no edge
                        // to take; these arms keep the match exhaustive.
                        StepRun::Waiting(_) | StepRun::Looped => {
                            ran = true;
                            issue = Issue::open(&self.issue)?;
                        }
                    }
                    continue;
                }

                // A merge step is a barrier: it runs alone, and nothing starts
                // while it does. The merge queue refuses a dirty checkout, and
                // every step writes `run.md` into it.
                if step.kind == StepKind::Merge {
                    if !jobs.is_empty() {
                        break;
                    }
                    match self.run_step(&step, task.as_ref())? {
                        StepRun::Done => {}
                        StepRun::Waiting(question) => {
                            // The merge's named step asked a person: the repair
                            // already names the question, and the record says
                            // `waiting` so the answer reaches the next merge
                            // attempt (ADR-0025).
                            self.note = Some(format!("waiting on {}", question.display()));
                            self.status = RunStatus::Waiting;
                            self.write_run()?;
                            self.log_line("run waiting on a question");
                            return Ok(RunStatus::Waiting);
                        }
                        StepRun::Blocked => {
                            // An inline harness step that found the door
                            // unavailable is a wait, not the merge's failure:
                            // no attempt row, repair or edge was recorded.
                            if let Some(error) = self.inline_door_wait.take() {
                                let reason = door_unavailable_reason(&error)
                                    .unwrap_or("the warp-agent door is unavailable");
                                self.log_line(&format!(
                                    "run waiting for the warp-agent door: {reason}"
                                ));
                                self.write_run()?;
                                return Ok(RunStatus::Waiting);
                            }
                            self.status = RunStatus::Blocked;
                            self.write_run()?;
                            self.log_line("run blocked");
                            return Ok(RunStatus::Blocked);
                        }
                        StepRun::Stopped(status) => return Ok(status),
                        // The merge's named repair step took an edge back to a
                        // target: the work went back, so the merge is not done
                        // for this task and must not be marked so.
                        StepRun::Looped => {
                            ran = true;
                            issue = Issue::open(&self.issue)?;
                            continue;
                        }
                    }
                    ran = true;
                    self.mark_done(&step, task.as_ref());
                    issue = Issue::open(&self.issue)?;
                    continue;
                }

                // Two steps that would run in the same folder never run
                // together: a non-per-task step measures the repository root,
                // and two sessions in one checkout would fight over the index.
                //
                // The cleanup is the one engine step that does not run in the
                // checkout at all: it takes the worktrees folder as its place,
                // which is what lets it run in the same wave as the summary.
                // Capacity before place: `step_workdir` creates a worktree,
                // and a pass that built one for every ready task before
                // checking `max_parallel` spent a `git worktree add` on work
                // that was not going to start this wave.
                if jobs.len() >= self.max_parallel() {
                    continue;
                }
                // Two tasks that name the same file in their `Files:` lists
                // never run together, even when their worktrees are separate:
                // each would edit its own copy and the second merge would
                // conflict. The candidate waits for the next pass, after the
                // task it overlaps has finished (the spec-kit `[P]` rule,
                // decided by the engine instead of by the plan).
                if let Some(candidate) = task.as_ref()
                    && jobs.iter().any(|job| {
                        job.task.as_ref().is_some_and(|running| {
                            running.number != candidate.number
                                && crate::artifact::files_overlap(&running.files, &candidate.files)
                        })
                    })
                {
                    continue;
                }
                let workdir = if step.kind == StepKind::Cleanup {
                    self.workdir.join(".worktrees")
                } else {
                    self.step_workdir(&step, task.as_ref())?
                };
                if busy.contains(&workdir) {
                    continue;
                }
                busy.insert(workdir.clone());
                let key = (step.id.clone(), task.as_ref().map(|task| task.number));
                let attempt = self
                    .attempts
                    .get(&key)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(1);
                let work = match step.kind {
                    StepKind::Gate => {
                        // A gate step carries its own command (ADR-0015); its
                        // `cwd` is relative to the tree the step measures, so it
                        // is resolved here, where that tree is known.
                        let mut gate = self.gate_for(&step)?;
                        if gate.cwd.is_relative() {
                            gate.cwd = workdir.join(&gate.cwd);
                        }
                        StepWork::Gate { gate }
                    }
                    StepKind::Cleanup => {
                        // Only a task that landed is a task to clean up: a task
                        // the run did not resolve still has work in it.
                        let tasks: Vec<Task> = issue
                            .tasks()
                            .iter()
                            .filter(|task| self.task_merge_git_verified(task))
                            .cloned()
                            .collect();
                        StepWork::Cleanup {
                            repo: self.repo.clone().ok_or_else(|| {
                                Error::Run(format!(
                                    "cleanup step `{}` needs a repository in the runner config",
                                    step.id
                                ))
                            })?,
                            tasks,
                        }
                    }
                    _ => {
                        // A session that asked on an earlier pass reads the
                        // answer through its prompt; consuming it first is
                        // what makes the prompt's input block find it.
                        self.consume_answer(&step, task.as_ref())?;
                        // The `AGENTS.md` limit (K09) is checked before the
                        // session starts, in the tree the session works in.
                        if let Some(reason) = agents_limit_exceeded(&workdir) {
                            let failure = Failure {
                                outcome: FailureOutcome::Blocked,
                                summary: reason,
                                detail: None,
                            };
                            self.register_failure(
                                &step,
                                task.as_ref(),
                                attempt,
                                &failure,
                                Retry::Never,
                            )?;
                            self.status = RunStatus::Blocked;
                            self.write_run()?;
                            self.log_line("run blocked");
                            return Ok(RunStatus::Blocked);
                        }
                        StepWork::Harness {
                            prompt: self.prompt(&step, task.as_ref())?,
                        }
                    }
                };
                jobs.push(StepJob {
                    step,
                    task,
                    attempt,
                    workdir,
                    work,
                });
            }

            // A run can have no runnable work while it is still stopped at a
            // boundary: every ready session is waiting on an open question, or
            // the graph has a per-task step with no task it may start. The
            // control value is still a person's request — abandoning a waiting
            // session or a stalled run must record the status instead of
            // reporting the wait or the stall again. Check it against the
            // waiting step (or the first candidate) so the log names what the
            // run was about to do; an ordinary reading (Continue) changes
            // nothing.
            let all_done = self
                .workflow
                .steps
                .iter()
                .filter(|step| step.enabled)
                .all(|step| self.done.contains(&step.id));
            if !had_runnable && jobs.is_empty() && !all_done {
                let boundary = waiting_on_session.first().cloned().or_else(|| {
                    candidates
                        .first()
                        .and_then(|id| self.workflow.step(id))
                        .cloned()
                        .map(|step| (step, None))
                });
                if let Some((step, task)) = boundary {
                    if let Some(status) = self.control_at_boundary(&step, task.as_ref())? {
                        return Ok(status);
                    }
                } else if let Some(status) = self.stop_at_boundary("the step boundary")? {
                    return Ok(status);
                }
            }

            if !jobs.is_empty() {
                ran = true;
                if let Some(status) = self.dispatch(jobs)? {
                    return Ok(status);
                }
                issue = Issue::open(&self.issue)?;
            }

            let finished = self.graph_done(&issue);
            // A disabled step never runs, so it is never finished: only the
            // enabled steps decide whether the run is over.
            if self
                .workflow
                .steps
                .iter()
                .filter(|step| step.enabled)
                .all(|step| finished.contains(&step.id))
            {
                self.status = RunStatus::Done;
                self.note = None;
                // The closing record — the last `run.md`, the summary and the
                // cleanup's own notes — is part of the run, not a leftover for
                // the next one to commit. Only the issue folder is staged, as
                // at every other engine commit.
                // The commit is an obligation: the marker is written first and
                // cleared only after the commit succeeds (ADR-0032), so a
                // failed close is not reported as a finished run.
                if let Err(error) = self.commit_obligation(PendingCommit::Done) {
                    self.status = RunStatus::Blocked;
                    self.note = Some(format!("the closing commit could not be recorded: {error}"));
                    let _ = self.write_run();
                    self.log_line(&format!(
                        "run closing commit failed; the run is not closed: {error}"
                    ));
                    return Ok(RunStatus::Blocked);
                }
                self.log_line("run done");
                return Ok(RunStatus::Done);
            }
            if !ran {
                // An open question is a person's turn, not a stall: report
                // `waiting` — and write it — once nothing else in the graph
                // can advance.
                if let Some(path) = self.pending_questions.values().next().cloned() {
                    self.note = Some(format!("waiting on {}", path.display()));
                    self.status = RunStatus::Waiting;
                    self.write_run()?;
                    self.log_line("run waiting on a question");
                    return Ok(RunStatus::Waiting);
                }
                // A harness session's question is the same turn: no step
                // dispatched, no question step in `pending_questions`, and the
                // person still owes an answer.
                if let Some(path) = self.waiting_session_question(&issue)? {
                    self.note = Some(format!("waiting on {}", path.display()));
                    self.status = RunStatus::Waiting;
                    self.write_run()?;
                    self.log_line("run waiting on a question");
                    return Ok(RunStatus::Waiting);
                }
                let reason = self.stall_reason(&issue);
                self.note = Some(reason.clone());
                self.status = RunStatus::Blocked;
                self.write_run()?;
                self.log_line(&format!("run blocked: {reason}"));
                return Ok(RunStatus::Blocked);
            }
        }
    }

    /// Run `jobs` at once, each on its own thread with its own harness, and
    /// apply each report on this thread the moment its worker sends it.
    ///
    /// The worker does the session and nothing else: it writes no issue-folder
    /// file, so the scheduler stays the only writer. A harness that cannot be
    /// built or a session that fails comes back as a report, not as an error
    /// that would abandon the other steps in flight.
    ///
    /// A report is applied when it lands, not when the slowest job of the pass
    /// lands. Two tasks' sessions run beside each other and finish minutes
    /// apart, so a pass that waited for both would keep `run.md` silent about
    /// the one that is done — and keep naming it in `running:` — for as long
    /// as its sibling worked. The row, the `mark_done` and the shortened
    /// `running:` are what a screen reads; each must arrive with the report.
    ///
    /// Every report is applied even when an earlier one stops the run: a step
    /// that finished beside the failing one still gets its row and its
    /// `mark_done`, and the first stopping status is what comes back once every
    /// worker has been joined.
    ///
    /// A worker that could not be started, or one that panicked, is still an
    /// error — but only after every handle already spawned has been joined: a
    /// dropped `JoinHandle` detaches its thread, and a detached worker keeps
    /// writing into the checkout after the run has reported the failure.
    pub(crate) fn dispatch(&mut self, jobs: Vec<StepJob>) -> Result<Option<RunStatus>> {
        let factory = self.harness_factory.clone();
        let (sender, receiver) = mpsc::channel();
        // Name the steps that are about to run before they start, so `run.md`
        // says what the engine is doing while a session works — a step can run
        // for minutes, and the record otherwise only changes when it finishes.
        // A per-task job names its task (`code@01`): two tasks' jobs of one
        // step sit in the same list, and a bare id would say "code, code".
        self.current_step = Some(
            jobs.iter()
                .map(|job| running_label(&job.step.id, job.task.as_ref().map(|task| task.number)))
                .collect::<Vec<_>>()
                .join(", "),
        );
        self.write_run()?;
        // Row boundary at which this batch went into flight: `sent-back` rows
        // appended at or after this index were written after these jobs were
        // dispatched (see `superseding_edge_sender`).
        let batch_row_floor = self.rows.len();
        // Record each job as a running attempt before its worker starts: the
        // canonical `steps/` file carries the real start time, and the worker's
        // progress slot adds the session id and last known state while the
        // session works. No `attempts/` archive is written for a running
        // attempt; the finished evidence replaces this file and is archived.
        let dispatch_started = timestamp(SystemTime::now());
        let mut running: Vec<RunningJob> = Vec::with_capacity(jobs.len());
        for job in &jobs {
            let task = job.task.as_ref().map(|task| task.number);
            let history = self.next_history_attempt(&job.step.id, task);
            let evidence = crate::evidence::StepEvidence {
                step: job.step.id.clone(),
                task,
                kind: super::session::step_kind_word(job.step.kind).to_owned(),
                attempt: job.attempt,
                round: Some(history),
                outcome: "running".to_owned(),
                started: dispatch_started.clone(),
                finished: String::new(),
                duration_ms: 0,
                waited_ms: None,
                command: match &job.work {
                    StepWork::Gate { gate } => Some(gate.command.clone()),
                    _ => None,
                },
                exit_code: None,
                session: None,
                agent: None,
                agent_requested: None,
                agent_fallback: None,
                commit: None,
                output: None,
                full_log: None,
                output_truncated: false,
                progress_status: Some(match job.work {
                    StepWork::Harness { .. } => "starting".to_owned(),
                    _ => "running".to_owned(),
                }),
                progress_at: Some(dispatch_started.clone()),
            };
            if let Err(error) = evidence.write_running(&self.issue) {
                self.log_line(&format!(
                    "running evidence for `{}` could not be written: {error}",
                    job.step.id
                ));
            }
            running.push(RunningJob {
                step: job.step.id.clone(),
                task,
                slot: Arc::new(Mutex::new(crate::harness::SessionProgress::default())),
                evidence,
            });
        }
        let mut handles = Vec::with_capacity(jobs.len());
        let mut spawn_error = None;
        for (index, job) in jobs.into_iter().enumerate() {
            let factory = Arc::clone(&factory);
            let issue = self.issue.clone();
            let sender = sender.clone();
            let progress_slot = Arc::clone(&running[index].slot);
            let spawned = std::thread::Builder::new()
                .name(format!("warp-flow-step-{}", job.step.id))
                .spawn(move || {
                    let started = timestamp(SystemTime::now());
                    let clock = Instant::now();
                    let mut evidence = AttemptEvidence {
                        started,
                        ..AttemptEvidence::default()
                    };
                    let mut gate_duration = None;
                    let failure_outcome = job.work.failure_outcome();
                    let (result, session, questions_before, artifact_before) = match job.work {
                        StepWork::Gate { gate } => {
                            evidence.command = Some(gate.command.clone());
                            let result = gate.run().map(|outcome| match outcome {
                                GateOutcome::Passed {
                                    took,
                                    tail,
                                    full,
                                    truncated,
                                } => {
                                    evidence.exit_code = Some(0);
                                    evidence.output = Some(tail);
                                    evidence.output_log = Some(full);
                                    evidence.output_truncated = truncated;
                                    gate_duration = Some(took.as_millis() as u64);
                                    StepOutcome::Done {
                                        wrote: Vec::new(),
                                        text: "passed".to_owned(),
                                    }
                                }
                                GateOutcome::Failed {
                                    code,
                                    tail,
                                    full,
                                    truncated,
                                    took,
                                } => {
                                    let reason = format!(
                                        "gate `{}` exited with code {code}\n{tail}",
                                        gate.name
                                    );
                                    evidence.exit_code = Some(code);
                                    evidence.output = Some(tail);
                                    evidence.output_log = Some(full);
                                    evidence.output_truncated = truncated;
                                    gate_duration = Some(took.as_millis() as u64);
                                    StepOutcome::Blocked { reason }
                                }
                                GateOutcome::TimedOut { took } => {
                                    gate_duration = Some(took.as_millis() as u64);
                                    StepOutcome::Blocked {
                                        reason: format!(
                                            "gate `{}` timed out after {took:?}",
                                            gate.name
                                        ),
                                    }
                                }
                            });
                            (result, None, None, None)
                        }
                        StepWork::Harness { prompt } => {
                            // The harness leaves its session here; the scheduler
                            // writes the file, because it is the issue folder's
                            // only writer.
                            let questions_before = crate::run::session::snapshot_questions(&issue);
                            let artifact_before = artifact_name_for(
                                &job.step,
                                job.task.as_ref().map(|task| task.number),
                            )
                            .and_then(|name| std::fs::read_to_string(issue.join(name)).ok());
                            let slot = Arc::new(Mutex::new(None));
                            let result = match factory.build() {
                                Ok(mut harness) => harness.run(&StepRequest {
                                    step: job.step.clone(),
                                    issue,
                                    workdir: job.workdir.clone(),
                                    prompt,
                                    task: job.task.as_ref().map(|task| task.number),
                                    attempt: job.attempt,
                                    session: Arc::clone(&slot),
                                    progress: Arc::clone(&progress_slot),
                                }),
                                Err(error) => Err(error),
                            };
                            let record = slot
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .take();
                            (result, record, Some(questions_before), artifact_before)
                        }
                        StepWork::Cleanup { repo, tasks } => {
                            let result = run_cleanup(&repo, &tasks);
                            // The run is over: its gate proofs must not let a
                            // later run skip gates against a stale cache.
                            crate::merge::clear_gate_cache(&repo);
                            (result, None, None, None)
                        }
                    };
                    evidence.finished = timestamp(SystemTime::now());
                    evidence.duration_ms =
                        gate_duration.unwrap_or_else(|| clock.elapsed().as_millis() as u64);
                    if let Some(record) = &session {
                        let id = record.session.trim();
                        if !id.is_empty() {
                            evidence.session = Some(id.to_owned());
                        }
                        evidence.agent = record.agent.clone();
                        if let Some(requested) = job.step.declared_agent()
                            && record.agent.as_deref() != Some(requested)
                        {
                            evidence.agent_requested = Some(requested.to_owned());
                            evidence.agent_fallback =
                                Some(crate::harness::AGENT_FALLBACK_NOT_INSTALLED.to_owned());
                        }
                    }
                    // The scheduler thread is the only writer, so a worker
                    // hands its report over rather than recording it. A closed
                    // channel means the scheduler has already stopped
                    // listening and there is nobody left to tell.
                    let _ = sender.send(StepReport {
                        step: job.step.id.clone(),
                        task: job.task.as_ref().map(|task| task.number),
                        attempt: job.attempt,
                        failure_outcome,
                        result,
                        session,
                        questions_before,
                        artifact_before,
                        evidence,
                    });
                });
            match spawned {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    spawn_error = Some(Error::Run(format!("cannot start a step worker: {error}")));
                    break;
                }
            }
        }
        // Every worker holds a clone; dropping the scheduler's own handle is
        // what lets `recv` see the last worker finish instead of waiting for a
        // report no thread will send.
        drop(sender);

        let expected = handles.len();
        let mut applied = 0;
        let mut stopped = None;
        let mut apply_error = None;
        while applied < expected {
            match receiver.recv_timeout(Duration::from_millis(150)) {
                Ok(report) => {
                    applied += 1;
                    // The job leaves `running:` before its row is written, so
                    // the write that records it as done is the one that stops
                    // naming it.
                    self.clear_running(&report.step, report.task);
                    if apply_error.is_some() {
                        // Keep draining: the remaining workers still have to be
                        // joined before the error can leave this function.
                        continue;
                    }
                    match self.apply_report(report, batch_row_floor) {
                        Ok(Some(status)) => {
                            // A blocking report outranks a wait: a run that
                            // cannot advance is not waiting on a person beside
                            // its failure.
                            if matches!(status, RunStatus::Blocked) || stopped.is_none() {
                                stopped = Some(status);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => apply_error = Some(error),
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // A session can work for minutes; refresh the running
                    // evidence when its harness observed something new so the
                    // screen shows the open session and its last known state.
                    self.refresh_running(&mut running);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // A worker died without reporting: a panic, caught below
                    // when its handle is joined.
                    break;
                }
            }
        }
        // Any job whose finished report was not applied (a spawn failure, a
        // panic, or an apply error that discarded later reports) must not leave
        // a "running" step evidence behind; a finished report has already
        // replaced its file with the real outcome.
        self.drop_unfinished_running(&running);
        let mut panicked = applied < expected;
        for handle in handles {
            if handle.join().is_err() {
                panicked = true;
            }
        }
        if let Some(error) = spawn_error {
            return self.fail_dispatch(error);
        }
        if let Some(error) = apply_error {
            return self.fail_dispatch(error);
        }
        if panicked {
            return self.fail_dispatch(Error::Run("a step worker panicked".to_owned()));
        }
        // Each report wrote its own status as it landed. When sibling reports
        // disagreed (one blocked, one waited on a question), the record's last
        // write can differ from the status this call returns; make `run.md`
        // and `self.status` agree with the status the run stops on.
        if let Some(status) = stopped
            && self.status != status
        {
            self.status = status;
            self.write_run()?;
        }
        Ok(stopped)
    }

    /// Refresh the running evidence of every job whose progress changed.
    ///
    /// The scheduler is the issue folder's only writer, so the worker's
    /// progress slot is polled here instead of written by the worker. Only a
    /// changed session id, state or observation time rewrites the file.
    fn refresh_running(&mut self, running: &mut [RunningJob]) {
        let issue = self.issue.clone();
        let mut errors = Vec::new();
        for job in running.iter_mut() {
            let snapshot = match job.slot.lock() {
                Ok(slot) => slot.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };
            let session = snapshot.session.trim().to_owned();
            let status = snapshot.status.trim().to_owned();
            let updated = snapshot.updated.trim().to_owned();
            let session_changed =
                !session.is_empty() && job.evidence.session.as_deref() != Some(session.as_str());
            let status_changed = !status.is_empty()
                && job.evidence.progress_status.as_deref() != Some(status.as_str());
            let updated_changed = !updated.is_empty()
                && job.evidence.progress_at.as_deref() != Some(updated.as_str());
            if !(session_changed || status_changed || updated_changed) {
                continue;
            }
            if session_changed {
                job.evidence.session = Some(session);
            }
            if status_changed {
                job.evidence.progress_status = Some(status);
            }
            if updated_changed {
                job.evidence.progress_at = Some(updated);
            }
            if let Err(error) = job.evidence.write_running(&issue) {
                errors.push(format!(
                    "running evidence for `{}` could not be written: {error}",
                    job.step
                ));
            }
        }
        for line in errors {
            self.log_line(&line);
        }
    }

    /// Remove any canonical evidence still marked `running` for a job that
    /// never reported its finish.
    ///
    /// A finished report already overwrote the file with the real outcome, so
    /// a file that still says `running` belongs to a worker that spawned,
    /// panicked or was never applied; leaving it would show a stale live step.
    fn drop_unfinished_running(&mut self, running: &[RunningJob]) {
        for job in running {
            let path = crate::evidence::StepEvidence::path(&self.issue, &job.step, job.task);
            if let Ok(current) = crate::evidence::StepEvidence::read(&path)
                && current.outcome == "running"
                && let Err(error) = fs::remove_file(&path)
            {
                self.log_line(&format!(
                    "stale running evidence `{}` could not be removed: {error}",
                    path.display()
                ));
            }
        }
    }

    /// Record a dispatch failure in `run.md` before returning it.
    ///
    /// `running:` names what is in flight; once a worker could not start, a
    /// worker died, or a report could not be applied, nothing from that pass
    /// is in flight any more. The record says `blocked` with the error as its
    /// stop note instead of keeping a dead worker's name under `running:`.
    fn fail_dispatch(&mut self, error: Error) -> Result<Option<RunStatus>> {
        self.current_step = None;
        self.status = RunStatus::Blocked;
        self.note = Some(error.to_string());
        self.write_run()?;
        self.log_line(&format!("run blocked: {error}"));
        Err(error)
    }

    /// Apply one worker's report on the scheduler thread.
    ///
    /// `Some(status)` means the run stops here: a failure that spent its
    /// attempt budget blocks the run, and everything still in flight has
    /// already been joined by [`Runner::dispatch`], so nothing is left running.
    ///
    /// A step that declares a rework edge is judged by its artifact before its
    /// report is applied (ADR-0016): `done` alone does not mean the work is
    /// ready, because the session may have sent it back to an earlier step.
    /// `batch_floor` is `self.rows.len()` when the batch this report belongs to
    /// was dispatched; rows from that index on are reports of this same batch.
    pub(crate) fn apply_report(
        &mut self,
        report: StepReport,
        batch_floor: usize,
    ) -> Result<Option<RunStatus>> {
        let Some(step) = self.workflow.step(&report.step).cloned() else {
            return Ok(None);
        };
        let history = self.next_history_attempt(&step.id, report.task);
        // A session's transcript is written here, on the scheduler thread,
        // before the report moves the record: the worker may not have been
        // able to open a session at all, and a failed attempt's transcript is
        // what the next one reads.
        if let Some(session) = &report.session {
            self.write_session(&step, report.task, report.attempt, history, session);
        }
        // A door that is unavailable before a session exists is not the
        // step's failure: the run waits for warp-agent to return, with no
        // attempt row, no repair, no edge and no budget spent (ADR-0011).
        if let Err(error) = &report.result
            && let Some(reason) = door_unavailable_reason(error)
        {
            let label = match report.task {
                Some(number) => format!("{}/{:02}", step.id, number),
                None => step.id.clone(),
            };
            self.note = Some(format!("waiting for the warp-agent door: {reason}"));
            self.status = RunStatus::Waiting;
            self.door_wait = true;
            self.write_run()?;
            self.log_line(&format!(
                "{label}: waiting for the warp-agent door: {reason}"
            ));
            return Ok(Some(RunStatus::Waiting));
        }
        // The attempt's evidence is written before the record moves: it
        // belongs to the attempt the worker just finished, whether the edge
        // below sends the work back or the step stays done. A step that asked
        // a question rewrites it as `waiting` once the ask is confirmed.
        let evidence_outcome = match (&report.result, step.kind) {
            (Ok(StepOutcome::Done { .. }), StepKind::Gate) => "passed",
            (Ok(StepOutcome::Done { .. }), _) => "done",
            (Ok(StepOutcome::Blocked { .. }), StepKind::Harness) => "blocked",
            (Ok(StepOutcome::Blocked { .. }), _) => "failed",
            (Err(_), StepKind::Harness) => "blocked",
            (Err(_), _) => "failed",
        };
        self.write_evidence(
            &step,
            report.task,
            report.attempt,
            history,
            evidence_outcome,
            &report.evidence,
        );
        self.archive_artifact(
            &step,
            report.task,
            history,
            report.artifact_before.as_deref(),
        );
        // A per-task report that names no task, or names one whose file has
        // gone, cannot be applied to the graph: marking the step done without
        // a task would open every join above it. The report blocks instead.
        if step.per_task && report.task.is_none() {
            let failure = Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` is per task, but its report names no task",
                    step.id
                ),
                detail: None,
            };
            return self.block_report(&step, None, report.attempt, failure);
        }
        let task = match report.task {
            None => None,
            Some(number) => {
                let opened = Issue::open(&self.issue).and_then(|issue| {
                    issue.task(number).cloned().ok_or_else(|| {
                        Error::Run(format!(
                            "task {number:02} is not in `{}`",
                            self.issue.display()
                        ))
                    })
                });
                match opened {
                    Ok(task) => Some(task),
                    Err(error) => {
                        let failure = Failure {
                            outcome: FailureOutcome::Blocked,
                            summary: format!(
                                "step `{}` reported on task {number:02}, but its task file \
                                 cannot be read: {error}",
                                step.id
                            ),
                            detail: None,
                        };
                        return self.block_report(&step, None, report.attempt, failure);
                    }
                }
            }
        };
        // A dispatched session that wrote a question is waiting, not done: the
        // answer arrives in the file, and the step is not marked (ADR-0025).
        // Only a report that claims Done can have asked — a blocked session is
        // a failure its repair describes.
        if step.kind == StepKind::Harness && matches!(report.result, Ok(StepOutcome::Done { .. })) {
            match self.open_question_from(&step, task.as_ref(), report.questions_before.as_ref()) {
                Ok(Some(path)) => {
                    if let Err(error) = self.adopt_question(&step, task.as_ref(), &path) {
                        let failure = Failure {
                            outcome: FailureOutcome::Blocked,
                            summary: format!(
                                "a question written by `{}` could not be bound to the run: \
                                 {error}",
                                step.id
                            ),
                            detail: None,
                        };
                        return self.register_ask_failure(
                            &step,
                            task.as_ref(),
                            report.task,
                            report.attempt,
                            history,
                            &failure,
                            &report.evidence,
                        );
                    }
                    self.record_row(&step, task.as_ref(), report.attempt, "waiting")?;
                    self.write_evidence(
                        &step,
                        report.task,
                        report.attempt,
                        history,
                        "waiting",
                        &report.evidence,
                    );
                    self.note = Some(format!("waiting on {}", path.display()));
                    self.status = RunStatus::Waiting;
                    self.write_run()?;
                    let line = format!(
                        "{} attempt {}: waiting on {}",
                        step_label(&step, task.as_ref()),
                        report.attempt,
                        path.display()
                    );
                    self.log_line(&line);
                    return Ok(Some(RunStatus::Waiting));
                }
                Ok(None) => {}
                Err(error) => {
                    let failure = Failure {
                        outcome: FailureOutcome::Blocked,
                        summary: format!(
                            "a question written by `{}` could not be read: {error}",
                            step.id
                        ),
                        detail: None,
                    };
                    return self.register_ask_failure(
                        &step,
                        task.as_ref(),
                        report.task,
                        report.attempt,
                        history,
                        &failure,
                        &report.evidence,
                    );
                }
            }
        }
        // The verdict is read only where a step declares a verdict edge: it is
        // the one place a session's own judgement moves the run, and it moves
        // it through a declared file, never through the report's prose. The
        // reading itself is `verdict_decision`, shared with the inline path a
        // merge's turn takes, so the two cannot diverge.
        let mut verdict = None;
        let mut refused = None;
        if matches!(report.result, Ok(StepOutcome::Done { .. })) {
            let decision =
                self.verdict_decision(&step, task.as_ref(), report.artifact_before.as_deref());
            verdict = decision.trigger;
            refused = decision.failure;
        }
        // A gate's exit code is the other trigger the engine reads from a
        // status rather than prose. A dispatched gate reports a failed command
        // as `Blocked`, so the step's kind is what says which trigger that is:
        // for a gate it is the exit code, for a harness it is the session's own
        // admission that it could not finish. A gate that exits zero raises
        // `gate_passed`, its other half.
        //
        // A transport or spawn error is neither: `Err` is the engine's own
        // boundary failing (the door dropped, a gate command could not start),
        // not a report the step made. It becomes a failed attempt with its
        // repair, and it fires no edge — a `blocked` edge is for a session
        // that completed and said so, and `gate_failed` is for an exit code.
        let mcp_refusal = matches!(&report.result, Err(error) if mcp_disable_refusal(error));
        let raised = match &report.result {
            Ok(StepOutcome::Done { .. }) => {
                if step.kind == StepKind::Gate {
                    Some(Trigger::GatePassed)
                } else {
                    verdict
                }
            }
            Ok(StepOutcome::Blocked { .. }) => Some(if step.kind == StepKind::Gate {
                Trigger::GateFailed
            } else {
                Trigger::Blocked
            }),
            Err(_) => None,
        };
        let failure = match report.result {
            Ok(StepOutcome::Done { .. }) => refused,
            Ok(StepOutcome::Blocked { reason }) => Some(Failure {
                outcome: report.failure_outcome,
                summary: reason,
                detail: None,
            }),
            Err(error) => Some(Failure {
                outcome: report.failure_outcome,
                summary: error.to_string(),
                detail: None,
            }),
        };
        if let Some(trigger) = raised
            && let Some(edge) = step.edges.iter().find(|edge| edge.when == trigger)
        {
            // A gate's tail, or a session's reason for blocking, is the
            // findings the target needs; `take_edge` writes that repair (when
            // the edge is taken or blocked) or keeps the failure as the step's
            // ordinary failed attempt when `continue` leaves it in force.
            match self.take_edge(
                &step,
                edge,
                task.as_ref(),
                report.attempt,
                EdgeSource {
                    failure: failure.as_ref(),
                    answer: None,
                },
            )? {
                EdgeOutcome::Looped | EdgeOutcome::Failed { blocked: false } => {
                    return Ok(None);
                }
                // The edge's budget is spent with `continue` on a success
                // trigger: the ordinary success below records the row.
                EdgeOutcome::Succeeded => {}
                EdgeOutcome::Failed { blocked: true } => {
                    self.status = RunStatus::Blocked;
                    self.write_run()?;
                    self.log_line("run blocked");
                    return Ok(Some(RunStatus::Blocked));
                }
                EdgeOutcome::Stopped(status) => return Ok(Some(status)),
            }
        }
        // A job that started before an edge of this same batch sent its span
        // back must not re-satisfy that span with a late `done` report, whatever
        // order the batch's reports landed in. Its result is still written for
        // audit under a non-success `stale` outcome, which replay also refuses
        // to count as completing the step.
        if failure.is_none()
            && let Some(sender) = self.superseding_edge_sender(&step, report.task, batch_floor)
        {
            self.attempts
                .insert((step.id.clone(), report.task), report.attempt);
            self.write_evidence(
                &step,
                report.task,
                report.attempt,
                history,
                "stale",
                &report.evidence,
            );
            self.record_row(&step, task.as_ref(), report.attempt, "stale")?;
            let line = format!(
                "{} attempt {}: finished after `{sender}` sent the work back; result kept \
                 for audit, step is not done",
                step_label(&step, task.as_ref()),
                report.attempt
            );
            self.log_line(&line);
            return Ok(None);
        }
        let key = (step.id.clone(), report.task);
        self.attempts.insert(key, report.attempt);
        match failure {
            None => {
                let outcome = if step.kind == StepKind::Gate {
                    "passed"
                } else {
                    "done"
                };
                self.record_row(&step, task.as_ref(), report.attempt, outcome)?;
                let label = step_label(&step, task.as_ref());
                self.log_line(&format!("{label} attempt {}: {outcome}", report.attempt));
                self.mark_done(&step, task.as_ref());
                // The gate cache (K14): remember the tree a per-task gate
                // passed on, so the merge can skip re-running the task's gates
                // when its rebase leaves that tree unchanged.
                if step.kind == StepKind::Gate
                    && step.per_task
                    && let Some(task) = task.as_ref()
                    && let Some(repo) = self.repo.clone()
                    && let Ok(worktree) = self.worktree(task)
                    && let Ok(tree) = crate::merge::tree_of(&worktree.path)
                    && let Ok(gate) = self.gate_for(&step)
                {
                    let _ = crate::merge::record_gate_passed(
                        &repo,
                        task.number,
                        &tree,
                        self.workflow.revision,
                        &gate,
                    );
                }
                Ok(None)
            }
            Some(failure) => {
                // A failed per-task gate invalidates the gate cache (K14): an
                // earlier gate of the chain may have recorded this same tree.
                if step.kind == StepKind::Gate
                    && step.per_task
                    && let Some(task) = task.as_ref()
                    && let Some(repo) = self.repo.as_ref()
                {
                    crate::merge::clear_gate_tree(repo, task.number);
                }
                if self.register_failure(
                    &step,
                    task.as_ref(),
                    report.attempt,
                    &failure,
                    if mcp_refusal {
                        Retry::Never
                    } else {
                        Retry::WhileBudget
                    },
                )? {
                    self.status = RunStatus::Blocked;
                    self.write_run()?;
                    self.log_line("run blocked");
                    return Ok(Some(RunStatus::Blocked));
                }
                Ok(None)
            }
        }
    }

    /// Register a report the engine cannot apply and stop the run there.
    ///
    /// The failure is written like any other: a repair a person can read and a
    /// `blocked` row in `run.md`. It is never retried inside the run, because
    /// the report is already gone.
    pub(crate) fn block_report(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
        failure: Failure,
    ) -> Result<Option<RunStatus>> {
        self.register_failure(step, task, attempt, &failure, Retry::Never)?;
        self.status = RunStatus::Blocked;
        self.write_run()?;
        self.log_line("run blocked");
        Ok(Some(RunStatus::Blocked))
    }

    /// Register a dispatched ask read/bind failure like any other failed
    /// attempt: retry while the step's attempt budget lasts, block when it is
    /// spent, and leave no `done` evidence or stale `running:` behind.
    fn register_ask_failure(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        task_number: Option<u32>,
        attempt: u32,
        history: u32,
        failure: &Failure,
        evidence: &AttemptEvidence,
    ) -> Result<Option<RunStatus>> {
        self.clear_running(&step.id, task_number);
        self.write_evidence(
            step,
            task_number,
            attempt,
            history,
            failure.outcome.as_str(),
            evidence,
        );
        self.attempts
            .insert((step.id.clone(), task_number), attempt);
        if self.register_failure(step, task, attempt, failure, Retry::WhileBudget)? {
            self.status = RunStatus::Blocked;
            self.write_run()?;
            self.log_line("run blocked");
            return Ok(Some(RunStatus::Blocked));
        }
        Ok(None)
    }

    /// Find a `sent-back` row written since `batch_floor` (this batch) whose
    /// un-completed span cleared `step` for `task`, matching the exact scope
    /// `take_edge` and `replay_run_with_trust` apply.
    fn superseding_edge_sender(
        &self,
        step: &Step,
        task: Option<u32>,
        batch_floor: usize,
    ) -> Option<String> {
        for line in self.rows.iter().skip(batch_floor) {
            let Some(row) = LogRow::parse(line) else {
                continue;
            };
            let Some(target) = row
                .outcome
                .strip_prefix("sent-back:")
                .and_then(|key| key.split(':').next())
            else {
                continue;
            };
            let Some(sender_step) = self.workflow.step(&row.step) else {
                continue;
            };
            let span_task = if sender_step.per_task {
                let Some(number) = row.task else {
                    continue;
                };
                Some(number)
            } else if row.task.is_none() {
                None
            } else {
                continue;
            };
            let span = self.workflow.edge_span(&row.step, target);
            if !span.iter().any(|id| id == &step.id) {
                continue;
            }
            let removed = if step.per_task {
                span_task.map_or(true, |number| Some(number) == task)
            } else {
                true
            };
            if removed {
                return Some(row.step);
            }
        }
        None
    }

    /// Run one step's attempts, writing rows and repairs, until it passes.
    pub(crate) fn run_step(&mut self, step: &Step, task: Option<&Task>) -> Result<StepRun> {
        let label = step_label(step, task);
        let started = timestamp(SystemTime::now());
        let clock = Instant::now();
        // Record which step is running before the first attempt, so the run
        // strip names it while its session works — a step can run for minutes
        // and `run.md` otherwise only changes when it finishes.
        self.current_step = Some(running_label(&step.id, task.map(|task| task.number)));
        self.write_run()?;
        let outcome = self.run_step_inner(step, task, &label);
        // The step has returned, whatever it said: nothing of it is in flight,
        // and a record that kept naming it would describe a run that is not
        // the one on disk.
        self.clear_running(&step.id, task.map(|task| task.number));
        match outcome {
            Ok(outcome) => {
                self.write_run()?;
                // A PR wait is not an attempt: it records no failure and keeps
                // no attempt evidence until the PR merges or a real failure
                // blocks the turn (ADR-0035).
                if step.kind == StepKind::Merge && !self.pr_waiting {
                    self.record_merge_evidence(step, task, &started, &clock, &outcome);
                }
                Ok(outcome)
            }
            Err(error) => {
                // An inline attempt that fails at the engine boundary is still
                // a stop the record must describe: no dead worker stays under
                // `running:` and the status says the run failed at this step.
                self.status = RunStatus::Blocked;
                self.note = Some(error.to_string());
                let _ = self.write_run();
                if step.kind == StepKind::Merge {
                    self.record_merge_evidence(step, task, &started, &clock, &StepRun::Blocked);
                }
                Err(error)
            }
        }
    }

    /// Record one merge turn's evidence after it returns, using the task's
    /// freshly written `**Merged:**` reference as the landed commit.
    fn record_merge_evidence(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        started: &str,
        clock: &Instant,
        outcome: &StepRun,
    ) {
        let Some(task) = task else {
            return;
        };
        let outcome_word = match outcome {
            StepRun::Done => "merged",
            StepRun::Waiting(_) => "waiting",
            StepRun::Blocked if self.pr_waiting => "waiting",
            StepRun::Blocked | StepRun::Looped | StepRun::Stopped(_) => "failed",
        };
        let attempt = self
            .attempts
            .get(&(step.id.clone(), Some(task.number)))
            .copied()
            .unwrap_or(1);
        let commit = Issue::open(&self.issue)
            .ok()
            .and_then(|issue| issue.task(task.number).cloned())
            .and_then(|task| task.merged);
        let mut evidence = AttemptEvidence {
            started: started.to_owned(),
            commit,
            ..AttemptEvidence::default()
        };
        let history = self.next_history_attempt(&step.id, Some(task.number));
        self.write_inline_evidence(
            step,
            Some(task.number),
            attempt,
            history,
            outcome_word,
            clock,
            &mut evidence,
            None,
        );
    }

    /// Run one step's attempts with `running:` already naming it.
    pub(crate) fn run_step_inner(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        label: &str,
    ) -> Result<StepRun> {
        match step.kind {
            StepKind::Question => {
                // A held result is a durable stop, not a question to ask
                // again: the answer was consumed when it was recorded and no
                // new question may be opened until a later approval clears the
                // marker. Without this guard a resume would write a second
                // question (and cleanup still could not start).
                if self.held_result
                    && self
                        .workflow
                        .result_gate()
                        .is_some_and(|gate| gate.id == step.id)
                {
                    self.note = Some(format!(
                        "result held at `{}`; approve the held result to continue to cleanup",
                        step.id
                    ));
                    return Ok(StepRun::Blocked);
                }
                // A resumed run must not ask again what a person already
                // answered; the answer is in the question file, not in run.md.
                // Require the engine's own waiting row: a pre-planted answered
                // file is not an answer to a question this run asked.
                if let Some(path) = self.answered_waiting_question(step, task)? {
                    let shape = QuestionShape::of(step)?;
                    let answer = self.answer_of(step, task)?;
                    if shape.ask.is_typed() {
                        // ADR-0034: a typed question accepts only an answer of
                        // its declared shape. A missing, empty, unknown or
                        // repeated answer blocks the run with a repair naming
                        // the shape and options; it is never permission.
                        let accepted = validate_typed_answer(&shape, answer.as_deref());
                        self.record_question_evidence(
                            step,
                            task,
                            &path,
                            if accepted.is_ok() { "done" } else { "answered" },
                            false,
                        );
                        match accepted {
                            Ok(accepted) => {
                                self.mark_question_consumed(&path)?;
                                self.record_row(step, task, 1, "done")?;
                                if self
                                    .workflow
                                    .result_gate()
                                    .is_some_and(|gate| gate.id == step.id)
                                {
                                    self.refresh_summary()?;
                                }
                                let line =
                                    format!("{label}: answered `{accepted}` by {}", path.display());
                                self.log_line(&line);
                                return Ok(StepRun::Done);
                            }
                            Err(reason) => {
                                let (summary, detail) = match answer.as_deref() {
                                    Some(value) => (
                                        format!(
                                            "question `{}` was answered `{}`, which is not a \
                                             valid `{}` answer",
                                            step.id,
                                            short_answer(value),
                                            shape.ask.as_str()
                                        ),
                                        format!(
                                            "{reason}. Write a valid answer into `{}` and \
                                             resume the run.",
                                            path.display()
                                        ),
                                    ),
                                    None => (
                                        format!(
                                            "question `{}` is marked answered but carries no \
                                             `answer:` value",
                                            step.id
                                        ),
                                        format!(
                                            "{reason}. Write the answer into `{}` and resume \
                                             the run.",
                                            path.display()
                                        ),
                                    ),
                                };
                                let failure = Failure {
                                    outcome: FailureOutcome::Blocked,
                                    summary,
                                    detail: Some(detail),
                                };
                                self.reopen_question_for_answer(&path)?;
                                self.register_failure(step, task, 1, &failure, Retry::Never)?;
                                return Ok(StepRun::Blocked);
                            }
                        }
                    }
                    // The answer is read, not only noticed: an `answer_no` edge
                    // is what lets a rejected plan send the work back to the
                    // step that wrote it (ADR-0023).
                    let word = answer.as_deref().map(Self::answer_word);
                    let answered_outcome = match word {
                        Some(AnswerWord::Yes) => "done",
                        Some(AnswerWord::No) => "no",
                        Some(AnswerWord::Other) | None => "answered",
                    };
                    self.record_question_evidence(step, task, &path, answered_outcome, false);
                    let raised = match word {
                        Some(AnswerWord::Yes) => Some(Trigger::AnswerYes),
                        Some(AnswerWord::No) => Some(Trigger::AnswerNo),
                        Some(AnswerWord::Other) | None => None,
                    };
                    if let Some(trigger) = raised
                        && let Some(edge) = step.edges.iter().find(|edge| edge.when == trigger)
                    {
                        let line = format!(
                            "{label}: answered `{}` by {}",
                            answer.as_deref().unwrap_or(""),
                            path.display()
                        );
                        self.log_line(&line);
                        match self.take_edge(
                            step,
                            edge,
                            task,
                            1,
                            EdgeSource {
                                failure: None,
                                answer: answer.as_deref(),
                            },
                        )? {
                            EdgeOutcome::Looped => return Ok(StepRun::Looped),
                            EdgeOutcome::Stopped(status) => {
                                return Ok(StepRun::Stopped(status));
                            }
                            // A rejection whose `answer_no` edge is spent with
                            // `continue` stops the run; the repair already
                            // names the rejection and the spent budget.
                            EdgeOutcome::Failed { .. } => return Ok(StepRun::Blocked),
                            // A yes whose `answer_yes` edge is spent with
                            // `continue` is still a yes: fall through to the
                            // ordinary approval below.
                            EdgeOutcome::Succeeded => {}
                        }
                    }
                    // Only a yes may fall through to approval. A no with no
                    // `answer_no` edge used to be recorded as `done`, which
                    // read a rejection as permission; a word the engine does
                    // not recognise is not permission either. Both stop the
                    // run with a repair that says what the graph is missing.
                    if word == Some(AnswerWord::Yes) {
                        // The yes has been acted on: consume it so a later
                        // rework round asks this gate again instead of reading
                        // the same approval a second time.
                        self.mark_question_consumed(&path)?;
                        self.record_row(step, task, 1, "done")?;
                        // The closing report was written before this gate's
                        // question existed, so it could list only the earlier
                        // approvals. Refresh it while the branches it describes
                        // still exist: the committed summary then records this
                        // yes too, and the run has not passed the gate until
                        // both approvals are in the record.
                        if self
                            .workflow
                            .result_gate()
                            .is_some_and(|gate| gate.id == step.id)
                        {
                            self.refresh_summary()?;
                        }
                        let line = format!("{label}: answered by {}", path.display());
                        self.log_line(&line);
                        return Ok(StepRun::Done);
                    }
                    // A `no` at the result gate (a question with no
                    // `answer_no` edge, which is how the canonical
                    // `approve-result` is declared) is not a graph error and
                    // never permission: the result is held durably, the
                    // question is consumed, and the run blocks with cleanup
                    // still waiting for a later approval. Every other question
                    // keeps the missing-edge block below; an approve-plan `no`
                    // still names its missing edge.
                    if word == Some(AnswerWord::No)
                        && self
                            .workflow
                            .result_gate()
                            .is_some_and(|gate| gate.id == step.id)
                        && !step.edges.iter().any(|edge| edge.when == Trigger::AnswerNo)
                    {
                        self.mark_question_consumed(&path)?;
                        self.held_result = true;
                        self.status = RunStatus::Blocked;
                        self.note = Some(format!(
                            "result held at `{}`; approve the held result to continue to cleanup",
                            step.id
                        ));
                        self.record_row(step, task, 1, "held")?;
                        let line = format!(
                            "{label}: answered `no` by {}; result held for a later approval",
                            path.display()
                        );
                        self.log_line(&line);
                        return Ok(StepRun::Blocked);
                    }
                    let (summary, detail) = match (word, answer.as_deref()) {
                        (Some(AnswerWord::No), _) => (
                            format!(
                                "question `{}` was answered `no`, but the graph has no \
                                 `answer_no` edge saying where the rejected work goes",
                                step.id
                            ),
                            format!(
                                "The pinned flow is fixed for this run — editing its `edges` \
                                 here cannot apply (`pin_hash` refuses a changed pin). Answer \
                                 `yes` into `{}` and resume the run to approve, or abandon \
                                 this run and start a new run with an `answer_no` edge on `{}`.",
                                path.display(),
                                step.id
                            ),
                        ),
                        (Some(AnswerWord::Other), Some(answer)) => (
                            format!(
                                "question `{}` was answered `{answer}`, which is neither yes \
                                 nor no",
                                step.id
                            ),
                            format!(
                                "Answer with `yes` or `no` in `{}`; an approval question does \
                                 not let an unrecognised word stand in for permission.",
                                path.display()
                            ),
                        ),
                        _ => (
                            format!(
                                "question `{}` is marked answered but carries no `answer:` value",
                                step.id
                            ),
                            format!(
                                "Write the answer into `{}` and resume the run.",
                                path.display()
                            ),
                        ),
                    };
                    let failure = Failure {
                        outcome: FailureOutcome::Blocked,
                        summary,
                        detail: Some(detail),
                    };
                    self.reopen_question_for_answer(&path)?;
                    self.register_failure(step, task, 1, &failure, Retry::Never)?;
                    return Ok(StepRun::Blocked);
                }
                // An open question is the same decision still waiting: asking
                // again would write a second file for one answer, so the run
                // waits on the file it already has.
                if let Some(path) = self.open_question(step, task)? {
                    // Only a question this run asked is open: a file another
                    // attempt left behind is not a wait this run entered. The
                    // `waiting_question` binding with a live `waiting_nonce`
                    // also proves the open file is this run's ask after an
                    // invalid answer blocked it and reopened the file.
                    let row_is_waiting = self
                        .newest_row(&step.id, task.map(|task| task.number))
                        .is_some_and(|row| row.outcome == "waiting");
                    if row_is_waiting {
                        let line = format!("{label}: still waiting on {}", path.display());
                        self.log_line(&line);
                        return Ok(StepRun::Waiting(path));
                    }
                    let has_nonce = self
                        .waiting_nonce
                        .as_deref()
                        .is_some_and(|nonce| !nonce.trim().is_empty());
                    if has_nonce && self.binding_applies_to(step, task) {
                        self.record_row(step, task, 1, "waiting")?;
                        self.note = Some(format!("waiting on {}", path.display()));
                        let line = format!("{label}: still waiting on reopened {}", path.display());
                        self.log_line(&line);
                        return Ok(StepRun::Waiting(path));
                    }
                }
                let path = self.write_question(step, task)?;
                self.record_row(step, task, 1, "waiting")?;
                self.record_question_evidence(step, task, &path, "waiting", true);
                self.note = Some(format!("waiting on {}", path.display()));
                let line = format!(
                    "{label}: question written to {}; waiting for an answer",
                    path.display()
                );
                self.log_line(&line);
                return Ok(StepRun::Waiting(path));
            }
            StepKind::Merge => return self.run_merge_step(step, task),
            StepKind::Summary => return self.run_summary_step(step, task),
            StepKind::Cleanup => {
                return Err(Error::Run(
                    "a cleanup step is engine work and is dispatched, not run through the \
                     attempt loop"
                        .to_owned(),
                ));
            }
            // A gate never reaches this loop: it is dispatched as its own
            // worker (`StepWork::Gate`), and the only steps run inline are the
            // question, the merge and the merge's conflict step, which
            // `Workflow::validate` holds to a harness step.
            StepKind::Gate => {
                return Err(Error::Run(format!(
                    "gate step `{}` is dispatched, not run through the attempt loop",
                    step.id
                )));
            }
            StepKind::Harness => {
                // The merge's inline session path never passes through the
                // drive loop's `session_waiting` filter. A resolver/fixer that
                // already asked a question must not start a second session
                // until that question has an answer (ADR-0025).
                if let Some(path) = self.session_waiting(step, task)? {
                    let line = format!("{label}: still waiting on {}", path.display());
                    self.log_line(&line);
                    return Ok(StepRun::Waiting(path));
                }
            }
        }

        let key = (step.id.clone(), task.map(|task| task.number));
        let mut attempt = self
            .attempts
            .get(&key)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        loop {
            match self.attempt_harness(step, task, attempt)? {
                Attempt::Done { artifact_before } => {
                    // A finished session is not a finished step: a step that
                    // declares a verdict edge is judged by the artifact it
                    // wrote, and `changes` sends the work back. This is the
                    // same decision `apply_report` makes for a dispatched
                    // step, deliberately, so a merge's inline turn cannot
                    // drop a verdict the ordinary path honours.
                    match self.verdict_step(step, task, attempt, artifact_before.as_deref())? {
                        VerdictStep::Ready => {
                            self.attempts.insert(key.clone(), attempt);
                            let outcome = "done";
                            self.record_row(step, task, attempt, outcome)?;
                            let line = format!("{label} attempt {attempt}: {outcome}");
                            self.log_line(&line);
                            return Ok(StepRun::Done);
                        }
                        VerdictStep::Looped => return Ok(StepRun::Looped),
                        VerdictStep::Stopped(status) => return Ok(StepRun::Stopped(status)),
                        VerdictStep::Retried { blocked } => {
                            if blocked {
                                return Ok(StepRun::Blocked);
                            }
                            attempt = attempt.saturating_add(1);
                        }
                    }
                }
                Attempt::Waiting(path) => {
                    self.attempts.insert(key.clone(), attempt);
                    self.record_row(step, task, attempt, "waiting")?;
                    self.note = Some(format!("waiting on {}", path.display()));
                    let line = format!("{label} attempt {attempt}: waiting on {}", path.display());
                    self.log_line(&line);
                    return Ok(StepRun::Waiting(path));
                }
                Attempt::Refused(failure) => {
                    self.attempts.insert(key.clone(), attempt);
                    self.register_failure(step, task, attempt, &failure, Retry::Never)?;
                    self.status = RunStatus::Blocked;
                    return Ok(StepRun::Blocked);
                }
                Attempt::Failed(failure) => {
                    self.attempts.insert(key.clone(), attempt);
                    if self.register_failure(step, task, attempt, &failure, Retry::WhileBudget)? {
                        return Ok(StepRun::Blocked);
                    }
                    attempt = attempt.saturating_add(1);
                }
                Attempt::Blocked(failure) => {
                    // A session that reported `StepOutcome::Blocked` is the
                    // event a `when = "blocked"` edge names (transport/spawn
                    // errors arrive as `Attempt::Failed` and never get here).
                    // Same `take_edge` mapping as `apply_report`, mirroring
                    // `verdict_step` for the inline loop's return shape.
                    if let Some(edge) = step.edges.iter().find(|edge| edge.when == Trigger::Blocked)
                    {
                        match self.take_edge(
                            step,
                            edge,
                            task,
                            attempt,
                            EdgeSource {
                                failure: Some(&failure),
                                answer: None,
                            },
                        )? {
                            EdgeOutcome::Looped => return Ok(StepRun::Looped),
                            EdgeOutcome::Stopped(status) => {
                                return Ok(StepRun::Stopped(status));
                            }
                            EdgeOutcome::Failed { blocked } => {
                                if blocked {
                                    return Ok(StepRun::Blocked);
                                }
                                attempt = attempt.saturating_add(1);
                                continue;
                            }
                            EdgeOutcome::Succeeded => {}
                        }
                    }
                    self.attempts.insert(key.clone(), attempt);
                    if self.register_failure(step, task, attempt, &failure, Retry::WhileBudget)? {
                        return Ok(StepRun::Blocked);
                    }
                    attempt = attempt.saturating_add(1);
                }
                Attempt::Unavailable(error) => {
                    // The door was unavailable before a session existed: the
                    // step waits, and neither its attempt budget nor its
                    // rows/repairs are touched. The merge turn owns the shape
                    // of its `StepRun`, so the typed error is carried to the
                    // scheduler through `inline_door_wait`.
                    let reason = door_unavailable_reason(&error)
                        .unwrap_or("the warp-agent door is unavailable")
                        .to_owned();
                    self.note = Some(format!("waiting for the warp-agent door: {reason}"));
                    self.status = RunStatus::Waiting;
                    self.door_wait = true;
                    self.inline_door_wait = Some(error);
                    self.log_line(&format!(
                        "{label}: waiting for the warp-agent door: {reason}"
                    ));
                    return Ok(StepRun::Blocked);
                }
            }
        }
    }

    /// Write the deterministic closing report (`summary.md`) from the issue
    /// folder's own records. The scheduler thread is the issue folder's only
    /// writer, so the report is written here, inline, before the run marks the
    /// step done.
    fn run_summary_step(&mut self, step: &Step, task: Option<&Task>) -> Result<StepRun> {
        if task.is_some() {
            return Err(Error::Run(format!(
                "summary step `{}` must not be per task",
                step.id
            )));
        }
        let started = timestamp(SystemTime::now());
        let clock = Instant::now();
        let produces = step.produces.as_deref().unwrap_or("summary.md");
        let result = (|| -> Result<()> {
            let path = summary_target_path(&self.issue, produces)?;
            let text = crate::summary::render(&self.issue, &self.workflow, self.repo.as_ref())?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
            }
            fs::write(&path, text).map_err(|error| Error::io(&path, error))?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.attempts.insert((step.id.clone(), None), 1);
                self.record_row(step, None, 1, "done")?;
                let mut evidence = AttemptEvidence {
                    started,
                    ..AttemptEvidence::default()
                };
                let history = self.next_history_attempt(&step.id, None);
                self.write_inline_evidence(
                    step,
                    None,
                    1,
                    history,
                    "done",
                    &clock,
                    &mut evidence,
                    None,
                );
                let line = format!(
                    "{label} attempt 1: wrote {produces}",
                    label = step_label(step, None)
                );
                self.log_line(&line);
                Ok(StepRun::Done)
            }
            Err(error) => {
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: format!("the deterministic summary could not be written: {error}"),
                    detail: None,
                };
                let _ = self.register_failure(step, None, 1, &failure, Retry::Never)?;
                Ok(StepRun::Blocked)
            }
        }
    }

    /// Re-render an existing deterministic closing report after the result
    /// gate is approved.
    ///
    /// The first write happens before the result gate's question exists, so a
    /// person reads the report and then approves it; after that approval the
    /// report must also name the approval it just received. Nothing is created
    /// here: a workflow without a written summary, or one whose summary step
    /// has not run, keeps its own order. The report is re-rendered before
    /// cleanup removes the task branches, because its changed-files section
    /// reads them.
    pub(crate) fn refresh_summary(&mut self) -> Result<()> {
        let Some(step) = self
            .workflow
            .steps
            .iter()
            .find(|step| step.enabled && step.kind == StepKind::Summary)
        else {
            return Ok(());
        };
        let produces = step.produces.as_deref().unwrap_or("summary.md");
        let path = summary_target_path(&self.issue, produces)?;
        if !path.is_file() {
            return Ok(());
        }
        let text = crate::summary::render(&self.issue, &self.workflow, self.repo.as_ref())?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
        }
        fs::write(&path, text).map_err(|error| Error::io(&path, error))?;
        Ok(())
    }

    /// Record a failed attempt and its repair; say whether the budget is spent.
    ///
    /// `retry` is the one thing the attempt budget cannot see: a step whose
    /// rework rounds are exhausted fails whatever its attempt budget still says.
    pub(crate) fn register_failure(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
        failure: &Failure,
        retry: Retry,
    ) -> Result<bool> {
        let label = step_label(step, task);
        self.record_row(step, task, attempt, failure.outcome.as_str())?;
        let repair = self.write_repair(step, task, attempt, failure)?;
        if retry == Retry::Never || attempt >= self.max_attempts {
            self.note = Some(format!(
                "step `{}` failed after {attempt} attempt(s); last repair is {}",
                step.id,
                repair.display()
            ));
            let line = match retry {
                Retry::WhileBudget => format!(
                    "{label} attempt {attempt}: {}; attempt budget spent, repair {} written",
                    failure.summary,
                    repair.display()
                ),
                Retry::Never => format!(
                    "{label} attempt {attempt}: {}; repair {} written, stopping the run",
                    failure.summary,
                    repair.display()
                ),
            };
            self.log_line(&line);
            Ok(true)
        } else {
            let line = format!(
                "{label} attempt {attempt}: {}; repair {} written, retrying",
                failure.summary,
                repair.display()
            );
            self.log_line(&line);
            Ok(false)
        }
    }

    /// Hand a harness step to the harness.
    ///
    /// A harness that cannot be built, or a session that errors, is a blocked
    /// attempt rather than a run error: that is what the dispatched path does
    /// with a worker's report, and a step the merge runs inline (its conflict
    /// step) must fail the same way.
    /// Finish an inline attempt's evidence with its real end stamp and
    /// measured duration, attach the session id when there was one, and write
    /// it. Best effort, as with dispatched evidence.
    fn write_inline_evidence(
        &mut self,
        step: &Step,
        task: Option<u32>,
        attempt: u32,
        history: u32,
        outcome: &str,
        clock: &Instant,
        evidence: &mut AttemptEvidence,
        session: Option<&SessionRecord>,
    ) {
        evidence.finished = timestamp(SystemTime::now());
        evidence.duration_ms = clock.elapsed().as_millis() as u64;
        if let Some(record) = session {
            let id = record.session.trim();
            if !id.is_empty() {
                evidence.session = Some(id.to_owned());
            }
            evidence.agent = record.agent.clone();
            if let Some(requested) = step.declared_agent()
                && record.agent.as_deref() != Some(requested)
            {
                evidence.agent_requested = Some(requested.to_owned());
                evidence.agent_fallback =
                    Some(crate::harness::AGENT_FALLBACK_NOT_INSTALLED.to_owned());
            }
        }
        self.write_evidence(step, task, attempt, history, outcome, evidence);
    }

    /// Record a question step's evidence: the ask and its waiting state, or,
    /// once answered, the wait measured from the question's own `asked_at`
    /// stamp with active duration kept at zero.
    fn record_question_evidence(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        question: &Path,
        outcome: &str,
        waiting: bool,
    ) {
        let asked_at = Document::read(question)
            .ok()
            .and_then(|document| {
                document
                    .front
                    .get("asked_at")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let evidence = if waiting {
            AttemptEvidence {
                started: asked_at,
                ..AttemptEvidence::default()
            }
        } else {
            let now = timestamp(SystemTime::now());
            let waited_ms = crate::run::session::stamp_seconds(&asked_at).and_then(|start| {
                crate::run::session::stamp_seconds(&now)
                    .map(|end| (end - start).max(0) as u64 * 1_000)
            });
            AttemptEvidence {
                started: asked_at,
                finished: now,
                waited_ms,
                ..AttemptEvidence::default()
            }
        };
        let task_number = task.map(|task| task.number);
        if waiting {
            // An in-progress wait is not a finished attempt: write only the
            // canonical `steps/` evidence (like a running job's evidence) so
            // `attempts/` holds one archive per logical answer attempt and the
            // answer's durable round matches `run.md`'s row and summary.
            let round = self.next_history_attempt(&step.id, task_number);
            let record = crate::evidence::StepEvidence {
                step: step.id.clone(),
                task: task_number,
                kind: super::session::step_kind_word(step.kind).to_owned(),
                attempt: 1,
                round: Some(round),
                outcome: outcome.to_owned(),
                started: evidence.started.clone(),
                finished: evidence.finished.clone(),
                duration_ms: evidence.duration_ms,
                waited_ms: evidence.waited_ms,
                command: evidence.command.clone(),
                exit_code: evidence.exit_code,
                session: evidence.session.clone(),
                agent: evidence.agent.clone(),
                agent_requested: evidence.agent_requested.clone(),
                agent_fallback: evidence.agent_fallback.clone(),
                commit: evidence.commit.clone(),
                output: evidence.output.clone(),
                full_log: None,
                output_truncated: false,
                progress_status: None,
                progress_at: None,
            };
            if let Err(error) = record.write_running(&self.issue) {
                self.log_line(&format!(
                    "step evidence for `{}` could not be written: {error}",
                    step.id
                ));
            }
            return;
        }
        let history = self.next_history_attempt(&step.id, task_number);
        self.write_evidence(step, task_number, 1, history, outcome, &evidence);
    }

    pub(crate) fn attempt_harness(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
    ) -> Result<Attempt> {
        let workdir = self.step_workdir(step, task)?;
        // A session that asked on an earlier pass reads the answer now. The
        // question is consumed so the same answer cannot be read twice, and
        // the prompt below names it (ADR-0025).
        self.consume_answer(step, task)?;
        let task_number = task.map(|task| task.number);
        let history = self.next_history_attempt(&step.id, task_number);
        let started = timestamp(SystemTime::now());
        let clock = Instant::now();
        let mut evidence = AttemptEvidence {
            started,
            ..AttemptEvidence::default()
        };
        let session = Arc::new(Mutex::new(None));
        let request = StepRequest {
            step: step.clone(),
            issue: self.issue.clone(),
            workdir,
            prompt: self.prompt(step, task)?,
            task: task_number,
            attempt,
            session: Arc::clone(&session),
            progress: Arc::new(Mutex::new(crate::harness::SessionProgress::default())),
        };
        let mut harness = match self.harness_factory.build() {
            Ok(harness) => harness,
            Err(error) if door_unavailable_reason(&error).is_some() => {
                return Ok(Attempt::Unavailable(error));
            }
            Err(error) => {
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: error.to_string(),
                    detail: None,
                };
                self.write_inline_evidence(
                    step,
                    task_number,
                    attempt,
                    history,
                    failure.outcome.as_str(),
                    &clock,
                    &mut evidence,
                    None,
                );
                return Ok(Attempt::Failed(failure));
            }
        };
        let questions_before = crate::run::session::snapshot_questions(&self.issue);
        let artifact_before = artifact_name(step, task)
            .and_then(|name| std::fs::read_to_string(self.issue.join(name)).ok());
        let outcome = match harness.run(&request) {
            Ok(outcome) => outcome,
            Err(error) if door_unavailable_reason(&error).is_some() => {
                return Ok(Attempt::Unavailable(error));
            }
            Err(error) => {
                let refusal = mcp_disable_refusal(&error);
                self.archive_artifact(step, task_number, history, artifact_before.as_deref());
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: error.to_string(),
                    detail: None,
                };
                let record = session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(record) = &record {
                    self.write_session(step, task_number, attempt, history, record);
                }
                self.write_inline_evidence(
                    step,
                    task_number,
                    attempt,
                    history,
                    failure.outcome.as_str(),
                    &clock,
                    &mut evidence,
                    record.as_ref(),
                );
                return Ok(if refusal {
                    Attempt::Refused(failure)
                } else {
                    Attempt::Failed(failure)
                });
            }
        };
        self.archive_artifact(step, task_number, history, artifact_before.as_deref());
        let record = session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(record) = &record {
            self.write_session(step, task_number, attempt, history, record);
        }
        // A session that could not decide writes a question and stops. That is
        // a wait, not a failure and not a done: the step is not marked, and
        // the answer arrives in the file rather than in `run.md` (ADR-0025).
        match self.open_question_from(step, task, Some(&questions_before)) {
            Ok(Some(path)) => {
                if let Err(error) = self.adopt_question(step, task, &path) {
                    let failure = Failure {
                        outcome: FailureOutcome::Blocked,
                        summary: format!(
                            "a question written by `{}` could not be bound to the run: {error}",
                            step.id
                        ),
                        detail: None,
                    };
                    self.write_inline_evidence(
                        step,
                        task_number,
                        attempt,
                        history,
                        failure.outcome.as_str(),
                        &clock,
                        &mut evidence,
                        record.as_ref(),
                    );
                    return Ok(Attempt::Failed(failure));
                }
                self.write_inline_evidence(
                    step,
                    task_number,
                    attempt,
                    history,
                    "waiting",
                    &clock,
                    &mut evidence,
                    record.as_ref(),
                );
                return Ok(Attempt::Waiting(path));
            }
            Ok(None) => {}
            Err(error) => {
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: format!(
                        "a question written by `{}` could not be read: {error}",
                        step.id
                    ),
                    detail: None,
                };
                self.write_inline_evidence(
                    step,
                    task_number,
                    attempt,
                    history,
                    failure.outcome.as_str(),
                    &clock,
                    &mut evidence,
                    record.as_ref(),
                );
                return Ok(Attempt::Failed(failure));
            }
        }
        match outcome {
            StepOutcome::Done { .. } => {
                self.write_inline_evidence(
                    step,
                    task_number,
                    attempt,
                    history,
                    "done",
                    &clock,
                    &mut evidence,
                    record.as_ref(),
                );
                Ok(Attempt::Done { artifact_before })
            }
            StepOutcome::Blocked { reason } => {
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: format!("harness blocked: {reason}"),
                    detail: None,
                };
                self.write_inline_evidence(
                    step,
                    task_number,
                    attempt,
                    history,
                    failure.outcome.as_str(),
                    &clock,
                    &mut evidence,
                    record.as_ref(),
                );
                Ok(Attempt::Blocked(failure))
            }
        }
    }

    /// The newest archived review artifact for this step and task, with the
    /// commit its `HEAD:` line names when that line can be read.
    ///
    /// A later review round is targeted at the previous round's findings and
    /// the delta since the commit it reviewed. The archive under `attempts/`
    /// is what makes that possible: the canonical `review-NN.md` is overwritten
    /// each round, while `attempts/review-NN-a<round>.md` keeps what each round
    /// actually reviewed.
    fn prior_review_artifact(
        &self,
        step: &Step,
        task: Option<&Task>,
    ) -> Option<(u32, PathBuf, Option<String>)> {
        let name = artifact_name(step, task)?;
        let last = self
            .next_history_attempt(&step.id, task.map(|task| task.number))
            .saturating_sub(1);
        for round in (1..=last).rev() {
            let path = crate::evidence::artifact_attempt_path(&self.issue, &name, round);
            if !path.is_file() {
                continue;
            }
            let head = Document::read(&path).ok().and_then(|document| {
                document.body.lines().find_map(|line| {
                    line.trim()
                        .strip_prefix("HEAD:")
                        .map(|rest| rest.trim().trim_matches('`').trim().to_owned())
                        .filter(|head| !head.is_empty())
                })
            });
            return Some((round, path, head));
        }
        None
    }

    /// The prompt an engine session receives for one step.
    ///
    /// ADR-0008: the engine composes the step's **skill document** and its
    /// inputs into the prompt. The document travels in the text because the
    /// door has no system-prompt channel; a name alone would send the session
    /// looking for a document nobody shipped.
    pub(crate) fn prompt(&self, step: &Step, task: Option<&Task>) -> Result<String> {
        let mut prompt = format!(
            "Run step `{}` of workflow `{}` (revision {}) for issue `{}`.\n\
             The issue folder is {}.\n",
            step.id,
            self.workflow.name,
            self.workflow.revision,
            self.issue_name(),
            self.issue.display()
        );
        // The request's attachments are declared inputs, not something a
        // session has to discover. The list is the folder's files, so a file a
        // person drops into `attachments/` by hand is named too, and an issue
        // without the folder reads exactly as it did before the feature.
        // Design attachments (screenshots, reference PNGs) are inputs for the
        // steps that decide and judge the plan, `analyze` and `review`. A
        // `code` session works from the task file and the spec, so it is not
        // sent to read them; neither are the repair and closing sessions.
        let sees_attachments = matches!(step.skill.as_deref(), Some("analyze" | "review"))
            || matches!(step.id.as_str(), "analyze" | "review");
        let attachments = if sees_attachments {
            crate::artifact::attachments(&self.issue)
        } else {
            Vec::new()
        };
        if !attachments.is_empty() {
            let names: Vec<String> = attachments
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| format!("`{}`", name.to_string_lossy()))
                .collect();
            prompt.push_str(&format!(
                "The request's attachments are in `{}`: {}. Read them as inputs for this step.\n",
                self.issue.join(crate::artifact::ATTACHMENTS_DIR).display(),
                names.join(", ")
            ));
        }
        if let Some(skill) = &step.skill {
            let document = skill::document(skill).ok_or_else(|| {
                Error::Run(format!(
                    "step `{}` names the skill `{skill}`, which this build does not ship; \
                     it ships: {}",
                    step.id,
                    skill::shipped()
                ))
            })?;
            prompt.push_str(&format!("Follow the `{skill}` skill below.\n"));
            prompt.push('\n');
            prompt.push_str(document.trim_end());
            prompt.push('\n');
        }
        if let Some(produces) = artifact_name(step, task) {
            prompt.push_str(&format!(
                "Write the result to `{produces}` in the issue folder.\n"
            ));
        }
        // The flow's task-branch gate commands are the repository's own
        // checks. Naming them here lets a session learn the real toolchain
        // (and its PATH setup) from the flow instead of searching for it, and
        // keeps the common skills language-neutral.
        if step.kind == StepKind::Harness {
            let task_gates: Vec<crate::gate::Gate> = self
                .workflow
                .steps
                .iter()
                .filter(|candidate| {
                    candidate.enabled && candidate.kind == StepKind::Gate && candidate.per_task
                })
                .filter_map(|candidate| candidate.gate().ok())
                .collect();
            if !task_gates.is_empty() {
                prompt.push_str(
                    "\nThe flow's task-branch gates run after your commit with the \
                     repository's own commands (the flow runs them; you need only the narrow \
                     checks described in the skill):\n",
                );
                for gate in &task_gates {
                    prompt.push_str(&format!("- `{}`: `{}`\n", gate.name, gate.command));
                }
                if !self.workflow.env.is_empty() {
                    // The prompt names the keys only: `[env]` values can hold
                    // a credential, and a prompt is copied into session
                    // transcripts that are committed with the issue folder.
                    let keys: Vec<String> = self
                        .workflow
                        .env
                        .keys()
                        .map(|key| format!("`{key}`"))
                        .collect();
                    let rule = if self.workflow.env.contains_key("PATH") {
                        "`PATH` is prepended to the inherited PATH; every other key overrides the \
                         inherited value"
                    } else {
                        "every key overrides the inherited value"
                    };
                    prompt.push_str(&format!(
                        "Every gate runs with the environment the flow's `[env]` table sets \
                         ({rule}); its keys are: {}. The values are not shown here — do not put \
                         secrets in `[env]`, because records are committed with the issue folder \
                         and redaction is only a heuristic.\n",
                        keys.join(", ")
                    ));
                }
            }
        }
        if let Some(task) = task {
            prompt.push_str(&format!(
                "\nWork on task {:02}: {}.\nIts file is {}.\n",
                task.number,
                task.title,
                task.path.display()
            ));
            if let Some(window) = self.task_windows.get(&task.number) {
                prompt.push_str(&format!(
                    "\nThis task was restarted from code step `{}` into a fresh attempt window; \
                     its earlier attempts, reviews and repairs stay in `run.md` and the issue \
                     folder. Read them before changing code.\n",
                    window.code_step
                ));
            }
        }
        if step.kind == StepKind::Harness
            && (step.skill.as_deref() == Some("review") || step.id == "review")
            && let Some((round, path, head)) = self.prior_review_artifact(step, task)
        {
            let reviewed = match head.as_deref() {
                Some(head) => format!(" and reviewed `{head}`"),
                None => String::new(),
            };
            let delta = match head.as_deref() {
                Some(head) => format!("`git diff {head}..HEAD`"),
                None => "the range from the commit its `HEAD:` line names to HEAD".to_owned(),
            };
            prompt.push_str(&format!(
                "\nThis is a later review round for this task. The previous review is `{}` \
                 (round {round}){reviewed}. Read it first, verify every finding it recorded \
                 against the current tree, and review only what changed since that commit: \
                 {delta} and the tests added for the change. Do not re-review the whole \
                 branch unless that commit is not an ancestor of HEAD; if the branch was \
                 rewritten, review `git diff main...HEAD` and say why. Everything up to that \
                 commit was already reviewed; the task's acceptance criteria still govern.\n",
                path.display()
            ));
        }
        if step.kind == StepKind::Harness {
            // A session may stop and ask instead of guessing. The protocol is
            // the same question file a question step writes, and the engine
            // waits on it exactly as it waits on a question step's (ADR-0025).
            let name = question_file_name(step, task);
            let task_line = match task {
                Some(task) => format!("task: {:02}\n", task.number),
                None => String::new(),
            };
            let result = artifact_name(step, task);
            prompt.push_str(&format!(
                "\nIf only a person can decide something you cannot, write one question and \
                 stop instead of guessing. The file is `{}` and its front matter is:\n\n\
                 ---\nkind: question\nasked_by: {}\nstate: open\n{task_line}---\n\n\
                 # Question: <what you need decided>\n\n<why it matters and the options you \
                 see>\n\nThen stop without writing {}; the run waits for the answer and starts \
                 this step again with it. Do not ask and keep working in the same session.\n",
                self.issue.join("questions").join(&name).display(),
                step.id,
                result.as_deref().unwrap_or("your result"),
            ));
            // A session that asked before reads its answer as an input.
            // A malformed ask file is refused by the attempt's Done path with
            // a repair naming it; the prompt itself must not turn that into an
            // engine error before the session has run.
            if let Ok(Some(path)) = self.question_in_state(step, task, "consumed")
                && let Ok(document) = Document::read(&path)
            {
                let title = document
                    .body
                    .lines()
                    .find(|line| line.trim_start().starts_with('#'))
                    .map(|line| line.trim_start_matches('#').trim().to_owned())
                    .unwrap_or_else(|| "your earlier question".to_owned());
                let answer = document
                    .front
                    .get("answer")
                    .map(str::trim)
                    .unwrap_or_default();
                if !answer.is_empty() {
                    prompt.push_str(&format!(
                        "\nOn an earlier attempt you asked the person: {title}\nThey answered: \
                         {answer}\nThe question and answer are in `{}`. Act on the answer.\n",
                        path.strip_prefix(&self.issue).unwrap_or(&path).display()
                    ));
                }
            }
        }
        // A step that is the target of an edge reads the findings of the step
        // that sent its work back. The paragraph appears only after a return —
        // naming a file no step had written would send the session looking for
        // it — and the path is the one the returning step was told to write,
        // per task and all.
        //
        // The scopes cross in both directions. A run-wide sender (`per_task =
        // false`) has one artifact/repair for the whole run, shared by every
        // task of a per-task target. A per-task sender's findings are per task,
        // so a run-wide target's prompt reads the artifacts and repairs of the
        // tasks whose work actually came back.
        let mut issue_tasks: Option<Vec<Task>> = None;
        for sender in &self.workflow.steps {
            if !sender.edges.iter().any(|edge| edge.to == step.id) {
                continue;
            }
            if !self.has_sent_back(&sender.id, &step.id, task) {
                continue;
            }
            let scopes: Vec<Option<u32>> = if !sender.per_task {
                vec![None]
            } else if let Some(task) = task {
                vec![Some(task.number)]
            } else {
                let numbers = self.sent_back_tasks(&sender.id, &step.id);
                if numbers.is_empty() {
                    vec![None]
                } else {
                    numbers.into_iter().map(Some).collect()
                }
            };
            for scope in scopes {
                let scope_task = match scope {
                    Some(number) if task.is_some_and(|task| task.number == number) => task.cloned(),
                    Some(number) => {
                        if issue_tasks.is_none() {
                            issue_tasks = Some(Issue::open(&self.issue)?.tasks().to_vec());
                        }
                        issue_tasks.as_ref().and_then(|tasks| {
                            tasks.iter().find(|task| task.number == number).cloned()
                        })
                    }
                    None => None,
                };
                let scope_ref = scope_task.as_ref();
                if let Some(findings) = artifact_name_for(sender, scope) {
                    prompt.push_str(&format!(
                        "\n`{}` sent this work back with findings. Read `{findings}` and \
                         address every finding before you finish.\n",
                        sender.id
                    ));
                }
                let mut named_finding = false;
                if let Some(edge) = sender
                    .edges
                    .iter()
                    .find(|edge| edge.to == step.id && edge.when == Trigger::VerdictChanges)
                {
                    let round = self.edge_rounds(&sender.id, edge, scope_ref);
                    if round > 0
                        && let Some(finding) = self.finding_for_round(&sender.id, scope, round)
                    {
                        let name = finding
                            .strip_prefix(&self.issue)
                            .unwrap_or(&finding)
                            .display();
                        prompt.push_str(&format!(
                            "\n`{}` recorded a person's review finding for this round in \
                             `{name}`. Read it and address what it names before you finish.\n",
                            sender.id
                        ));
                        named_finding = true;
                    }
                }
                if !named_finding
                    && scope.is_some_and(|number| self.task_windows.contains_key(&number))
                    && let Some(finding) = self.latest_finding_for(&sender.id, scope)
                {
                    let name = finding
                        .strip_prefix(&self.issue)
                        .unwrap_or(&finding)
                        .display();
                    prompt.push_str(&format!(
                        "\n`{}` recorded an earlier person's review finding in `{name}`. It \
                         stays part of this restarted task's history; read it before you \
                         finish.\n",
                        sender.id
                    ));
                }
                if let Some(repair) = self.latest_repair_for(&sender.id, scope) {
                    let name = repair
                        .strip_prefix(&self.issue)
                        .unwrap_or(&repair)
                        .display();
                    prompt.push_str(&format!(
                        "\n`{}` recorded why it sent this work back in `{name}`. Read it and \
                         address what it names before you finish.\n",
                        sender.id
                    ));
                }
                // A question's answer is the finding: a rejection carries the
                // detail the person wrote after `no`, and the target re-plans
                // from it. Taking the edge moved the file to `consumed`, which
                // is the state it holds once the engine has acted on the
                // answer. A run-wide question's answer is shared by every
                // task; a per-task question's is looked up for the scope task.
                if sender.kind == StepKind::Question {
                    let question_task = match (sender.per_task, scope_ref) {
                        (true, Some(task)) => Some(task),
                        _ => None,
                    };
                    if (!sender.per_task || question_task.is_some())
                        && let Some(path) =
                            self.question_in_state(sender, question_task, "consumed")?
                    {
                        let document = Document::read(&path)?;
                        let answer = document
                            .front
                            .get("answer")
                            .map(str::trim)
                            .unwrap_or_default();
                        if !answer.is_empty() {
                            let name = path.strip_prefix(&self.issue).unwrap_or(&path).display();
                            prompt.push_str(&format!(
                                "\n`{}` asked the person and they answered: {answer}\nThe \
                                 question and the answer are in `{name}`. Address the answer: it \
                                 is what this round must change.\n",
                                sender.id
                            ));
                        }
                    }
                }
            }
        }
        // A step a merge names runs inside the merge's turn (ADR-0020,
        // ADR-0024), so it reads the repair of the attempt that sent it there:
        // the conflicted files, or the failing gate's output.
        for merger in &self.workflow.steps {
            if merger.kind != StepKind::Merge {
                continue;
            }
            let named = merger.on_conflict.as_deref() == Some(step.id.as_str())
                || merger.on_gate_failed.as_deref() == Some(step.id.as_str());
            if !named {
                continue;
            }
            if let Some(repair) = self.latest_repair(&merger.id, task) {
                let name = repair
                    .strip_prefix(&self.issue)
                    .unwrap_or(&repair)
                    .display();
                prompt.push_str(&format!(
                    "\n`{}` handed this work here because the merge needed it. Read `{name}` \
                     for what the failed attempt measured, and fix what it names before you \
                     finish.\n",
                    merger.id
                ));
            }
        }
        // The cached symbol map is context for `analyze` only: it outlines
        // the repository so the session spends its reading on the request
        // instead of discovery. Search and read tools stay available, so a
        // symbol the map leaves out is still reachable.
        if crate::repo_map::is_analyze_step(step) {
            let root = self
                .repo
                .as_ref()
                .map_or_else(|| self.workdir.clone(), |repo| repo.root.clone());
            if let Some(section) = crate::repo_map::prompt_section(&root, &self.workflow) {
                prompt.push_str(&section);
            }
        }

        prompt.push_str("\nWrite your files and report what you did.\n");
        Ok(prompt)
    }

    /// The gate a gate step runs in this workflow: its own command (the
    /// Windows override on Windows, else the default) plus the workflow's
    /// `[env]` table. The environment is attached here, on the scheduler side,
    /// because the step alone does not know the graph it is pinned in.
    pub(crate) fn gate_for(&self, step: &Step) -> Result<crate::gate::Gate> {
        let mut gate = step.gate()?;
        gate.env = self
            .workflow
            .env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Ok(gate)
    }

    /// The directory a step runs in: the task's worktree for a per-task step
    /// once a repository is configured, the configured workdir otherwise.
    pub(crate) fn step_workdir(&mut self, step: &Step, task: Option<&Task>) -> Result<PathBuf> {
        match (step.per_task, task) {
            (true, Some(task)) if self.repo.is_some() => Ok(self.worktree(task)?.path),
            _ => Ok(self.workdir.clone()),
        }
    }

    /// The task's worktree, created on first use and recorded on the task
    /// file.
    ///
    /// The record is what makes the second call — a later step, a retry, or a
    /// run resumed after a restart — find the same worktree. Without it the
    /// engine would have to re-derive the branch from the title, and a title
    /// that changed (or a worktree another issue folder left behind) would
    /// move the task's work somewhere it never ran.
    pub(crate) fn worktree(&mut self, task: &Task) -> Result<TaskWorktree> {
        if let Some(existing) = self.worktrees.get(&task.number) {
            return Ok(existing.clone());
        }
        let repo = self.repo.as_ref().ok_or_else(|| {
            Error::Run("no repository is configured for task worktrees".to_owned())
        })?;
        // A task with no branch record is getting its worktree for the first
        // time here, so the worktree's HEAD is the commit it forked from.
        // Record it before the branch line: a merged task's diff is later
        // read against this reference after the branch is gone. A task that
        // already records its branch is a resume or a pre-created worktree;
        // its current HEAD may already carry commits, so it is not a base.
        let fresh = task.branch.is_none();
        let worktree = TaskWorktree::create(repo, task)?;
        if fresh && task.base.is_none() {
            let base = worktree.head_commit()?;
            self.record_base(task, &base)?;
        }
        self.record_branch(task, &worktree.branch)?;
        self.worktrees.insert(task.number, worktree.clone());
        Ok(worktree)
    }

    /// Record the commit a task's freshly created worktree forked from,
    /// before the branch line is written.
    ///
    /// The scheduler thread is the only writer of the issue folder, and this
    /// runs on it; a write that fails fails the step rather than leaving the
    /// task's diff without its base.
    pub(crate) fn record_base(&mut self, task: &Task, base: &str) -> Result<()> {
        if task.base.as_deref() == Some(base) {
            return Ok(());
        }
        let mut issue = Issue::open(&self.issue)?;
        issue.set_base(task.number, base)
    }

    /// Record the branch the worktree lives on, before a session can use it.
    ///
    /// The scheduler thread is the only writer of the issue folder, and this
    /// runs on it, so the `**Branch:**` line lands before the step starts; a
    /// write that fails fails the step rather than leaving work unpinned.
    pub(crate) fn record_branch(&mut self, task: &Task, branch: &str) -> Result<()> {
        if task.branch.as_deref() == Some(branch) {
            return Ok(());
        }
        let mut issue = Issue::open(&self.issue)?;
        issue.set_branch(task.number, branch)
    }
}

/// The hard upper bound for the `AGENTS.md` a session loads, in bytes (K09,
/// the codex pattern).
pub(crate) const AGENTS_LIMIT_BYTES: u64 = 32 * 1024;

/// `Some(reason)` when `workdir/AGENTS.md` is larger than
/// [`AGENTS_LIMIT_BYTES`]. A missing `AGENTS.md` is not an error.
pub(crate) fn agents_limit_exceeded(workdir: &Path) -> Option<String> {
    let path = workdir.join("AGENTS.md");
    let size = std::fs::metadata(&path).ok()?.len();
    (size > AGENTS_LIMIT_BYTES).then(|| {
        format!(
            "`{}` is {size} bytes, over the {AGENTS_LIMIT_BYTES}-byte (32 KiB) limit for AGENTS.md; \
             shorten it before the run starts a session",
            path.display()
        )
    })
}

/// Resolve a summary step's `produces` target and refuse to write over the
/// run's own engine records (`run.md`, `workflow.toml`) or pinned agent policy
/// under `agents/`, even when graph validation let the name through (A5).
fn summary_target_path(issue: &Path, produces: &str) -> Result<PathBuf> {
    let target = Path::new(produces);
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        issue.join(target)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let is_reserved_file = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("run.md") || name.eq_ignore_ascii_case("workflow.toml")
            })
    };
    let agents_dir = crate::layout::pinned_agents_dir(issue);
    let mut refused = is_reserved_file(&normalized) || normalized.starts_with(&agents_dir);
    if !refused {
        // A symlinked parent or an existing target may point back into the
        // engine's records or the pinned policy folder by another spelling.
        if let Ok(canon) = normalized.canonicalize() {
            let canon_agents = agents_dir
                .canonicalize()
                .unwrap_or_else(|_| agents_dir.clone());
            refused = is_reserved_file(&canon) || canon.starts_with(&canon_agents);
        } else if let Some(parent) = normalized.parent()
            && let Ok(canon_parent) = parent.canonicalize()
        {
            let canon_agents = agents_dir
                .canonicalize()
                .unwrap_or_else(|_| agents_dir.clone());
            let file_name = normalized
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new(""));
            let canon_target = canon_parent.join(file_name);
            refused = is_reserved_file(&canon_target) || canon_target.starts_with(&canon_agents);
        }
    }
    if refused {
        return Err(Error::Run(format!(
            "summary `produces` path `{}` resolves to a reserved engine record or pinned agent \
             policy; refusing to overwrite it",
            normalized.display()
        )));
    }
    Ok(normalized)
}

/// A short, single-line excerpt of an answer for a repair's summary. The full
/// value stays in the question file; a repair names enough to recognise it.
fn short_answer(answer: &str) -> String {
    const MAX_CHARS: usize = 80;
    let one_line = answer.replace(['\r', '\n'], " ");
    if one_line.chars().count() <= MAX_CHARS {
        return one_line;
    }
    let cut: String = one_line.chars().take(MAX_CHARS).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
pub(crate) mod tests;
