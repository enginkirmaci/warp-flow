//! Review actions: the engine's durable verbs for a person reviewing a run.
//!
//! A review action is not a UI transition. The engine decides eligibility from
//! the pinned workflow and the run record, refuses with a sentence when a
//! condition is missing, and records an accepted action under the issue folder
//! so a rebuilt runner replays the same state (ADR-0009, ADR-0023). This module
//! owns the Request changes and Restart from code verbs:
//!
//! - eligibility is a read-only query over the pinned workflow, `run.md`, the
//!   task files and the open question files;
//! - an accepted action writes the person's note as a numbered finding under
//!   `findings/` and takes the completed review step's declared
//!   `verdict_changes` edge through the scheduler's own edge helpers, consuming
//!   one round and un-completing the target's per-task span;
//! - the model's review artifact is never rewritten, and a refusal writes
//!   nothing at all — it does not even acquire the run lock.
//! - an accepted Restart from code reopens only the selected task's code step
//!   and its downstream per-task steps, records a fresh attempt window for that
//!   task's lane in `run.md`, and leaves plan/analysis, other tasks and the
//!   journal in place;
//!
//! Taking the edge is the same operation a `verdict: changes` review artifact
//! performs: the `sent-back:<to>:<trigger>` row in `run.md` is the durable
//! round, and the next code attempt's prompt names the finding written for that
//! round.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::artifact::{
    Document, FrontMatter, Issue, Task, sanitize_skip_reason, valid_task_branch,
};
use crate::graph::{Edge, Step, StepKind, Trigger, Workflow};
use crate::harness::{Harness, SharedHarness, StepOutcome, StepRequest};
use crate::layout;
use crate::run::graph::{
    EdgeOutcome, EdgeSource, RunReplay, StepWindow, TaskWindow, edge_rounds_in, has_merge_row,
    replay_run, step_downstream_closure, step_window_floor, task_edge_floor,
};
use crate::run::session::{next_number, timestamp};
use crate::run::state::{Failure, FailureOutcome, LogRow, is_closed_record, is_closed_status};
use crate::run::steps::{artifact_name_for, running_label};
use crate::run::{HELD_RESULT_KEY, NullLog, RunStatus, Runner, RunnerConfig};
use crate::worktree::{Repo, TaskBranchRestore};
use crate::{Error, Result};

/// The engine's answer to which review actions apply to one task of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewEligibility {
    /// The task the query was for.
    pub task: u32,
    /// Whether Request changes is available for that task, and if not why.
    pub request_changes: RequestChangesEligibility,
    /// Whether Restart from code is available for that task, and if not why.
    pub restart_from_code: RestartFromCodeEligibility,
    /// Whether Restore last good is available for that task, and if not why.
    pub restore_last_good: RestoreLastGoodEligibility,
    /// Whether Approve held result is available for the run, and if not why.
    ///
    /// Run-scoped: the same verdict is reported for every task of the run.
    pub approve_held_result: ApproveHeldResultEligibility,
    /// Whether Skip task is available for that task, and if not why.
    pub skip_task: SkipTaskEligibility,
}

/// Whether Request changes applies to a task, with the engine's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestChangesEligibility {
    /// The action can be applied now.
    Eligible {
        /// The completed review step whose `verdict_changes` edge sends the
        /// task's work back.
        review_step: String,
        /// The step the review step's edge sends the work back to.
        target: String,
        /// The round this action would take, from 1.
        round: u32,
        /// How many rounds the edge allows for this task.
        budget: u32,
    },
    /// The action cannot be applied; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What the engine did with a Request changes action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestChangesOutcome {
    /// The task went back along its review step's edge; the run may continue.
    Applied(RequestChangesApplied),
    /// Nothing was written; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What an applied Request changes action recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestChangesApplied {
    /// The task that was sent back.
    pub task: u32,
    /// The completed review step whose `verdict_changes` edge was taken.
    pub review_step: String,
    /// The step the edge sends the work back to.
    pub target: String,
    /// The edge round this action consumed, from 1.
    pub round: u32,
    /// The edge's round budget for this task.
    pub budget: u32,
    /// The durable finding written for this round, relative to the issue
    /// folder (`findings/01.md`, for example).
    pub finding: PathBuf,
}

/// Whether Restart from code applies to a task, with the engine's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartFromCodeEligibility {
    /// The action can be applied now.
    Eligible {
        /// The per-task code step whose lane the restart reopens.
        code_step: String,
        /// The per-task steps the restart reopens for the selected task, in
        /// declaration order, starting with the code step itself.
        reopened: Vec<String>,
    },
    /// The action cannot be applied; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What the engine did with a Restart from code action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartFromCodeOutcome {
    /// The task's lane reopened with a fresh attempt window; the run may
    /// continue from code.
    Applied(RestartFromCodeApplied),
    /// Nothing was written; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What an applied Restart from code action recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartFromCodeApplied {
    /// The task whose lane was reopened.
    pub task: u32,
    /// The per-task code step whose lane was reopened.
    pub code_step: String,
    /// The per-task steps reopened for the selected task, in declaration order.
    pub reopened: Vec<String>,
    /// The log-row boundary the fresh attempt window starts at: the number of
    /// rows already in `run.md` before the action.
    pub attempt_window: usize,
    /// The durable entry written to `run.md`'s `restarted:` list, naming the
    /// task and the reason the window opened.
    pub record: String,
}

/// Whether Restore last good applies to a task, with the engine's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreLastGoodEligibility {
    /// The action can be applied now.
    Eligible {
        /// The recorded branch whose work will be discarded.
        branch: String,
        /// The per-task code step the run pauses at for this task.
        code_step: String,
        /// The per-task steps the restore reopens for the selected task, in
        /// declaration order, starting with the code step itself.
        reopened: Vec<String>,
    },
    /// The action cannot be applied; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What the engine did with a Restore last good action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreLastGoodOutcome {
    /// The task's worktree and branch were reset to the task's base state and
    /// the run was left paused at code; no session was started.
    Applied(RestoreLastGoodApplied),
    /// Nothing was written; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What an applied Restore last good action recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreLastGoodApplied {
    /// The task whose work was discarded.
    pub task: u32,
    /// The recorded branch that was reset to its base.
    pub branch: String,
    /// The commit the branch now points at: its fork point with `main`.
    pub base: String,
    /// The per-task code step the run is paused at for this task.
    pub code_step: String,
    /// The per-task steps reopened for the selected task, in declaration order.
    pub reopened: Vec<String>,
    /// The log-row boundary the fresh attempt window starts at: the number of
    /// rows already in `run.md` before the action.
    pub attempt_window: usize,
    /// The durable entry written to `run.md`'s `restored:` list, naming the
    /// task and the reason the window opened.
    pub record: String,
    /// The task worktree folder that was removed, when one was attached.
    pub removed_worktree: Option<PathBuf>,
}

/// Whether Approve held result applies to a run, with the engine's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproveHeldResultEligibility {
    /// The run records a durable held result that can be approved now.
    Eligible {
        /// The result gate the held question belongs to.
        gate: String,
    },
    /// The action cannot be applied; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What the engine did with an Approve held result action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproveHeldResultOutcome {
    /// The held result was approved; the gate is satisfied and cleanup may
    /// follow when the run continues.
    Applied(ApproveHeldResultApplied),
    /// Nothing was written; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What an applied Approve held result action recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveHeldResultApplied {
    /// The result gate whose `no` held the result and which the later
    /// approval marks satisfied.
    pub gate: String,
    /// The durable entry written to `run.md`'s record, naming the gate and the
    /// later approval.
    pub record: String,
}

/// Whether Skip task applies to a task, with the engine's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipTaskEligibility {
    /// The task can be skipped now.
    Eligible {
        /// The task the action would skip.
        task: u32,
    },
    /// The action cannot be applied; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What the engine did with a Skip task action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipTaskOutcome {
    /// The task file records the skip disposition and the run record notes it.
    Applied(SkipTaskApplied),
    /// Nothing was written; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What an applied Skip task action recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipTaskApplied {
    /// The task that was skipped.
    pub task: u32,
    /// The sanitized reason written to the task file and record.
    pub reason: String,
    /// The full `**Skipped:**` value as written (`<reason> · <timestamp>`).
    pub skipped: String,
    /// The durable `**Record:**` note appended to `run.md`.
    pub record: String,
}

/// Whether Rerun from step applies to one step, with the engine's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RerunFromStepEligibility {
    /// The step can be rerun from now.
    Eligible {
        /// The step the person chose.
        step: String,
        /// The target and every enabled step downstream of it, in declaration
        /// order: the set the action un-completes.
        reopened: Vec<String>,
    },
    /// The action cannot be applied; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What the engine did with a Rerun from step action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RerunFromStepOutcome {
    /// The step window was recorded and the closure un-completed; the run may
    /// continue from the target step.
    Applied(RerunFromStepApplied),
    /// Nothing was written; the sentence says why and what to do next.
    Refused {
        /// One actionable sentence naming the missing condition.
        reason: String,
    },
}

/// What an applied Rerun from step action recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RerunFromStepApplied {
    /// The step the person chose.
    pub step: String,
    /// The target and every enabled step downstream of it, in declaration
    /// order.
    pub reopened: Vec<String>,
    /// The log-row boundary the fresh attempt window starts at: the number of
    /// rows already in `run.md` before the action.
    pub attempt_window: usize,
    /// The `step_windows:` entry written to `run.md` (`<step>@<row index>`).
    pub window: String,
    /// The durable `**Record:**` note appended to `run.md`.
    pub record: String,
}

/// A harness that is never run: the review action only replays and updates the
/// run record, so it constructs a [`Runner`] to reuse the scheduler's edge and
/// record writers under the same run lock.
#[derive(Clone, Copy)]
struct NoopHarness;

impl Harness for NoopHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        Err(Error::Harness(
            "the review action does not run a session".to_owned(),
        ))
    }
}

/// Whether a step is a review step for the action's purposes.
///
/// The engine does not hardcode one workflow id: any enabled per-task harness
/// step that declares a `verdict_changes` edge is a review step. A step named
/// or skilled `review` counts even without the edge, so the refusal can say
/// the edge is missing rather than that there is no review step at all.
fn is_review_step(step: &Step) -> bool {
    step.enabled
        && step.per_task
        && step.kind == StepKind::Harness
        && (step.id == "review"
            || step.skill.as_deref() == Some("review")
            || step
                .edges
                .iter()
                .any(|edge| edge.when == Trigger::VerdictChanges))
}

/// Markdown files in `dir` with numbered names newest first, then by name.
fn markdown_files_newest_first(dir: &Path) -> Option<Vec<PathBuf>> {
    let entries = fs::read_dir(dir).ok()?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
        .collect();
    let number = |path: &PathBuf| {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.parse::<u32>().ok())
    };
    paths.sort_by(|left, right| match (number(left), number(right)) {
        (Some(left_number), Some(right_number)) => {
            right_number.cmp(&left_number).then_with(|| right.cmp(left))
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => right.cmp(left),
    });
    Some(paths)
}

/// Whether a step is the code step for Restart from code.
///
/// Like a review step, the engine does not hardcode one workflow id: any
/// enabled per-task harness step named `code` or running the `code` skill is
/// the lane a task restarts from.
fn is_code_step(step: &Step) -> bool {
    step.enabled
        && step.per_task
        && step.kind == StepKind::Harness
        && (step.id == "code" || step.skill.as_deref() == Some("code"))
}

/// The pinned workflow and the run's record as a read-only review query sees
/// them.
struct RunView {
    issue: PathBuf,
    workflow: Workflow,
    tasks: Issue,
    document: Document,
    replay: RunReplay,
    edge_floor: usize,
    /// Whether a live engine process holds the run lock for this issue.
    ///
    /// `run.md`'s `running:` field is what a crashed engine leaves behind. RSK-06:
    /// a stale `running:` must not block a review action, so the field is
    /// trusted only while [`crate::lock::run_driver`] reports a live holder.
    running_live: bool,
}

/// Read the pinned workflow, validating the graph the run pinned.
fn load_workflow(issue: &Path, action: &str) -> Result<Workflow> {
    let path = layout::pinned_workflow(issue);
    let workflow = match Workflow::read(&path) {
        Ok(workflow) => workflow,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
            return Err(Error::Run(format!(
                "`{}` has no pinned workflow; prepare the run before {action}.",
                path.display()
            )));
        }
        Err(error) => return Err(error),
    };
    workflow.validate()?;
    Ok(workflow)
}

/// Load the run record without taking the run lock or writing a file.
///
/// `None` means the issue folder has no `run.md` yet. The replay is the same
/// reader a resumed runner uses, so eligibility sees the completion sets,
/// attempt windows and `sent-back` rows exactly as the scheduler does.
fn load_view(issue: &Path, action: &str) -> Result<Option<RunView>> {
    load_view_with_liveness(issue, action, None)
}

/// [`load_view`] with an explicit liveness answer.
///
/// A review action re-reads the record while it holds the run lock itself. A
/// `run_driver` probe under that lock would see our own action runner and call
/// a stale `running:` live, so the actions pass the liveness they read before
/// taking the lock: no other process can start driving between that check and
/// the decision, because we hold the lock.
fn load_view_with_liveness(
    issue: &Path,
    action: &str,
    running_live: Option<bool>,
) -> Result<Option<RunView>> {
    let run_path = issue.join("run.md");
    let text = match fs::read_to_string(&run_path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(&run_path, error)),
    };
    let document = Document::parse(&text).map_err(|error| error.at_path(&run_path))?;
    let workflow = load_workflow(issue, action)?;
    let tasks = Issue::open(issue)?;
    let raw_edge_floor = document
        .front
        .get("attempt_window")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let replay = replay_run(&workflow, &document, raw_edge_floor);
    let edge_floor = raw_edge_floor.min(replay.rows.len());
    let running_live = running_live.unwrap_or_else(|| crate::run::state::live_run_holder(issue));
    Ok(Some(RunView {
        issue: issue.to_path_buf(),
        workflow,
        tasks,
        document,
        replay,
        edge_floor,
        running_live,
    }))
}

fn issue_id(issue: &Path) -> String {
    issue
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| issue.display().to_string())
}

fn no_run_record(issue: &Path) -> String {
    no_run_record_for(issue, "requesting changes")
}

fn no_run_record_for(issue: &Path, action: &str) -> String {
    format!(
        "`{}` has no run record yet; start the run before {action}.",
        issue_id(issue)
    )
}

fn closed_record(issue: &Path, status: &str) -> String {
    format!(
        "`{}` is closed (`{status}`); review actions are refused on a closed record — start a new \
         run for more work.",
        issue_id(issue)
    )
}

/// The first open question in the issue folder, if any.
///
/// A question is open while its file's `state:` is `open`, whether it is a
/// question step's numbered file or a harness session's `ask-...` file. An
/// answered or consumed file is no longer open: the engine has a person's
/// answer to act on and the action must not confuse it with a missing one.
fn open_question(view: &RunView) -> Result<Option<PathBuf>> {
    let dir = view.issue.join("questions");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(&dir, error)),
    };
    let mut paths: Vec<PathBuf> = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::result::Result<_, _>>()
        .map_err(|error| Error::io(&dir, error))?;
    paths.retain(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"));
    paths.sort();
    for path in paths {
        let document = Document::read(&path)?;
        if document.front.get("state").map(str::trim) == Some("open") {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Why a merge state refuses the three task-resetting actions, if it does.
///
/// A merge that has started, landed or is in flight closes the code-reset
/// door: code on `main` cannot be un-merged safely from this UI. The record's
/// `running:` field names an in-flight merge; a `merged` row or a resolved task
/// names a landed one; any other non-skipped row of a merge step names a merge
/// that started and did not land.
fn merge_refusal(view: &RunView, action: &str) -> Option<String> {
    if let Some(label) = in_flight_merge(view) {
        return Some(format!(
            "a merge is in flight (`{label}`); wait for it to finish before {action}."
        ));
    }
    if let Some((task, pr)) = view
        .tasks
        .tasks()
        .iter()
        .find_map(|task| task.pr.as_ref().map(|pr| (task, pr)))
    {
        return Some(format!(
            "task {:02} has an open PR merge (PR #{}, {}); a PR merge is open, which means a merge \
             has already started — review actions that reset code are refused until the PR merge \
             is settled. Start a new run for more work.",
            task.number, pr.number, pr.url
        ));
    }
    if let Some(task) = view
        .tasks
        .tasks()
        .iter()
        .find(|task| task.status.is_resolved())
    {
        return Some(format!(
            "task {:02} is resolved, so a merge has already landed for this run; code on `main` \
             cannot be sent back — the merged work is not un-merged, and Request changes, \
             Restart from code and Restore last good are refused for the rest of this run. \
             Start a new run for more work.",
            task.number
        ));
    }
    let mut started: Option<(String, Option<u32>, String)> = None;
    for line in &view.replay.rows {
        let Some(row) = LogRow::parse(line) else {
            continue;
        };
        if row.outcome == "merged" {
            let task = row.task.map_or_else(
                || "the run".to_owned(),
                |number| format!("task {number:02}"),
            );
            return Some(format!(
                "step `{}` landed a merge for {task}; code on `main` cannot be sent back — the \
                 merged work is not un-merged, and review actions that reset code are refused \
                 for the rest of this run. Start a new run for more work.",
                row.step
            ));
        }
        let is_merge_step = view
            .workflow
            .step(&row.step)
            .is_some_and(|step| step.kind == StepKind::Merge);
        if is_merge_step && row.outcome != "skipped" && started.is_none() {
            started = Some((row.step, row.task, row.outcome));
        }
    }
    if let Some((step, task, outcome)) = started {
        let task = task.map_or_else(
            || "the run".to_owned(),
            |number| format!("task {number:02}"),
        );
        return Some(format!(
            "merge step `{step}` has already started for {task} (`{outcome}`); review actions \
             that reset code are refused once a merge has started, for the rest of this run. \
             Start a new run for more work."
        ));
    }
    None
}

/// The `running:` label of an in-flight merge turn, if one is recorded.
///
/// A merge step and the merge's own conflict/fixer turn are all a merge in
/// flight. A merge that already landed is not in flight: a result gate after
/// merges still offers result approval.
fn in_flight_merge(view: &RunView) -> Option<String> {
    if !view.running_live {
        return None;
    }
    let running = view.document.front.get("running")?;
    for entry in running.split(',') {
        let label = entry.trim();
        if label.is_empty() {
            continue;
        }
        let step_id = label.split('@').next().unwrap_or(label);
        let merge_turn = view.workflow.step(step_id).is_some_and(|step| {
            step.kind == StepKind::Merge
                || view.workflow.steps.iter().any(|merge| {
                    merge.kind == StepKind::Merge
                        && (merge.on_conflict.as_deref() == Some(step_id)
                            || merge.on_gate_failed.as_deref() == Some(step_id))
                })
        });
        if merge_turn {
            return Some(label.to_owned());
        }
    }
    None
}

/// The cleanup step and its outcome when cleanup has already started, if it
/// has. A skipped cleanup never ran; a running one or any recorded row for the
/// cleanup step has started it.
fn cleanup_started(view: &RunView) -> Option<(String, String)> {
    if view.running_live
        && let Some(running) = view.document.front.get("running")
    {
        for entry in running.split(',') {
            let label = entry.trim();
            if label.is_empty() {
                continue;
            }
            let step_id = label.split('@').next().unwrap_or(label);
            if view
                .workflow
                .step(step_id)
                .is_some_and(|step| step.kind == StepKind::Cleanup)
            {
                return Some((step_id.to_owned(), "running".to_owned()));
            }
        }
    }
    for line in &view.replay.rows {
        let Some(row) = LogRow::parse(line) else {
            continue;
        };
        if row.outcome == "skipped" {
            continue;
        }
        if view
            .workflow
            .step(&row.step)
            .is_some_and(|step| step.kind == StepKind::Cleanup)
        {
            return Some((row.step, row.outcome));
        }
    }
    None
}

/// How a task has landed, when its record or git says it has.
fn task_landed(view: &RunView, task: &Task) -> Option<String> {
    if let Some(merged) = task
        .merged
        .as_deref()
        .map(str::trim)
        .filter(|merged| !merged.is_empty())
    {
        return Some(format!("recorded merged commit {merged}"));
    }
    if has_merge_row(&view.workflow, &view.replay.rows, task.number) {
        return Some("a successful merge row is recorded".to_owned());
    }
    let repo = Repo::open(&view.issue).ok();
    match crate::merge::verify_task_merge(repo.as_ref(), "main", task, true) {
        crate::merge::MergeVerification::Verified { commit } => {
            Some(format!("merge commit {commit} verified"))
        }
        crate::merge::MergeVerification::Unverified { .. } if task.status.is_resolved() => {
            Some(format!("marked `{}`", task.status))
        }
        _ => None,
    }
}

/// The engine's Skip task decision for one task of a loaded run view.
///
/// The conditions are ordered: open record (a closed record, or one still
/// owing its closing commit, is closed per ADR-0032), existing task, no live
/// driver (or merge turn) holding the run, not already landed, and not already
/// skipped. A hand-written `wontfix` without the engine's marker is allowed:
/// this action is what records the disposition.
fn skip_task_plan(view: &RunView, task: u32) -> Result<SkipTaskEligibility> {
    if is_closed_record(&view.document) {
        let status = view
            .document
            .front
            .get("status")
            .map(str::trim)
            .unwrap_or("closed");
        return Ok(SkipTaskEligibility::Refused {
            reason: format!(
                "`{}` is closed (`{status}`); skipping a task is refused on a closed record — \
                 start a new run for more work.",
                issue_id(&view.issue)
            ),
        });
    }
    let Some(task_record) = view.tasks.task(task) else {
        return Ok(SkipTaskEligibility::Refused {
            reason: format!(
                "task {task:02} is not in `{}`; choose a task this run has.",
                view.issue.display()
            ),
        });
    };
    if view.running_live {
        if let Some(label) = in_flight_merge(view) {
            return Ok(SkipTaskEligibility::Refused {
                reason: format!(
                    "a merge is in flight (`{label}`); wait for it to finish before skipping \
                     task {task:02}."
                ),
            });
        }
        return Ok(SkipTaskEligibility::Refused {
            reason: format!(
                "a live driver holds the run lock for this repository (driving `{}` or another \
                 issue sharing the repository lock); wait for it to stop before skipping \
                 task {task:02}.",
                issue_id(&view.issue)
            ),
        });
    }
    if let Some(pr) = task_record.pr.as_ref() {
        return Ok(SkipTaskEligibility::Refused {
            reason: format!(
                "task {task:02} has an open PR merge (PR #{}, {}); a task cannot be skipped while \
                 a PR merge is open for it — wait for the PR merge to be settled first.",
                pr.number, pr.url
            ),
        });
    }
    if let Some(what) = task_landed(view, task_record) {
        return Ok(SkipTaskEligibility::Refused {
            reason: format!("task {task:02} has already landed ({what}), so it cannot be skipped."),
        });
    }
    if task_record.is_skipped() {
        return Ok(SkipTaskEligibility::Refused {
            reason: format!(
                "task {task:02} is already skipped ({}).",
                task_record.skipped.as_deref().unwrap_or("recorded")
            ),
        });
    }
    Ok(SkipTaskEligibility::Eligible { task })
}

/// The merge state that refuses a Rerun from step, if one is recorded.
///
/// `running:` is read through [`in_flight_merge`], which trusts it only while a
/// live driver holds this issue's lock (`view.running_live`), so a crashed
/// run's stale `running:` never refuses a rerun on its own.
fn rerun_merge_refusal(view: &RunView) -> Option<String> {
    if let Some(label) = in_flight_merge(view) {
        return Some(format!(
            "a merge is in flight (`{label}`); wait for it to finish before rerunning a step."
        ));
    }
    if view
        .replay
        .record
        .iter()
        .any(|note| note.starts_with("push pending:"))
    {
        return Some(
            "a merge push is pending in the run record; resume the run to settle it before \
             rerunning a step."
                .to_owned(),
        );
    }
    if let Some((task, pr)) = view
        .tasks
        .tasks()
        .iter()
        .find_map(|task| task.pr.as_ref().map(|pr| (task, pr)))
    {
        return Some(format!(
            "task {:02} has an open PR merge (PR #{}); resume the run to settle the open PR merge \
             before rerunning a step.",
            task.number, pr.number
        ));
    }
    None
}

/// The engine's Rerun from step decision for a loaded run view.
///
/// Only a non-driving, non-closed run with no merge in flight is offered the
/// action. The target must be an enabled step of the pinned graph, and its
/// un-completed closure is the target plus every enabled step downstream of
/// it. When any task has landed, the closure may contain neither a per-task
/// step nor the merge step: merged work is not un-merged, while rerunning a
/// step strictly downstream of the merge (summary, approve-result, cleanup)
/// is allowed.
fn rerun_from_step_plan(view: &RunView, step: &str) -> Result<RerunFromStepEligibility> {
    if is_closed_record(&view.document) {
        let status = view
            .document
            .front
            .get("status")
            .map(str::trim)
            .unwrap_or("closed");
        return Ok(RerunFromStepEligibility::Refused {
            reason: format!(
                "`{}` is closed (`{status}`); rerunning a step is refused on a closed record — \
                 start a new run for more work.",
                issue_id(&view.issue)
            ),
        });
    }
    if view.running_live {
        return Ok(RerunFromStepEligibility::Refused {
            reason: format!(
                "a live driver holds the run lock for this repository (so `{}` is being driven \
                 or shares its repository lock); wait for it to stop before rerunning a step.",
                issue_id(&view.issue)
            ),
        });
    }
    if let Some(reason) = rerun_merge_refusal(view) {
        return Ok(RerunFromStepEligibility::Refused { reason });
    }
    let Some(target) = view.workflow.step(step) else {
        return Ok(RerunFromStepEligibility::Refused {
            reason: format!(
                "the pinned flow has no step `{step}`; choose a step of the pinned workflow."
            ),
        });
    };
    if !target.enabled {
        return Ok(RerunFromStepEligibility::Refused {
            reason: format!("step `{step}` is disabled in the pinned flow, so it cannot be rerun."),
        });
    }
    let reopened = step_downstream_closure(&view.workflow, step);
    if reopened.is_empty() {
        return Ok(RerunFromStepEligibility::Refused {
            reason: format!("step `{step}` has no enabled step to rerun."),
        });
    }
    let touches_merge_or_task = reopened.iter().any(|id| {
        view.workflow
            .step(id)
            .is_some_and(|step| step.per_task || step.kind == StepKind::Merge)
    });
    if touches_merge_or_task
        && let Some((number, what)) = view
            .tasks
            .tasks()
            .iter()
            .find_map(|task| task_landed(view, task).map(|what| (task.number, what)))
    {
        return Ok(RerunFromStepEligibility::Refused {
            reason: format!(
                "task {number:02} has already landed ({what}); rerunning `{step}` would \
                 un-complete {} — a per-task step or the merge step — and merged work cannot be \
                 un-merged. Rerun a step strictly downstream of the merge (summary, \
                 approve-result, cleanup) instead.",
                reopened.join(", ")
            ),
        });
    }
    Ok(RerunFromStepEligibility::Eligible {
        step: step.to_owned(),
        reopened,
    })
}

/// The engine's Approve held result decision for a loaded run view.
///
/// The conditions are ordered as the spec states them: open record, cleanup
/// not started, no open question, no merge in flight, the durable
/// `held_result: true` marker, and a result gate in the pinned workflow. The
/// result is run-scoped, so no task is consulted.
fn approve_held_result_plan(view: &RunView) -> Result<ApproveHeldResultEligibility> {
    if let Some(status) = view.document.front.get("status")
        && is_closed_status(status.trim())
    {
        return Ok(ApproveHeldResultEligibility::Refused {
            reason: closed_record(&view.issue, status.trim()),
        });
    }
    if let Some((step, outcome)) = cleanup_started(view) {
        return Ok(ApproveHeldResultEligibility::Refused {
            reason: format!(
                "cleanup step `{step}` has already started (`{outcome}`); a held result can only \
                 be approved before cleanup — start a new run for more work."
            ),
        });
    }
    if let Some(path) = open_question(view)? {
        let name = path.strip_prefix(&view.issue).unwrap_or(&path).display();
        return Ok(ApproveHeldResultEligibility::Refused {
            reason: format!(
                "question `{name}` is still open; answer it before approving the held result."
            ),
        });
    }
    if let Some(label) = in_flight_merge(view) {
        return Ok(ApproveHeldResultEligibility::Refused {
            reason: format!(
                "a merge is in flight (`{label}`); wait for it to finish before approving the \
                 held result."
            ),
        });
    }
    let held = view
        .document
        .front
        .get(HELD_RESULT_KEY)
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
    if !held {
        return Ok(ApproveHeldResultEligibility::Refused {
            reason: format!(
                "`{}` has no held result to approve; only an `approve-result` `no` puts the \
                 result on hold — resume the run or answer its question instead.",
                issue_id(&view.issue)
            ),
        });
    }
    let Some(gate) = view.workflow.result_gate() else {
        return Ok(ApproveHeldResultEligibility::Refused {
            reason: format!(
                "`{}` records a held result, but its pinned workflow has no result gate; a \
                 result gate is the question a cleanup waits for, or the canonical \
                 `approve-result` question. The pinned flow is fixed for this run — start a new \
                 run with a flow that has a result gate for more work.",
                issue_id(&view.issue)
            ),
        });
    };
    Ok(ApproveHeldResultEligibility::Eligible {
        gate: gate.id.clone(),
    })
}

/// The engine's Request changes decision for one task of a loaded run view.
///
/// This is the one place the conditions are ordered: open record, existing
/// task, no open question, no merge started/landed/in flight, then a completed
/// per-task review step with a declared `verdict_changes` edge, its real
/// per-task artifact and a round left in the edge's budget.
fn request_changes_plan(view: &RunView, task: u32) -> Result<RequestChangesEligibility> {
    if is_closed_record(&view.document) {
        let status = view
            .document
            .front
            .get("status")
            .map(str::trim)
            .unwrap_or("closed");
        return Ok(RequestChangesEligibility::Refused {
            reason: closed_record(&view.issue, status),
        });
    }
    if view.tasks.task(task).is_none() {
        return Ok(RequestChangesEligibility::Refused {
            reason: format!(
                "task {task:02} is not in `{}`; choose a task this run has.",
                view.issue.display()
            ),
        });
    }
    if let Some(path) = open_question(view)? {
        let name = path.strip_prefix(&view.issue).unwrap_or(&path).display();
        return Ok(RequestChangesEligibility::Refused {
            reason: format!(
                "question `{name}` is still open; answer it before requesting changes."
            ),
        });
    }
    if let Some(reason) = merge_refusal(view, "requesting changes") {
        return Ok(RequestChangesEligibility::Refused { reason });
    }
    if view.running_live {
        return Ok(RequestChangesEligibility::Refused {
            reason: format!(
                "a live driver holds the run lock for this repository; wait for it to stop \
                 before requesting changes for task {task:02}."
            ),
        });
    }

    let candidates: Vec<&Step> = view
        .workflow
        .steps
        .iter()
        .filter(|step| is_review_step(step))
        .collect();
    if candidates.is_empty() {
        return Ok(RequestChangesEligibility::Refused {
            reason: "the pinned flow has no per-task review step, so Request changes cannot \
                     apply to this run; the pinned flow is fixed for this run — start a new run \
                     with a flow that has a review step and a `verdict_changes` edge."
                .to_owned(),
        });
    }
    let with_edge: Vec<(&Step, &Edge)> = candidates
        .iter()
        .filter_map(|step| {
            step.edges
                .iter()
                .find(|edge| edge.when == Trigger::VerdictChanges)
                .map(|edge| (*step, edge))
        })
        .collect();
    if with_edge.is_empty() {
        let names = candidates
            .iter()
            .map(|step| format!("`{}`", step.id))
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(RequestChangesEligibility::Refused {
            reason: format!(
                "review step {names} declares no `verdict_changes` edge saying where the work \
                 goes, so Request changes cannot apply to this run; the pinned flow is fixed for \
                 this run — start a new run with a flow whose review step declares that edge."
            ),
        });
    }
    let names = with_edge
        .iter()
        .map(|(step, _)| format!("`{}`", step.id))
        .collect::<Vec<_>>()
        .join(", ");
    let completed: Vec<(&Step, &Edge)> = with_edge
        .into_iter()
        .filter(|(step, _)| {
            view.replay
                .completed
                .get(&step.id)
                .is_some_and(|numbers| numbers.contains(&task))
        })
        .collect();
    if completed.is_empty() {
        return Ok(RequestChangesEligibility::Refused {
            reason: format!(
                "task {task:02} has no completed review step yet; wait for {names} to finish \
                 before requesting changes."
            ),
        });
    }

    let mut refusal: Option<String> = None;
    for (step, edge) in completed {
        let Some(artifact) = artifact_name_for(step, Some(task)) else {
            refusal.get_or_insert_with(|| {
                format!(
                    "review step `{}` declares no artifact, so task {task:02} has no review \
                     result to act on; give the step a `produces` file.",
                    step.id
                )
            });
            continue;
        };
        if let Err(error) = Document::read(view.issue.join(&artifact)) {
            refusal.get_or_insert_with(|| {
                format!(
                    "the review artifact `{artifact}` for task {task:02} is missing or unreadable \
                     ({error}); rerun review before requesting changes."
                )
            });
            continue;
        }
        let rounds = edge_rounds_in(
            &view.replay.rows,
            task_edge_floor(
                &view.replay.task_windows,
                view.edge_floor,
                &step.id,
                Some(task),
            )
            .max(step_window_floor(&view.replay.step_windows, &step.id)),
            &step.id,
            edge,
            Some(task),
        );
        let budget = edge.budget();
        if rounds >= budget {
            refusal.get_or_insert_with(|| {
                format!(
                    "`{}`'s `verdict_changes` edge to `{}` has spent its budget of {budget} for \
                     task {task:02}; the pinned flow is fixed for this run — start a new run \
                     with a larger edge budget.",
                    step.id, edge.to
                )
            });
            continue;
        }
        return Ok(RequestChangesEligibility::Eligible {
            review_step: step.id.clone(),
            target: edge.to.clone(),
            round: rounds + 1,
            budget,
        });
    }
    Ok(RequestChangesEligibility::Refused {
        reason: refusal.unwrap_or_else(|| {
            format!(
                "task {task:02} has no review step that can send its work back; check the \
                 pinned flow's review step and edge budget — the pinned flow is fixed for this \
                 run, so a new run with a review edge is needed."
            )
        }),
    })
}

/// The engine's Restart from code decision for one task of a loaded run view.
///
/// The conditions are ordered as the spec states them: open record, no open
/// question, no merge started/landed/in flight, an existing task, an enabled
/// per-task code step in the pinned graph, and code work already started for
/// that task (a recorded, valid branch or a code row). Nothing is mutated.
fn restart_from_code_plan(view: &RunView, task: u32) -> Result<RestartFromCodeEligibility> {
    if is_closed_record(&view.document) {
        let status = view
            .document
            .front
            .get("status")
            .map(str::trim)
            .unwrap_or("closed");
        return Ok(RestartFromCodeEligibility::Refused {
            reason: closed_record(&view.issue, status),
        });
    }
    if let Some(path) = open_question(view)? {
        let name = path.strip_prefix(&view.issue).unwrap_or(&path).display();
        return Ok(RestartFromCodeEligibility::Refused {
            reason: format!(
                "question `{name}` is still open; answer it before restarting from code."
            ),
        });
    }
    if let Some(reason) = merge_refusal(view, "restarting from code") {
        return Ok(RestartFromCodeEligibility::Refused { reason });
    }
    if view.running_live {
        return Ok(RestartFromCodeEligibility::Refused {
            reason: format!(
                "a live driver holds the run lock for this repository; wait for it to stop \
                 before restarting task {task:02} from code."
            ),
        });
    }
    let Some(task_record) = view.tasks.task(task) else {
        return Ok(RestartFromCodeEligibility::Refused {
            reason: format!(
                "task {task:02} is not in `{}`; choose a task this run has.",
                view.issue.display()
            ),
        });
    };
    let Some(code_step) = view.workflow.steps.iter().find(|step| is_code_step(step)) else {
        return Ok(RestartFromCodeEligibility::Refused {
            reason: "the pinned flow has no enabled per-task code step, so Restart from code \
                     cannot apply to this run; the pinned flow is fixed for this run — start a \
                     new run with a flow that has a per-task `code` harness step."
                .to_owned(),
        });
    };
    if let Some(branch) = task_record.branch.as_deref()
        && !valid_task_branch(task_record.number, branch)
    {
        return Ok(RestartFromCodeEligibility::Refused {
            reason: format!(
                "task {task:02} records `{branch}`, which is not a branch this task may own; \
                 fix the `**Branch:**` line in `{}` before restarting from code.",
                task_record.path.display()
            ),
        });
    }
    if let Some(branch) = task_record.branch.as_deref()
        && let Ok(repo) = Repo::open(&view.issue)
        && !crate::worktree::branch_exists(&repo, branch)?
    {
        return Ok(RestartFromCodeEligibility::Refused {
            reason: format!(
                "task {task:02} records branch `{branch}`, but that branch does not exist in \
                 `{}`; restore the branch or clear the `**Branch:**` line before restarting \
                 from code.",
                repo.root.display()
            ),
        });
    }
    let has_code_row = view
        .replay
        .rows
        .iter()
        .filter_map(|line| LogRow::parse(line))
        .any(|row| row.step == code_step.id && row.task == Some(task));
    if task_record.branch.is_none() && !has_code_row {
        return Ok(RestartFromCodeEligibility::Refused {
            reason: format!(
                "task {task:02} has no recorded branch or code row yet; run code for it before \
                 restarting from code."
            ),
        });
    }
    Ok(RestartFromCodeEligibility::Eligible {
        code_step: code_step.id.clone(),
        reopened: view.workflow.per_task_downstream_of(&code_step.id),
    })
}

/// The engine's Restore last good decision for one task of a loaded run view.
///
/// The conditions are ordered as the spec states them: open record, no open
/// question, no merge started/landed/in flight, an existing task, an enabled
/// per-task code step in the pinned graph, the task's recorded branch (and its
/// repository) existing, and code work already started for that task. The
/// recorded branch is the only branch considered; nothing is guessed from the
/// task's title and nothing is mutated.
fn restore_last_good_plan(view: &RunView, task: u32) -> Result<RestoreLastGoodEligibility> {
    if is_closed_record(&view.document) {
        let status = view
            .document
            .front
            .get("status")
            .map(str::trim)
            .unwrap_or("closed");
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: closed_record(&view.issue, status),
        });
    }
    if let Some(path) = open_question(view)? {
        let name = path.strip_prefix(&view.issue).unwrap_or(&path).display();
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "question `{name}` is still open; answer it before restoring the last good state."
            ),
        });
    }
    if let Some(reason) = merge_refusal(view, "restoring the last good state") {
        return Ok(RestoreLastGoodEligibility::Refused { reason });
    }
    if view.running_live {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "a live driver holds the run lock for this repository; wait for it to stop \
                 before restoring task {task:02}'s last good state."
            ),
        });
    }
    let Some(task_record) = view.tasks.task(task) else {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "task {task:02} is not in `{}`; choose a task this run has.",
                view.issue.display()
            ),
        });
    };
    let Some(code_step) = view.workflow.steps.iter().find(|step| is_code_step(step)) else {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: "the pinned flow has no enabled per-task code step, so Restore last good \
                     cannot apply to this run; the pinned flow is fixed for this run — start a \
                     new run with a flow that has a per-task `code` harness step."
                .to_owned(),
        });
    };
    let Some(branch) = task_record.branch.as_deref() else {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "task {task:02} has no recorded branch yet; run code for it before restoring its \
                 last good state."
            ),
        });
    };
    if !valid_task_branch(task_record.number, branch) {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "task {task:02} records `{branch}`, which is not a branch this task may own; fix \
                 the `**Branch:**` line in `{}` before restoring its last good state.",
                task_record.path.display()
            ),
        });
    }
    let repo = match Repo::open(&view.issue) {
        Ok(repo) => repo,
        Err(_) => {
            return Ok(RestoreLastGoodEligibility::Refused {
                reason: format!(
                    "task {task:02} records branch `{branch}`, but the issue folder `{}` is not \
                     a git repository; open the task branch's repository before restoring the \
                     last good state.",
                    view.issue.display()
                ),
            });
        }
    };
    if !crate::worktree::branch_exists(&repo, branch)? {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "task {task:02} records branch `{branch}`, but that branch does not exist in \
                 `{}`; restore the branch or clear the `**Branch:**` line before restoring its \
                 last good state.",
                repo.root.display()
            ),
        });
    }
    if let Some(reason) = crate::worktree::restore_blocker(&repo, task_record)? {
        return Ok(RestoreLastGoodEligibility::Refused { reason });
    }
    let has_code_row = view
        .replay
        .rows
        .iter()
        .filter_map(|line| LogRow::parse(line))
        .any(|row| row.step == code_step.id && row.task == Some(task));
    let has_changes = match crate::worktree::task_has_changes(&repo, task_record) {
        Ok(changes) => changes,
        Err(error) => {
            return Ok(RestoreLastGoodEligibility::Refused {
                reason: format!(
                    "task {task:02}'s branch `{branch}` cannot be read for restoring its last \
                     good state: {error}"
                ),
            });
        }
    };
    if !has_code_row && !has_changes {
        return Ok(RestoreLastGoodEligibility::Refused {
            reason: format!(
                "task {task:02} has no code work to restore yet on branch `{branch}`; run code \
                 for it before restoring its last good state."
            ),
        });
    }
    Ok(RestoreLastGoodEligibility::Eligible {
        branch: branch.to_owned(),
        code_step: code_step.id.clone(),
        reopened: view.workflow.per_task_downstream_of(&code_step.id),
    })
}

/// The read-only eligibility query for one task of one run.
///
/// It reads the pinned workflow, `run.md`, the task files and the open question
/// files without taking the run lock and without writing anything, so a view
/// can ask why an action is unavailable without racing the engine.
pub fn eligibility(issue: &Path, task: u32) -> Result<ReviewEligibility> {
    match load_view(issue, "taking a review action")? {
        Some(view) => Ok(ReviewEligibility {
            task,
            request_changes: request_changes_plan(&view, task)?,
            restart_from_code: restart_from_code_plan(&view, task)?,
            restore_last_good: restore_last_good_plan(&view, task)?,
            approve_held_result: approve_held_result_plan(&view)?,
            skip_task: skip_task_plan(&view, task)?,
        }),
        None => Ok(ReviewEligibility {
            task,
            request_changes: RequestChangesEligibility::Refused {
                reason: no_run_record(issue),
            },
            restart_from_code: RestartFromCodeEligibility::Refused {
                reason: no_run_record_for(issue, "restarting from code"),
            },
            restore_last_good: RestoreLastGoodEligibility::Refused {
                reason: no_run_record_for(issue, "restoring the last good state"),
            },
            approve_held_result: ApproveHeldResultEligibility::Refused {
                reason: no_run_record_for(issue, "approving the held result"),
            },
            skip_task: SkipTaskEligibility::Refused {
                reason: no_run_record_for(issue, "skipping a task"),
            },
        }),
    }
}

/// The read-only eligibility query for Approve held result, run-scoped.
///
/// It reads the pinned workflow and `run.md` without taking the run lock or
/// writing a file, and returns the same decision the action's pre-check uses.
/// The task-scoped [`eligibility`] query carries the identical verdict in its
/// `approve_held_result` field.
pub fn held_result_eligibility(issue: &Path) -> Result<ApproveHeldResultEligibility> {
    match load_view(issue, "approving the held result")? {
        Some(view) => approve_held_result_plan(&view),
        None => Ok(ApproveHeldResultEligibility::Refused {
            reason: no_run_record_for(issue, "approving the held result"),
        }),
    }
}

/// The read-only eligibility query for Skip task, task-scoped.
///
/// The same verdict the task-scoped [`eligibility`] query carries in its
/// `skip_task` field; it takes no lock and writes nothing.
pub fn skip_task_eligibility(issue: &Path, task: u32) -> Result<SkipTaskEligibility> {
    match load_view(issue, "skipping a task")? {
        Some(view) => skip_task_plan(&view, task),
        None => Ok(SkipTaskEligibility::Refused {
            reason: no_run_record_for(issue, "skipping a task"),
        }),
    }
}

/// The read-only eligibility query for Rerun from step.
///
/// It reads the pinned workflow, `run.md` and the task files without taking
/// the run lock or writing a file, and returns the same decision the action's
/// pre-check uses.
pub fn rerun_from_step_eligibility(issue: &Path, step: &str) -> Result<RerunFromStepEligibility> {
    match load_view(issue, "rerunning a step")? {
        Some(view) => rerun_from_step_plan(&view, step),
        None => Ok(RerunFromStepEligibility::Refused {
            reason: no_run_record_for(issue, "rerunning a step"),
        }),
    }
}

/// Send one task back along its completed review step's `verdict_changes` edge.
///
/// The note is mandatory and is persisted as the round's durable finding under
/// `findings/`; the model's review artifact is left untouched. The engine
/// checks eligibility first, then takes the run lock (the same lock a driving
/// runner holds) and re-checks before writing, so a refusal writes nothing and
/// a concurrent writer cannot slip between the check and the row. A refusal is
/// returned as [`RequestChangesOutcome::Refused`] with an actionable sentence;
/// only an engine or I/O failure is an `Err`.
///
/// On success the returned [`RequestChangesApplied`] names the round, the
/// review step and target, and the finding file relative to `issue`. The run's
/// next step is to continue from the un-completed target: a rebuilt runner
/// replays the `sent-back` row from `run.md`, and the next code attempt's
/// prompt names the finding.
pub fn request_changes(issue: &Path, task: u32, note: &str) -> Result<RequestChangesOutcome> {
    if note.trim().is_empty() {
        return Ok(RequestChangesOutcome::Refused {
            reason: "Write what should change before sending it back.".to_owned(),
        });
    }

    // Check before acquiring the run lock: a refusal must write no file at all,
    // including the lock file a runner keeps in its folder.
    let Some(view) = load_view(issue, "requesting changes")? else {
        return Ok(RequestChangesOutcome::Refused {
            reason: no_run_record(issue),
        });
    };
    if let RequestChangesEligibility::Refused { reason } = request_changes_plan(&view, task)? {
        return Ok(RequestChangesOutcome::Refused { reason });
    }
    let running_live = view.running_live;
    let workflow = view.workflow.clone();

    // Reuse the scheduler's own record writers and edge helpers under the
    // engine's run lock. The runner never dispatches a session here: the
    // action only needs its loaded state and its `take_edge`.
    let mut runner = match action_runner(issue, workflow) {
        Ok(runner) => runner,
        Err(error) => {
            if let Some(reason) = lock_contention_reason(&error) {
                return Ok(RequestChangesOutcome::Refused { reason });
            }
            return Err(error);
        }
    };

    // Re-read under the lock: the state that will be mutated is the state the
    // record holds now, not the state the pre-check saw.
    let Some(view) = load_view_with_liveness(issue, "requesting changes", Some(running_live))?
    else {
        return Ok(RequestChangesOutcome::Refused {
            reason: no_run_record(issue),
        });
    };
    let (review_step, target, round, budget) = match request_changes_plan(&view, task)? {
        RequestChangesEligibility::Eligible {
            review_step,
            target,
            round,
            budget,
        } => (review_step, target, round, budget),
        RequestChangesEligibility::Refused { reason } => {
            return Ok(RequestChangesOutcome::Refused { reason });
        }
    };
    let task_record = view.tasks.task(task).cloned().ok_or_else(|| {
        Error::Run(format!(
            "task {task:02} is not in `{}`",
            view.issue.display()
        ))
    })?;
    let applied =
        runner.apply_request_changes(&task_record, &review_step, &target, round, budget, note)?;
    Ok(RequestChangesOutcome::Applied(applied))
}

/// Build the scheduler runner an action reuses for its own record helpers and
/// the engine's run lock.
///
/// The harness is never dispatched: a review action replays the loaded state
/// and writes its record, and the caller drives the continuation afterwards.
fn action_runner(issue: &Path, workflow: Workflow) -> Result<Runner<NoopHarness>> {
    let repo = Repo::open(issue).ok();
    let mut config =
        RunnerConfig::with_factory(issue.to_path_buf(), workflow, SharedHarness(NoopHarness));
    config.workdir = repo
        .as_ref()
        .map_or_else(|| issue.to_path_buf(), |repo| repo.root.clone());
    config.repo = repo;
    config.log = Box::new(NullLog);
    // A review action writes only `.scratch/` records, so a person's uncommitted
    // changes outside `.scratch/` must not fail a plan-eligible action at build.
    // `require_main_checkout` still runs unconditionally in `Runner::build`, and
    // `config.policy` stays `None` (`load_run` loads the pinned policy itself).
    config.require_clean = false;
    Runner::resume_with_factory(config)
}

/// The `Refused` reason when `action_runner` lost the lock to a racing driver.
///
/// A driver starting between the plan pre-check and lock acquisition is a
/// lock-contention refusal, not an engine failure: mapping it here keeps the
/// caller from turning contention into a failed run.
fn lock_contention_reason(error: &Error) -> Option<String> {
    if let Error::Run(message) = error
        && message.contains("another warp-flow process is already driving this run")
    {
        return Some(format!(
            "a live driver holds the run lock for this repository ({message}); wait for it to stop and try again."
        ));
    }
    None
}

/// Reopen one task's code lane with a fresh, durable attempt window.
///
/// The action is task-scoped: only the selected task's code step and the
/// per-task steps downstream of it in the pinned workflow are un-completed, and
/// only that lane's attempt and edge-round counters start again. Plan/analysis,
/// every other task, the journal rows, prior findings and the pinned graph stay
/// untouched. The action checks eligibility before taking the run lock and
/// re-checks under it, so a refusal writes nothing at all and a concurrent
/// writer cannot slip between the check and the window marker.
///
/// The returned [`RestartFromCodeApplied`] names the reopened steps and the
/// row boundary of the fresh window. The run's next step is to drive from the
/// un-completed code step: a rebuilt runner replays the task window from
/// `run.md` and runs only that task's lane.
pub fn restart_from_code(issue: &Path, task: u32) -> Result<RestartFromCodeOutcome> {
    // Check before acquiring the run lock: a refusal must write no file at all,
    // including the lock file a runner keeps in its folder.
    let Some(view) = load_view(issue, "restarting from code")? else {
        return Ok(RestartFromCodeOutcome::Refused {
            reason: no_run_record_for(issue, "restarting from code"),
        });
    };
    if let RestartFromCodeEligibility::Refused { reason } = restart_from_code_plan(&view, task)? {
        return Ok(RestartFromCodeOutcome::Refused { reason });
    }
    let running_live = view.running_live;
    let workflow = view.workflow.clone();
    let mut runner = match action_runner(issue, workflow) {
        Ok(runner) => runner,
        Err(error) => {
            if let Some(reason) = lock_contention_reason(&error) {
                return Ok(RestartFromCodeOutcome::Refused { reason });
            }
            return Err(error);
        }
    };

    // Re-read under the lock: the state that will be mutated is the state the
    // record holds now, not the state the pre-check saw.
    let Some(view) = load_view_with_liveness(issue, "restarting from code", Some(running_live))?
    else {
        return Ok(RestartFromCodeOutcome::Refused {
            reason: no_run_record_for(issue, "restarting from code"),
        });
    };
    let code_step = match restart_from_code_plan(&view, task)? {
        RestartFromCodeEligibility::Eligible { code_step, .. } => code_step,
        RestartFromCodeEligibility::Refused { reason } => {
            return Ok(RestartFromCodeOutcome::Refused { reason });
        }
    };
    let task_record = view.tasks.task(task).cloned().ok_or_else(|| {
        Error::Run(format!(
            "task {task:02} is not in `{}`",
            view.issue.display()
        ))
    })?;
    let applied = runner.apply_restart_from_code(&task_record, &code_step)?;
    Ok(RestartFromCodeOutcome::Applied(applied))
}

/// Discard one task's uncommitted and committed work back to its base state.
///
/// Only the branch the task file records is reset, with `main`'s merge base
/// with that branch as its base state: the task's worktree is removed (with
/// its uncommitted changes) and the branch is moved back to the base commit.
/// Every other branch, `main`, the task's branch record, the issue folder's
/// findings, repairs, attempts and journal rows stay in place. Nothing is
/// pushed.
///
/// The action checks eligibility before taking the run lock and re-checks under
/// it, so a refusal writes nothing at all (not even the run lock's file) and a
/// concurrent writer cannot slip between the check and the reset. An accepted
/// action first writes the Paused record (with a `**Record:**` note that the
/// restore is being applied) and then resets the branch and removes the
/// worktree; only after the reset succeeds does it record its decision in
/// `run.md`'s `restored:` list, open a fresh attempt window for the task's
/// lane, un-complete that lane and leave the run Paused at the task's code
/// step; it starts no session. If the reset fails, the Paused record stays
/// and a repair names the failure. A later resume reattaches the recorded
/// branch at its base and runs code freshly.
///
/// The returned [`RestoreLastGoodApplied`] names the branch, its base, the
/// removed worktree, the reopened lane and the window boundary. The caller must
/// not drive the run after this action: the engine has already recorded Paused.
pub fn restore_last_good(issue: &Path, task: u32) -> Result<RestoreLastGoodOutcome> {
    // Check before acquiring the run lock: a refusal must write no file at all,
    // including the lock file a runner keeps in its folder.
    let Some(view) = load_view(issue, "restoring the last good state")? else {
        return Ok(RestoreLastGoodOutcome::Refused {
            reason: no_run_record_for(issue, "restoring the last good state"),
        });
    };
    if let RestoreLastGoodEligibility::Refused { reason } = restore_last_good_plan(&view, task)? {
        return Ok(RestoreLastGoodOutcome::Refused { reason });
    }
    let running_live = view.running_live;
    let workflow = view.workflow.clone();
    let mut runner = match action_runner(issue, workflow) {
        Ok(runner) => runner,
        Err(error) => {
            if let Some(reason) = lock_contention_reason(&error) {
                return Ok(RestoreLastGoodOutcome::Refused { reason });
            }
            return Err(error);
        }
    };

    // Re-read under the lock: the state that will be mutated is the state the
    // record holds now, not the state the pre-check saw.
    let Some(view) =
        load_view_with_liveness(issue, "restoring the last good state", Some(running_live))?
    else {
        return Ok(RestoreLastGoodOutcome::Refused {
            reason: no_run_record_for(issue, "restoring the last good state"),
        });
    };
    let (branch, code_step) = match restore_last_good_plan(&view, task)? {
        RestoreLastGoodEligibility::Eligible {
            branch, code_step, ..
        } => (branch, code_step),
        RestoreLastGoodEligibility::Refused { reason } => {
            return Ok(RestoreLastGoodOutcome::Refused { reason });
        }
    };
    let task_record = view.tasks.task(task).cloned().ok_or_else(|| {
        Error::Run(format!(
            "task {task:02} is not in `{}`",
            view.issue.display()
        ))
    })?;
    let repo = Repo::open(issue)?;
    // Record the Paused state and the decision before anything destructive.
    // A crash or write failure from here on leaves a durable record that the
    // restore was requested instead of discarding the work silently.
    runner.begin_restore_last_good(&task_record, &code_step, &branch)?;
    let restored = match crate::worktree::restore_task_branch(&repo, &task_record) {
        Ok(restored) => restored,
        Err(error) => {
            // The record is already written; keep it Paused, name the failure
            // in a repair and surface the error to the caller.
            runner.record_restore_failure(&task_record, &code_step, &error);
            return Err(error);
        }
    };
    let applied = runner.apply_restore_last_good(&task_record, &code_step, &restored)?;
    Ok(RestoreLastGoodOutcome::Applied(applied))
}

/// Approve a result an earlier `approve-result` `no` left on hold.
///
/// The action is accepted only in the durable held state of a still-open run:
/// `run.md` carries `held_result: true`, the pinned workflow has a result gate,
/// cleanup has not started, no question is open and no merge is in flight. It
/// records the later approval durably without rewriting the earlier `no` or
/// opening a new question, clears the held marker, marks the result gate
/// satisfied with a `done` row and leaves the run ready to continue so cleanup
/// follows the documented summary -> approve-result -> cleanup order.
///
/// The check runs before the run lock and again under it, so a refusal writes
/// nothing at all (not even the lock's file) and a concurrent writer cannot
/// slip between the check and the approval. The caller must drive the run
/// after an applied action for cleanup to run.
pub fn approve_held_result(issue: &Path) -> Result<ApproveHeldResultOutcome> {
    let no_record = || no_run_record_for(issue, "approving the held result");
    let Some(view) = load_view(issue, "approving the held result")? else {
        return Ok(ApproveHeldResultOutcome::Refused {
            reason: no_record(),
        });
    };
    if let ApproveHeldResultEligibility::Refused { reason } = approve_held_result_plan(&view)? {
        return Ok(ApproveHeldResultOutcome::Refused { reason });
    }
    let running_live = view.running_live;
    let workflow = view.workflow.clone();
    let mut runner = match action_runner(issue, workflow) {
        Ok(runner) => runner,
        Err(error) => {
            if let Some(reason) = lock_contention_reason(&error) {
                return Ok(ApproveHeldResultOutcome::Refused { reason });
            }
            return Err(error);
        }
    };

    // Re-read under the lock: the held state that will be approved is the
    // state the record holds now, not the state the pre-check saw.
    let Some(view) =
        load_view_with_liveness(issue, "approving the held result", Some(running_live))?
    else {
        return Ok(ApproveHeldResultOutcome::Refused {
            reason: no_record(),
        });
    };
    let gate = match approve_held_result_plan(&view)? {
        ApproveHeldResultEligibility::Eligible { gate } => gate,
        ApproveHeldResultEligibility::Refused { reason } => {
            return Ok(ApproveHeldResultOutcome::Refused { reason });
        }
    };
    let applied = runner.apply_approve_held_result(&gate)?;
    Ok(ApproveHeldResultOutcome::Applied(applied))
}

/// Record a durable skip disposition on one task and note it in `run.md`.
///
/// The reason is required, sanitized and bounded. The action is refused on a
/// closed record (including one still owing its closing commit), while a live
/// driver holds the run lock or drives a merge, when the task has landed
/// (`**Merged:**`, a merge row, a verified merge or `resolved`), and when the
/// task does not exist. It writes `**Status:** wontfix` and the engine-owned
/// `**Skipped:** <reason> · <timestamp>` line to the task file in one atomic
/// write, then appends `**Record:** task NN skipped: <reason>` to `run.md`; no
/// fake success row is written. The checks run before the run lock and again
/// under it, so a refusal writes nothing at all. A skipped task is no work for
/// per-task steps and the merge queue; the caller continues the run.
pub fn skip_task(issue: &Path, task: u32, reason: &str) -> Result<SkipTaskOutcome> {
    let Some(reason) = sanitize_skip_reason(reason) else {
        return Ok(SkipTaskOutcome::Refused {
            reason: "Write why the task is being skipped before skipping it.".to_owned(),
        });
    };
    // Check before acquiring the run lock: a refusal must write no file at all,
    // including the lock file a runner keeps in its folder.
    let Some(view) = load_view(issue, "skipping a task")? else {
        return Ok(SkipTaskOutcome::Refused {
            reason: no_run_record_for(issue, "skipping a task"),
        });
    };
    if let SkipTaskEligibility::Refused { reason } = skip_task_plan(&view, task)? {
        return Ok(SkipTaskOutcome::Refused { reason });
    }
    let running_live = view.running_live;
    let workflow = view.workflow.clone();
    let mut runner = match action_runner(issue, workflow) {
        Ok(runner) => runner,
        Err(error) => {
            if let Some(reason) = lock_contention_reason(&error) {
                return Ok(SkipTaskOutcome::Refused { reason });
            }
            return Err(error);
        }
    };

    // Re-read under the lock: the state mutated is the state the record holds
    // now, not the state the pre-check saw.
    let Some(view) = load_view_with_liveness(issue, "skipping a task", Some(running_live))? else {
        return Ok(SkipTaskOutcome::Refused {
            reason: no_run_record_for(issue, "skipping a task"),
        });
    };
    if let SkipTaskEligibility::Refused { reason } = skip_task_plan(&view, task)? {
        return Ok(SkipTaskOutcome::Refused { reason });
    }
    let task_record = view.tasks.task(task).cloned().ok_or_else(|| {
        Error::Run(format!(
            "task {task:02} is not in `{}`",
            view.issue.display()
        ))
    })?;
    let applied = runner.apply_skip_task(&task_record, &reason)?;
    Ok(SkipTaskOutcome::Applied(applied))
}

/// Record a fresh attempt window from one step and un-complete its downstream
/// closure.
///
/// Eligibility is checked before the run lock and again under it: the run must
/// be non-driving and non-closed, no merge may be in flight, the step must be
/// enabled, and when any task has landed the closure may contain neither a
/// per-task step nor the merge step. The action writes `step_windows:
/// <step>@<row index>` to `run.md`'s front matter, un-completes the target and
/// every enabled downstream step for all tasks, resets those steps' in-memory
/// attempt counters, and records a `**Record:**` note; earlier rows, durable
/// rounds and archives stay. The caller drives the continuation.
pub fn rerun_from_step(issue: &Path, step: &str) -> Result<RerunFromStepOutcome> {
    let Some(view) = load_view(issue, "rerunning a step")? else {
        return Ok(RerunFromStepOutcome::Refused {
            reason: no_run_record_for(issue, "rerunning a step"),
        });
    };
    if let RerunFromStepEligibility::Refused { reason } = rerun_from_step_plan(&view, step)? {
        return Ok(RerunFromStepOutcome::Refused { reason });
    }
    let running_live = view.running_live;
    let workflow = view.workflow.clone();
    let mut runner = match action_runner(issue, workflow) {
        Ok(runner) => runner,
        Err(error) => {
            if let Some(reason) = lock_contention_reason(&error) {
                return Ok(RerunFromStepOutcome::Refused { reason });
            }
            return Err(error);
        }
    };

    let Some(view) = load_view_with_liveness(issue, "rerunning a step", Some(running_live))? else {
        return Ok(RerunFromStepOutcome::Refused {
            reason: no_run_record_for(issue, "rerunning a step"),
        });
    };
    if let RerunFromStepEligibility::Refused { reason } = rerun_from_step_plan(&view, step)? {
        return Ok(RerunFromStepOutcome::Refused { reason });
    }
    let applied = runner.apply_rerun_from_step(step)?;
    Ok(RerunFromStepOutcome::Applied(applied))
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// The durable finding a person recorded for `round` of `step`'s return to
    /// one task, or for any task when `task` is `None`.
    ///
    /// Findings are numbered by `next_number`, so the newest is the highest
    /// number; the read-back mirrors `latest_repair_for`, and the round in the
    /// front matter keeps an older note from being named as the current round's
    /// finding.
    pub(crate) fn finding_for_round(
        &self,
        step: &str,
        task: Option<u32>,
        round: u32,
    ) -> Option<PathBuf> {
        let dir = self.issue.join("findings");
        let paths = markdown_files_newest_first(&dir)?;
        let wanted_task = task.map(|number| format!("{number:02}"));
        for path in paths {
            let Ok(document) = Document::read(&path) else {
                continue;
            };
            if document.front.get("step") != Some(step) {
                continue;
            }
            if let Some(wanted) = &wanted_task
                && document.front.get("task") != Some(wanted.as_str())
            {
                continue;
            }
            let found_round = document
                .front
                .get("round")
                .and_then(|value| value.trim().parse::<u32>().ok());
            if found_round != Some(round) {
                continue;
            }
            return Some(path);
        }
        None
    }

    /// The newest finding a person recorded for `step` and `task`, or for any
    /// task when `task` is `None`.
    ///
    /// A restarted task's edge window starts again, so its round number can
    /// move back while an earlier finding remains part of the task's history;
    /// this read-back is what keeps that prior finding visible in the next
    /// prompt instead of presenting a clean slate.
    pub(crate) fn latest_finding_for(&self, step: &str, task: Option<u32>) -> Option<PathBuf> {
        let paths = markdown_files_newest_first(&self.issue.join("findings"))?;
        let wanted_task = task.map(|number| format!("{number:02}"));
        for path in paths {
            let Ok(document) = Document::read(&path) else {
                continue;
            };
            if document.front.get("step") != Some(step) {
                continue;
            }
            if let Some(wanted) = &wanted_task
                && document.front.get("task") != Some(wanted.as_str())
            {
                continue;
            }
            return Some(path);
        }
        None
    }

    /// Write one finding file and return its path relative to the issue folder.
    fn write_finding(
        &self,
        step: &Step,
        task: &Task,
        edge: &Edge,
        round: u32,
        budget: u32,
        note: &str,
    ) -> Result<PathBuf> {
        let dir = self.issue.join("findings");
        let number = next_number(&dir)?;
        let name = PathBuf::from(format!("findings/{number:02}.md"));
        let path = self.issue.join(&name);

        let mut front = FrontMatter::new();
        front.set("kind", "finding");
        front.set("step", step.id.clone());
        front.set("task", format!("{:02}", task.number));
        front.set("round", round.to_string());
        front.set("budget", budget.to_string());
        front.set("edge", edge.key());
        front.set("source", "request-changes");
        front.set("at", timestamp(SystemTime::now()));

        let mut body = format!(
            "# Finding {number:02}: {} sent task {:02} back to `{}` (round {round} of {budget})\n\n\
             A person requested changes on task {:02} `{}` and wrote:\n\n",
            step.id, task.number, edge.to, task.number, task.title
        );
        body.push_str(note);
        if !note.ends_with('\n') {
            body.push('\n');
        }

        Document::new(front, body).write_atomic(&path)?;
        Ok(name)
    }

    /// Persist the note as the round's finding and take the review step's edge.
    ///
    /// The finding is written first so a `sent-back` row never points at a
    /// missing note; if taking the edge fails unexpectedly the finding is
    /// removed again, and the scheduler's own `take_edge` records the round and
    /// un-completes the span.
    fn apply_request_changes(
        &mut self,
        task: &Task,
        review_step: &str,
        target: &str,
        round: u32,
        budget: u32,
        note: &str,
    ) -> Result<RequestChangesApplied> {
        let step = self.workflow.step(review_step).cloned().ok_or_else(|| {
            Error::Run(format!(
                "the pinned workflow no longer has review step `{review_step}`"
            ))
        })?;
        let edge = step
            .edges
            .iter()
            .find(|edge| edge.when == Trigger::VerdictChanges && edge.to == target)
            .cloned()
            .ok_or_else(|| {
                Error::Run(format!(
                    "step `{review_step}` no longer declares a `verdict_changes` edge to \
                     `{target}`"
                ))
            })?;
        let attempt = self
            .attempts
            .get(&(step.id.clone(), Some(task.number)))
            .copied()
            .or_else(|| {
                self.newest_row(&step.id, Some(task.number))
                    .map(|row| row.attempt)
            })
            .unwrap_or(1)
            .max(1);

        let finding = self.write_finding(&step, task, &edge, round, budget, note)?;
        let outcome = self.take_edge(
            &step,
            &edge,
            Some(task),
            attempt,
            EdgeSource {
                failure: None,
                answer: None,
            },
        )?;
        match outcome {
            EdgeOutcome::Looped => Ok(RequestChangesApplied {
                task: task.number,
                review_step: step.id,
                target: edge.to,
                round,
                budget,
                finding,
            }),
            _ => {
                let _ = fs::remove_file(self.issue.join(&finding));
                Err(Error::Run(format!(
                    "the `{}` edge to `{}` did not take a round for task {:02}",
                    step.id, edge.to, task.number
                )))
            }
        }
    }

    /// Record one task's skip disposition and the record note that names it.
    ///
    /// The task file is the durable source and is written first; the `run.md`
    /// note is appended and the record written once, with no fake success row.
    fn apply_skip_task(&mut self, task: &Task, reason: &str) -> Result<SkipTaskApplied> {
        let mut issue = Issue::open(&self.issue)?;
        let at = timestamp(SystemTime::now());
        let skipped = issue.set_skipped(task.number, reason, &at)?;
        let record = format!("task {:02} skipped: {reason}", task.number);
        if !self.record.iter().any(|note| note == &record) {
            self.record.push(record.clone());
        }
        self.write_run()?;
        Ok(SkipTaskApplied {
            task: task.number,
            reason: reason.to_owned(),
            skipped,
            record,
        })
    }

    /// Record a fresh attempt window from `step` and un-complete its closure.
    ///
    /// The target and every enabled step downstream of it are cleared for all
    /// tasks, their in-memory attempt counters start again, and the window
    /// boundary is written into `run.md`'s `step_windows` field in the same
    /// write. The journal rows, durable rounds and archives stay.
    fn apply_rerun_from_step(&mut self, step: &str) -> Result<RerunFromStepApplied> {
        let target = self.workflow.step(step).cloned().ok_or_else(|| {
            Error::Run(format!("the pinned workflow no longer has step `{step}`"))
        })?;
        if !target.enabled {
            return Err(Error::Run(format!(
                "the pinned workflow's `{step}` step is disabled and cannot be rerun"
            )));
        }
        let reopened = step_downstream_closure(&self.workflow, step);
        if reopened.is_empty() || !reopened.iter().any(|id| id == step) {
            return Err(Error::Run(format!(
                "the pinned workflow's `{step}` step has no enabled closure to rerun"
            )));
        }
        let attempt_window = self.rows.len();
        for id in &reopened {
            self.done.remove(id);
            self.completed.remove(id);
        }
        let closure: BTreeSet<String> = reopened.iter().cloned().collect();
        self.attempts.retain(|(id, _), _| !closure.contains(id));
        let window = StepWindow {
            step: step.to_owned(),
            floor: attempt_window,
            steps: closure,
        };
        self.step_windows.push(window);
        let record = format!(
            "rerun from `{step}` @ {} (reopened: {})",
            timestamp(SystemTime::now()),
            reopened.join(", ")
        );
        self.record.push(record.clone());
        self.write_run()?;
        Ok(RerunFromStepApplied {
            step: step.to_owned(),
            reopened,
            attempt_window,
            window: format!("{step}@{attempt_window}"),
            record,
        })
    }

    /// Reopen one task's code lane and record its fresh attempt window.
    ///
    /// The pinned workflow's dependency resolver names the lane; only that
    /// task's completed steps are cleared, its reopened lane's attempt counters
    /// are dropped, and its window boundary is recorded before `run.md` is
    /// written. The journal and every other task stay exactly as they were.
    fn apply_restart_from_code(
        &mut self,
        task: &Task,
        code_step: &str,
    ) -> Result<RestartFromCodeApplied> {
        if !self.workflow.step(code_step).is_some_and(is_code_step) {
            return Err(Error::Run(format!(
                "the pinned workflow no longer has enabled per-task code step `{code_step}`"
            )));
        }
        let reopened = self.workflow.per_task_downstream_of(code_step);
        if reopened.is_empty() || !reopened.iter().any(|id| id == code_step) {
            return Err(Error::Run(format!(
                "the pinned workflow's `{code_step}` step is not a per-task step"
            )));
        }
        let attempt_window = self.rows.len();
        self.uncomplete_span(&reopened, Some(task.number));
        let lane: BTreeSet<String> = reopened.iter().cloned().collect();
        self.attempts
            .retain(|(step, number), _| !(*number == Some(task.number) && lane.contains(step)));
        let label = running_label(code_step, Some(task.number));
        let record = format!(
            "{label} @ {} (restart from code)",
            timestamp(SystemTime::now())
        );
        self.task_windows.insert(
            task.number,
            TaskWindow {
                code_step: code_step.to_owned(),
                floor: attempt_window,
                steps: lane,
            },
        );
        self.restarted.push(record.clone());
        self.write_run()?;
        Ok(RestartFromCodeApplied {
            task: task.number,
            code_step: code_step.to_owned(),
            reopened,
            attempt_window,
            record,
        })
    }

    /// Record a Restore last good request before the destructive reset.
    ///
    /// The record names the task, the branch and the paused position at its
    /// code step, plus a `**Record:**` note that the restore is being applied.
    /// Writing this before the branch reset and worktree removal is what makes
    /// a crash or a failed reset leave a durable Paused record instead of
    /// discarding the work silently. Nothing in the lane is un-completed yet.
    fn begin_restore_last_good(
        &mut self,
        task: &Task,
        code_step: &str,
        branch: &str,
    ) -> Result<()> {
        if !self.workflow.step(code_step).is_some_and(is_code_step) {
            return Err(Error::Run(format!(
                "the pinned workflow no longer has enabled per-task code step `{code_step}`"
            )));
        }
        let reopened = self.workflow.per_task_downstream_of(code_step);
        if reopened.is_empty() || !reopened.iter().any(|id| id == code_step) {
            return Err(Error::Run(format!(
                "the pinned workflow's `{code_step}` step is not a per-task step"
            )));
        }
        let label = running_label(code_step, Some(task.number));
        self.status = RunStatus::Paused;
        // The record names where the paused run will continue: the selected
        // task's code step.
        self.current_step = Some(label);
        self.record.push(format!(
            "restore of task {:02} requested: resetting the branch `{branch}` to its base",
            task.number
        ));
        self.note = Some(format!(
            "task {:02} restore requested; resetting branch `{branch}` to its last good state",
            task.number
        ));
        self.write_run()
    }

    /// Name a failed restore in a repair while the Paused record stays.
    ///
    /// Best effort: the caller still returns the original reset error, and a
    /// failure to write this repair must not hide it.
    fn record_restore_failure(&self, task: &Task, code_step: &str, error: &Error) {
        let Some(step) = self.workflow.step(code_step) else {
            return;
        };
        let failure = Failure {
            outcome: FailureOutcome::Failed,
            summary: format!(
                "restore of task {:02} requested, but resetting its branch failed: {error}",
                task.number
            ),
            detail: Some(error.to_string()),
        };
        let _ = self.write_repair(step, Some(task), 1, &failure);
    }

    /// Reset one task's lane to its base and leave the run paused at code.
    ///
    /// The branch and worktree were already reset by the caller under this
    /// runner's lock, after [`Self::begin_restore_last_good`] wrote the Paused
    /// record. Only the selected task's code step and the per-task steps
    /// downstream of it are un-completed, its reopened lane's attempt counters
    /// start again, and the window boundary, the durable `restored:` decision,
    /// Paused status and the paused position at the code step are written in
    /// one `run.md` write. No session is dispatched.
    fn apply_restore_last_good(
        &mut self,
        task: &Task,
        code_step: &str,
        restored: &TaskBranchRestore,
    ) -> Result<RestoreLastGoodApplied> {
        if !self.workflow.step(code_step).is_some_and(is_code_step) {
            return Err(Error::Run(format!(
                "the pinned workflow no longer has enabled per-task code step `{code_step}`"
            )));
        }
        let reopened = self.workflow.per_task_downstream_of(code_step);
        if reopened.is_empty() || !reopened.iter().any(|id| id == code_step) {
            return Err(Error::Run(format!(
                "the pinned workflow's `{code_step}` step is not a per-task step"
            )));
        }
        let attempt_window = self.rows.len();
        self.uncomplete_span(&reopened, Some(task.number));
        let lane: BTreeSet<String> = reopened.iter().cloned().collect();
        self.attempts
            .retain(|(step, number), _| !(*number == Some(task.number) && lane.contains(step)));
        let label = running_label(code_step, Some(task.number));
        let record = format!(
            "{label} @ {} (restore last good)",
            timestamp(SystemTime::now())
        );
        self.task_windows.insert(
            task.number,
            TaskWindow {
                code_step: code_step.to_owned(),
                floor: attempt_window,
                steps: lane,
            },
        );
        self.restored.push(record.clone());
        self.status = RunStatus::Paused;
        // The record names where the paused run will continue: the selected
        // task's code step. `status: paused` is what says no session is
        // running, and the next resume drains this position before running.
        self.current_step = Some(label);
        self.note = Some(format!(
            "task {:02} restored to its last good state; resume to run `{code_step}` again",
            task.number
        ));
        self.write_run()?;
        Ok(RestoreLastGoodApplied {
            task: task.number,
            branch: restored.branch.clone(),
            base: restored.base.clone(),
            code_step: code_step.to_owned(),
            reopened,
            attempt_window,
            record,
            removed_worktree: restored.removed_worktree.clone(),
        })
    }

    /// Record the later approval of a held result and satisfy its gate.
    ///
    /// The caller re-checked the durable held state under this runner's lock.
    /// The earlier `no` question stays consumed and unchanged; this writes one
    /// durable record line naming the approval and the gate's `done` row, so a
    /// resumed runner replays the gate as satisfied and runs the cleanup that
    /// follows it. The held marker is cleared in the same write.
    fn apply_approve_held_result(&mut self, gate: &str) -> Result<ApproveHeldResultApplied> {
        let step = self.workflow.step(gate).cloned().ok_or_else(|| {
            Error::Run(format!(
                "the pinned workflow no longer has result gate `{gate}`"
            ))
        })?;
        if !step.enabled || step.kind != StepKind::Question {
            return Err(Error::Run(format!(
                "`{gate}` is not an enabled question step, so it cannot be the result gate"
            )));
        }
        if !self
            .workflow
            .result_gate()
            .is_some_and(|result_gate| result_gate.id == gate)
        {
            return Err(Error::Run(format!(
                "`{gate}` is not the result gate the cleanup waits for"
            )));
        }
        if !self.held_result {
            return Err(Error::Run(format!(
                "`{}` has no held result to approve",
                self.issue_name()
            )));
        }
        let attempt = self
            .newest_row(gate, None)
            .map(|row| row.attempt)
            .unwrap_or(1)
            .max(1);
        let record = format!(
            "{gate} @ {} (held result approved)",
            timestamp(SystemTime::now())
        );
        self.held_result = false;
        self.record.push(record.clone());
        self.note = None;
        self.record_row(&step, None, attempt, "done")?;
        // The held result's later approval is now part of the record; the
        // closing report must name it too, before cleanup removes the task
        // branches its changed-files section reads.
        self.refresh_summary()?;
        Ok(ApproveHeldResultApplied {
            gate: gate.to_owned(),
            record,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    const WORKFLOW: &str = r#"
schema = 3
name = "review"
revision = 1

[[step]]
id = "merge"
kind = "merge"

[[step]]
id = "cleanup"
kind = "cleanup"
"#;

    /// One synthetic run view with `running:` recorded as `running` and an
    /// explicit liveness answer.
    fn view(running: &str, running_live: bool) -> RunView {
        let dir = TempDir::new();
        let issue = dir.path().join("demo");
        std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
        let workflow = Workflow::parse(WORKFLOW).expect("workflow parses");
        let tasks = Issue::open(&issue).expect("issue opens");
        let text = format!(
            "---\nissue: demo\nworkflow: review\nrevision: 1\nstatus: blocked\n\
             running: {running}\n---\n\n# Run: review\n"
        );
        let document = Document::parse(&text).expect("run.md parses");
        RunView {
            issue,
            workflow,
            tasks,
            document,
            replay: RunReplay {
                rows: Vec::new(),
                done: BTreeSet::new(),
                completed: std::collections::BTreeMap::new(),
                attempts: std::collections::BTreeMap::new(),
                record: Vec::new(),
                task_windows: std::collections::BTreeMap::new(),
                step_windows: Vec::new(),
            },
            edge_floor: 0,
            running_live,
        }
    }

    /// RSK-06: a `running:` field left by a crashed engine is not trusted when
    /// no live process holds the run lock, so it cannot block the actions.
    #[test]
    fn stale_running_is_ignored_without_a_live_holder() {
        let stale_merge = view("merge@01", false);
        assert_eq!(in_flight_merge(&stale_merge), None);
        let stale_cleanup = view("cleanup", false);
        assert_eq!(cleanup_started(&stale_cleanup), None);
    }

    #[test]
    fn a_live_holder_still_makes_running_trustworthy() {
        let live_merge = view("merge@01", true);
        assert_eq!(
            in_flight_merge(&live_merge),
            Some("merge@01".to_owned()),
            "a live merge holder is still an in-flight merge"
        );
        let live_cleanup = view("cleanup", true);
        assert_eq!(
            cleanup_started(&live_cleanup),
            Some(("cleanup".to_owned(), "running".to_owned())),
            "a live cleanup holder has still started cleanup"
        );
    }

    const PR_WORKFLOW: &str = r#"
schema = 3
name = "review-pr"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
per_task = true
depends_on = ["code"]
edges = [{ to = "code", when = "verdict_changes", max = 2 }]

[[step]]
id = "merge"
kind = "merge"
per_task = true
depends_on = ["review"]
"#;

    fn task_md(extra: &str) -> String {
        format!(
            "# 01: First task\n\n\
             **What to build:** a thing.\n\
             **Blocked by:** None\n\
             **Status:** ready-for-agent\n\
             **Category:** feature\n\
             {extra}\n\
             - [ ] done\n"
        )
    }

    /// A loaded synthetic run view with task 01 on disk; returns the `TempDir`
    /// so the fixture folder outlives the view.
    fn file_view(
        task_extra: &str,
        status: &str,
        front_extra: &str,
        running_live: bool,
    ) -> (TempDir, RunView) {
        let dir = TempDir::new();
        let issue = dir.path().join("demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("issues/01-first.md"), task_md(task_extra)).expect("task file");
        let workflow = Workflow::parse(PR_WORKFLOW).expect("workflow parses");
        workflow.validate().expect("workflow validates");
        fs::write(layout::pinned_workflow(&issue), PR_WORKFLOW).expect("pinned workflow");
        let text = format!(
            "---\nissue: demo\nworkflow: review-pr\nrevision: 1\nstatus: {status}\n\
             {front_extra}---\n\n# Run: review-pr\n"
        );
        fs::write(issue.join("run.md"), &text).expect("run.md written");
        let document = Document::parse(&text).expect("run.md parses");
        let tasks = Issue::open(&issue).expect("issue opens");
        (
            dir,
            RunView {
                issue,
                workflow,
                tasks,
                document,
                replay: RunReplay {
                    rows: Vec::new(),
                    done: BTreeSet::new(),
                    completed: std::collections::BTreeMap::new(),
                    attempts: std::collections::BTreeMap::new(),
                    record: Vec::new(),
                    task_windows: std::collections::BTreeMap::new(),
                    step_windows: Vec::new(),
                },
                edge_floor: 0,
                running_live,
            },
        )
    }

    fn complete_review_for_task_1(view: &mut RunView) {
        let review = view.workflow.step("review").expect("review step");
        view.replay
            .completed
            .entry("review".to_owned())
            .or_default()
            .insert(1);
        let artifact = artifact_name_for(review, Some(1)).expect("review artifact name");
        let path = view.issue.join(&artifact);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("artifact parent");
        }
        fs::write(path, "---\nverdict: ready\n---\n\nLooks good.\n").expect("review artifact");
    }

    #[test]
    fn an_open_pr_refuses_review_resets_skip_and_rerun_without_being_landed() {
        let pr_line = format!(
            "**PR:** #5 https://github.com/o/r/pull/5 head {}",
            "1".repeat(40)
        );
        let (_dir, view) = file_view(&pr_line, "blocked", "", false);
        let task_record = view.tasks.task(1).expect("task 1");
        assert!(task_record.pr.is_some(), "PR line parsed");

        let refusal = merge_refusal(&view, "requesting changes").expect("merge refusal");
        assert!(
            refusal.contains("PR #5") && refusal.contains("PR merge"),
            "{refusal}"
        );

        match request_changes_plan(&view, 1).expect("request plan") {
            RequestChangesEligibility::Refused { reason } => {
                assert!(
                    reason.contains("PR #5") && reason.contains("open"),
                    "{reason}"
                );
            }
            other => panic!("open PR must refuse request_changes: {other:?}"),
        }
        match restart_from_code_plan(&view, 1).expect("restart plan") {
            RestartFromCodeEligibility::Refused { reason } => {
                assert!(
                    reason.contains("PR #5") && reason.contains("open"),
                    "{reason}"
                );
            }
            other => panic!("open PR must refuse restart_from_code: {other:?}"),
        }
        match restore_last_good_plan(&view, 1).expect("restore plan") {
            RestoreLastGoodEligibility::Refused { reason } => {
                assert!(
                    reason.contains("PR #5") && reason.contains("open"),
                    "{reason}"
                );
            }
            other => panic!("open PR must refuse restore_last_good: {other:?}"),
        }
        assert!(
            task_landed(&view, task_record).is_none(),
            "an open PR is not reported as landed"
        );
        match skip_task_plan(&view, 1).expect("skip plan") {
            SkipTaskEligibility::Refused { reason } => {
                assert!(
                    reason.contains("PR #5") && reason.contains("cannot be skipped"),
                    "{reason}"
                );
            }
            other => panic!("open PR must refuse skip_task: {other:?}"),
        }
        let rerun_reason = rerun_merge_refusal(&view).expect("rerun refusal");
        assert!(rerun_reason.contains("PR #5"), "{rerun_reason}");

        // Public apply entry points also refuse without touching the task file.
        match request_changes(&view.issue, 1, "Please redo").expect("request action") {
            RequestChangesOutcome::Refused { reason } => {
                assert!(reason.contains("PR #5"), "{reason}")
            }
            other => panic!("expected refusal: {other:?}"),
        }
        match skip_task(&view.issue, 1, "park").expect("skip action") {
            SkipTaskOutcome::Refused { reason } => assert!(reason.contains("PR #5"), "{reason}"),
            other => panic!("expected refusal: {other:?}"),
        }
        assert_eq!(
            Issue::open(&view.issue)
                .expect("reopen")
                .task(1)
                .map(|t| t.status.as_str()),
            Some("ready-for-agent")
        );
    }

    #[test]
    fn closed_record_semantics_and_live_driver_refusals_match_across_plans() {
        // Closed status still owing its closing commit is not closed per ADR-0032.
        let (_dir, mut closing_view) = file_view("", "done", "pending_commit: done\n", false);
        complete_review_for_task_1(&mut closing_view);
        assert!(
            matches!(
                request_changes_plan(&closing_view, 1).expect("plan"),
                RequestChangesEligibility::Eligible { .. }
            ),
            "pending_commit: done is refused by closed-record checks, not is_closed_status"
        );

        // Without pending_commit the record is closed for all four plans.
        let (_dir, closed_view) = file_view("", "done", "", false);
        assert!(matches!(
            request_changes_plan(&closed_view, 1).expect("plan"),
            RequestChangesEligibility::Refused { .. }
        ));
        assert!(matches!(
            restart_from_code_plan(&closed_view, 1).expect("plan"),
            RestartFromCodeEligibility::Refused { .. }
        ));
        assert!(matches!(
            restore_last_good_plan(&closed_view, 1).expect("plan"),
            RestoreLastGoodEligibility::Refused { .. }
        ));

        // Positive control: with no live driver, review completion is Eligible.
        let (_dir, mut live_view) = file_view("", "blocked", "", false);
        complete_review_for_task_1(&mut live_view);
        assert!(matches!(
            request_changes_plan(&live_view, 1).expect("plan"),
            RequestChangesEligibility::Eligible { .. }
        ));
        // A live driver holding the repository lock refuses at plan level.
        live_view.running_live = true;
        match request_changes_plan(&live_view, 1).expect("plan") {
            RequestChangesEligibility::Refused { reason } => {
                assert!(
                    reason.contains("live driver holds the run lock"),
                    "{reason}"
                );
            }
            other => panic!("live driver must refuse request_changes: {other:?}"),
        }
        match restart_from_code_plan(&live_view, 1).expect("plan") {
            RestartFromCodeEligibility::Refused { reason } => {
                assert!(
                    reason.contains("live driver holds the run lock"),
                    "{reason}"
                );
            }
            other => panic!("live driver must refuse restart_from_code: {other:?}"),
        }
        match restore_last_good_plan(&live_view, 1).expect("plan") {
            RestoreLastGoodEligibility::Refused { reason } => {
                assert!(
                    reason.contains("live driver holds the run lock"),
                    "{reason}"
                );
            }
            other => panic!("live driver must refuse restore_last_good: {other:?}"),
        }
        assert!(matches!(
            skip_task_plan(&live_view, 1).expect("plan"),
            SkipTaskEligibility::Refused { .. }
        ));
        assert!(matches!(
            rerun_from_step_plan(&live_view, "code").expect("plan"),
            RerunFromStepEligibility::Refused { .. }
        ));

        // Held `RunLock` on disk also produces `Refused` from public apply,
        // never an `Err` escaping into the host's fail_run.
        let lock = crate::lock::RunLock::acquire(&live_view.issue).expect("hold run lock");
        assert!(crate::run::state::live_run_holder(&live_view.issue));
        assert!(matches!(
            request_changes(&live_view.issue, 1, "note").expect("apply"),
            RequestChangesOutcome::Refused { .. }
        ));
        assert!(matches!(
            restart_from_code(&live_view.issue, 1).expect("apply"),
            RestartFromCodeOutcome::Refused { .. }
        ));
        assert!(matches!(
            restore_last_good(&live_view.issue, 1).expect("apply"),
            RestoreLastGoodOutcome::Refused { .. }
        ));
        drop(lock);
    }

    #[test]
    fn rerun_merge_refusal_ignores_stale_running_without_a_live_holder() {
        let stale = view("merge@01", false);
        assert_eq!(rerun_merge_refusal(&stale), None);
        assert!(
            !matches!(
                rerun_from_step_plan(&stale, "merge").expect("rerun plan"),
                RerunFromStepEligibility::Refused { ref reason } if reason.contains("merge")
            ),
            "stale running: merge@01 with no live lock holder must not refuse rerun"
        );

        let live = view("merge@01", true);
        let reason = rerun_merge_refusal(&live).expect("live merge refuses rerun");
        assert!(reason.contains("merge@01"), "{reason}");
    }

    fn git_cmd(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn action_runner_ignores_user_dirt_outside_scratch_but_keeps_main_checkout() {
        let dir = TempDir::new();
        let root = dir.path();
        git_cmd(root, &["init", "--initial-branch=main", "--quiet"]);
        git_cmd(root, &["config", "user.email", "engine@example.com"]);
        git_cmd(root, &["config", "user.name", "Engine Probe"]);
        git_cmd(root, &["config", "commit.gpgsign", "false"]);
        fs::write(root.join("readme.md"), "base\n").expect("readme");

        let issue = root.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("issues/01-first.md"), task_md("")).expect("task");
        fs::write(layout::pinned_workflow(&issue), PR_WORKFLOW).expect("workflow");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: review-pr\nrevision: 1\nstatus: blocked\n---\n\n# Run\n",
        )
        .expect("run.md");
        git_cmd(root, &["add", "-A"]);
        git_cmd(root, &["commit", "--quiet", "-m", "fixture"]);

        fs::write(root.join("user-uncommitted.txt"), "person's work\n").expect("dirty file");
        let workflow = Workflow::parse(PR_WORKFLOW).expect("workflow parses");
        let runner = action_runner(&issue, workflow.clone())
            .expect("review action runner succeeds on dirty user tree outside .scratch");
        // A second action runner contending for the live lock gets a lock
        // error that maps to a Refused reason rather than an engine failure.
        let contention = action_runner(&issue, workflow.clone())
            .err()
            .expect("second action_runner cannot take the held lock");
        assert!(
            lock_contention_reason(&contention).is_some(),
            "{contention}"
        );
        drop(runner);

        git_cmd(root, &["checkout", "--quiet", "-b", "not-main"]);
        assert!(
            action_runner(&issue, workflow).is_err(),
            "require_main_checkout still refuses a non-main checkout for review actions"
        );
    }
}
