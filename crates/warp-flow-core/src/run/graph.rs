//! The graph as a run sees it: what is ready, what is done, and the record's
//! edges back.
//!
//! A pass collects the enabled steps whose dependencies are done and expands a
//! `per_task` step across the ready tasks it has not run for yet. A rework edge
//! is the one loop the graph allows (ADR-0016); every round is a `sent-back` row
//! in `run.md`, so a resumed run continues the budget instead of starting over.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::SystemTime;

use super::*;

/// What a step's artifact says about its work.
pub(crate) struct VerdictDecision {
    /// Which trigger the step's own artifact raised, if any.
    pub(crate) trigger: Option<Trigger>,
    /// Why the artifact could not be read as a verdict.
    pub(crate) failure: Option<Failure>,
}

impl VerdictDecision {
    /// The decision for a step that declares no verdict edge.
    pub(crate) fn none() -> Self {
        Self {
            trigger: None,
            failure: None,
        }
    }
}

/// What a step that ran inline does with its verdict, once read.
pub(crate) enum VerdictStep {
    /// The step finished with nothing sending the work back.
    Ready,
    /// The step's `changes` verdict took its edge: the work went back, and the
    /// step is not done.
    Looped,
    /// The step took an edge whose budget was spent with `on_exhausted =
    /// "block"`: the run stops here.
    Stopped(RunStatus),
    /// The artifact was unreadable or outside the vocabulary: the attempt
    /// failed and its repair names the file. `blocked` is `true` when the
    /// attempt budget is spent and the run must stop here.
    Retried {
        /// Whether the budget is spent, so the caller blocks the run.
        blocked: bool,
    },
}

/// The verdict a step wrote into its artifact, before any edge is taken.
pub(crate) enum Verdict {
    /// The step finished: `verdict: ready`, a blank value, or no verdict line.
    Ready,
    /// The step sent its work back to the step it reworks: `verdict: changes`.
    Changes,
    /// The artifact is missing or says something the engine cannot act on. The
    /// report becomes a failed attempt; the verdict is never guessed.
    Refused(Failure),
}

/// What taking one of a step's edges did, for the caller to apply the step's
/// real result.
///
/// `on_exhausted = "continue"` is where a lie used to be written: a failed
/// gate became `passed` and a rejected question `done`. Exhaustion therefore
/// reports whether the trigger was a success (the step may finish normally) or
/// a failure/rejection (its ordinary failure has already been recorded).
pub(crate) enum EdgeOutcome {
    /// The round was within budget: the `sent-back` row is recorded and the
    /// target's span is un-completed, so the run walks back.
    Looped,
    /// The edge's budget is spent with `on_exhausted = "continue"` and the
    /// trigger is a success (`gate_passed`, `verdict_ready`, `answer_yes`):
    /// the step finishes as it would have without the edge.
    Succeeded,
    /// The edge's budget is spent with `on_exhausted = "continue"` and the
    /// trigger is a failure or rejection: the step's ordinary failure was
    /// recorded (row and repair) and `blocked` says whether its attempt budget
    /// is spent too.
    Failed {
        /// Whether the step's attempt budget is now spent, so the run stops.
        blocked: bool,
    },
    /// The edge's budget is spent with `on_exhausted = "block"`: the run
    /// stops here and the status is already recorded.
    Stopped(RunStatus),
}

/// The step's own result that raised an edge, so an edge whose budget is spent
/// can keep the real failure or rejection instead of turning it into success.
pub(crate) struct EdgeSource<'a> {
    /// The failed attempt's failure when the trigger is a failure.
    pub(crate) failure: Option<&'a Failure>,
    /// The person's answer when the trigger is a question answer.
    pub(crate) answer: Option<&'a str>,
}

/// Whether a trigger is the success half of its pair.
///
/// Only these may let a step complete when their edge's budget is spent with
/// `on_exhausted = "continue"`; a failure or rejection keeps its consequence.
fn edge_succeeds(trigger: Trigger) -> bool {
    matches!(
        trigger,
        Trigger::GatePassed | Trigger::VerdictReady | Trigger::AnswerYes
    )
}

/// The failure a spent `on_exhausted = "continue"` edge leaves in force when
/// its trigger is a failure or rejection.
///
/// A gate or harness failure keeps its own failure (the gate's exit/tail or a
/// session's reason). A `verdict_changes` or `answer_no` has no separate
/// failure object, so the rejection itself becomes the failure the repair
/// names, together with the budget that was spent.
fn exhausted_failure(
    step: &Step,
    task: Option<&Task>,
    edge: &Edge,
    budget: u32,
    target: &str,
    source: &EdgeSource<'_>,
) -> Failure {
    match edge.when {
        Trigger::GateFailed | Trigger::Blocked => match source.failure {
            Some(failure) => Failure {
                outcome: failure.outcome,
                summary: failure.summary.clone(),
                detail: failure.detail.clone(),
            },
            None => Failure {
                outcome: if step.kind == StepKind::Gate {
                    FailureOutcome::Failed
                } else {
                    FailureOutcome::Blocked
                },
                summary: format!(
                    "step `{}` failed and its `{}` edge to `{target}` spent its budget of \
                     {budget}; `on_exhausted = \"continue\"` does not pass a failure",
                    step.id,
                    edge.when.as_str()
                ),
                detail: Some(format!(
                    "`edges = [{{ to = \"{target}\", when = \"{}\", max = {budget}, \
                     on_exhausted = \"continue\" }}]`",
                    edge.when.as_str()
                )),
            },
        },
        Trigger::VerdictChanges => {
            let name = artifact_name(step, task).unwrap_or_else(|| "its artifact".to_owned());
            Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` wrote `{name}` with `verdict: changes`, and its \
                     `verdict_changes` edge to `{target}` spent its budget of {budget}; \
                     `on_exhausted = \"continue\"` does not turn a rejection into ready",
                    step.id
                ),
                detail: Some(format!(
                    "`edges = [{{ to = \"{target}\", when = \"verdict_changes\", max = {budget}, \
                     on_exhausted = \"continue\" }}]`"
                )),
            }
        }
        Trigger::AnswerNo => {
            let answer = source.answer.unwrap_or("no");
            Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "question `{}` was answered `no` and its `answer_no` edge to `{target}` \
                     spent its budget of {budget}; a rejection is not permission to continue",
                    step.id
                ),
                detail: Some(format!(
                    "the answer was: {answer}\n\n`edges = [{{ to = \"{target}\", when = \
                     \"answer_no\", max = {budget}, on_exhausted = \"continue\" }}]`; raise the \
                     edge's budget or ask the person again"
                )),
            }
        }
        // Success triggers never reach the failure path (`edge_succeeds` is
        // checked first); this arm keeps the match exhaustive.
        Trigger::VerdictReady | Trigger::GatePassed | Trigger::AnswerYes => Failure {
            outcome: FailureOutcome::Blocked,
            summary: format!(
                "step `{}`'s `{}` edge to `{target}` spent its budget of {budget}",
                step.id,
                edge.when.as_str()
            ),
            detail: None,
        },
    }
}

/// Remove the run's landed work: each merged task's worktree and branch, then
/// whatever git still lists (ADR-0021).
///
/// Idempotent: a worktree or branch that is already gone is skipped, so a
/// resumed cleanup finishes what a failed one started. A branch is deleted with
/// `-D`: every task here is resolved and landed on `main`, and a squash merge
/// (K01) leaves no ancestry for `-d` to accept.
pub(crate) fn run_cleanup(repo: &Repo, tasks: &[Task]) -> Result<StepOutcome> {
    let mut removed = 0usize;
    let mut skipped = 0usize;
    let mut left = 0usize;
    for task in tasks {
        // A skipped task was never merged: its branch and worktree are debris
        // for gc, not cleanup's to remove (ADR-0033).
        if task.is_skipped() {
            left += 1;
            continue;
        }
        // A branch or worktree is removed only on the strength of a verified
        // merge (ADR-0031). The caller already filters by verified settlement;
        // this second check keeps a direct caller honest.
        if !crate::merge::verify_task_merge(Some(repo), "main", task, true).is_verified() {
            skipped += 1;
            continue;
        }
        // The task file records the branch the engine created (a clash appends
        // a suffix); with the worktree already gone the same record names the
        // branch. A task with no recorded branch has no worktree this run may
        // remove: guessing the name from its title could delete another issue
        // folder's worktree and branch.
        let branch = match TaskWorktree::find(repo, task)? {
            Some(worktree) => {
                let branch = worktree.branch.clone();
                worktree.remove(true)?;
                branch
            }
            None => match task.branch.clone() {
                Some(branch) => branch,
                None => continue,
            },
        };
        let listed = git(&repo.root, &["branch", "--list", "--", &branch])?;
        require_git(&listed, "list the task branch", &repo.root)?;
        if String::from_utf8_lossy(&listed.stdout).trim().is_empty() {
            removed += 1;
            continue;
        }
        let deleted = git(&repo.root, &["branch", "-D", "--", &branch])?;
        require_git(
            &deleted,
            &format!("delete the merged branch `{branch}`"),
            &repo.root,
        )?;
        removed += 1;
    }
    let pruned = crate::worktree::prune(repo)?;
    let skipped_note = if skipped > 0 {
        format!("; skipped {skipped} task(s) whose merge does not verify")
    } else {
        String::new()
    };
    let left_note = if left > 0 {
        format!("; left {left} skipped task(s) in place for gc")
    } else {
        String::new()
    };
    Ok(StepOutcome::Done {
        wrote: Vec::new(),
        text: format!(
            "cleaned up {removed} merged task(s); pruned {pruned} worktree(s){skipped_note}{left_note}"
        ),
    })
}

/// Un-complete `span` for `task` in the given completion sets.
///
/// This is the one implementation of what taking an edge clears: a resumed
/// runner replays it from the log rows and the scheduler applies it to its own
/// sets, so the two cannot disagree about the span that walks back.
pub(crate) fn uncomplete_span_in(
    done: &mut BTreeSet<String>,
    completed: &mut BTreeMap<String, BTreeSet<u32>>,
    span: &[String],
    task: Option<u32>,
) {
    for id in span {
        done.remove(id);
        match task {
            Some(number) => {
                if let Some(numbers) = completed.get_mut(id) {
                    numbers.remove(&number);
                }
            }
            None => {
                completed.remove(id);
            }
        }
    }
}

/// How many times `step` has taken `edge` for `task` in `rows`.
///
/// `edge_floor` is where a person's retry opened a new attempt window: only the
/// rounds after it count against the edge's budget. The shared reader serves
/// both the scheduler and the read-only review-action query, so a person's
/// Request changes and a model's `changes` verdict spend the same budget.
pub(crate) fn edge_rounds_in(
    rows: &[String],
    edge_floor: usize,
    step: &str,
    edge: &Edge,
    task: Option<u32>,
) -> u32 {
    let key = format!("sent-back:{}", edge.key());
    rows.iter()
        .skip(edge_floor)
        .filter_map(|line| LogRow::parse(line))
        .filter(|row| row.step == step && row.task == task && row.outcome == key)
        .count() as u32
}

/// The run record field that names each task's fresh attempt window.
pub(crate) const TASK_WINDOWS_KEY: &str = "task_attempt_windows";

/// The run record field that names each rerun-from-step window.
pub(crate) const STEP_WINDOWS_KEY: &str = "step_windows";

/// The run record field that says why each task's fresh attempt window opened.
pub(crate) const RESTARTED_KEY: &str = "restarted";

/// The run record field that says which tasks were restored to last good, and
/// why their fresh attempt windows opened.
pub(crate) const RESTORED_KEY: &str = "restored";

/// The run record field that names the steps that fell back to the harness
/// default agent because their flow agent was not available, as
/// `step=agent` entries.
pub(crate) const AGENT_FALLBACK_KEY: &str = "agent_fallback";

/// The run record field that says the result is on hold after an
/// `approve-result` `no` (Plan D1). The store reads it as the durable held
/// marker; only the engine writes it.
pub(crate) const HELD_RESULT_KEY: &str = "held_result";

/// The run record field that names what a `waiting` run is waiting for when
/// the wait is not a person's answer: today only `warp-agent`, meaning the
/// door was unavailable before a session existed. The store reads it as the
/// durable warning marker; only the engine writes it.
pub(crate) const WAITING_FOR_KEY: &str = "waiting_for";

/// The `waiting_for` value for a run waiting on warp-agent's door.
pub(crate) const WAITING_FOR_WARP_AGENT: &str = "warp-agent";

/// The run record field naming the question file the run is waiting on,
/// relative to the issue folder (ADR-0031).
pub(crate) const WAITING_QUESTION_KEY: &str = "waiting_question";

/// The run record field carrying the nonce that question file must hold.
pub(crate) const WAITING_NONCE_KEY: &str = "waiting_nonce";

/// The fresh attempt window a Restart from code opened for one task's lane.
///
/// The window is the row boundary the action recorded before it wrote
/// anything: rows before it belong to the previous attempt window and stay in
/// the journal as history. The steps are the task's reopened lane (the code
/// step and its downstream per-task steps, resolved from the pinned workflow),
/// so only that lane's attempts and edge rounds restart and every other lane's
/// budgets keep counting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskWindow {
    /// The per-task code step the restart reopened.
    pub(crate) code_step: String,
    /// Log rows before this index belong to the earlier attempt window.
    pub(crate) floor: usize,
    /// The reopened steps for this task.
    pub(crate) steps: BTreeSet<String>,
}

/// The fresh attempt window a Rerun from step opened for the target and its
/// downstream closure.
///
/// Every entry names its target step and the row boundary the action recorded.
/// The closure is the target plus every enabled step downstream of it over the
/// read-down dependencies; the action un-completes all of them for all tasks
/// and hides earlier attempts for them from the attempt budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepWindow {
    /// The step the person chose to rerun from.
    pub(crate) step: String,
    /// Log rows before this index belong to the earlier attempt window.
    pub(crate) floor: usize,
    /// The target and the enabled steps downstream of it.
    pub(crate) steps: BTreeSet<String>,
}

/// The forward closure of `id` over read-down dependencies: `id` itself and
/// every enabled step that waits for it, directly or transitively, in
/// declaration order.
///
/// [`Workflow::resolve`] looks through a disabled step, so a dependent of a
/// disabled intermediary still counts. An unknown or disabled `id` has no
/// closure.
pub(crate) fn step_downstream_closure(workflow: &Workflow, id: &str) -> Vec<String> {
    let Some(target) = workflow.step(id) else {
        return Vec::new();
    };
    if !target.enabled {
        return Vec::new();
    }
    // Same fixed point as `Workflow::downstream_of`: a step is downstream of
    // `id` when its resolved dependencies touch anything already reached.
    let mut reached: BTreeSet<String> = BTreeSet::new();
    reached.insert(id.to_owned());
    loop {
        let mut added = false;
        for step in &workflow.steps {
            if !step.enabled || reached.contains(&step.id) {
                continue;
            }
            if workflow
                .resolve(step)
                .iter()
                .any(|dependency| reached.contains(dependency))
            {
                reached.insert(step.id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    workflow
        .steps
        .iter()
        .filter(|step| step.enabled && reached.contains(&step.id))
        .map(|step| step.id.clone())
        .collect()
}

/// Read `run.md`'s `step_windows` value (`step@<row index>, ...`).
fn parse_step_windows(raw: &str) -> Vec<(String, usize)> {
    let mut windows = Vec::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((step, floor)) = entry.split_once('@') else {
            continue;
        };
        let Ok(floor) = floor.trim().parse::<usize>() else {
            continue;
        };
        let step = step.trim();
        if step.is_empty() {
            continue;
        }
        windows.push((step.to_owned(), floor));
    }
    windows
}

/// Render the step windows for `run.md`'s `step_windows` field.
pub(crate) fn format_step_windows(windows: &[StepWindow]) -> String {
    windows
        .iter()
        .map(|window| format!("{}@{}", window.step, window.floor))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The row boundary a step's attempts and edge rounds restart from, when a
/// rerun window covers it.
pub(crate) fn step_window_floor(step_windows: &[StepWindow], step: &str) -> usize {
    step_windows
        .iter()
        .filter(|window| window.steps.contains(step))
        .map(|window| window.floor)
        .max()
        .unwrap_or(0)
}

/// Read `run.md`'s `task_attempt_windows` value (`code@01=7, ...`).
fn parse_task_windows(raw: &str) -> BTreeMap<u32, (String, usize)> {
    let mut windows = BTreeMap::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((label, floor)) = entry.split_once('=') else {
            continue;
        };
        let Some((code_step, task)) = label.split_once('@') else {
            continue;
        };
        let (Ok(task), Ok(floor)) = (task.trim().parse::<u32>(), floor.trim().parse::<usize>())
        else {
            continue;
        };
        let code_step = code_step.trim();
        if code_step.is_empty() {
            continue;
        }
        windows.insert(task, (code_step.to_owned(), floor));
    }
    windows
}

/// Render the tasks' windows for `run.md`'s `task_attempt_windows` field.
pub(crate) fn format_task_windows(windows: &BTreeMap<u32, TaskWindow>) -> String {
    windows
        .iter()
        .map(|(task, window)| format!("{}@{task:02}={}", window.code_step, window.floor))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The row boundary a rework edge's rounds are counted from for one task.
///
/// A Restart from code opens a fresh window for that task's reopened lane, so
/// only rounds after its boundary count for that lane. A task with no window,
/// a step outside the lane, and the run-wide retry boundary keep the global
/// floor unchanged.
pub(crate) fn task_edge_floor(
    task_windows: &BTreeMap<u32, TaskWindow>,
    edge_floor: usize,
    step: &str,
    task: Option<u32>,
) -> usize {
    let Some(task) = task else {
        return edge_floor;
    };
    task_windows
        .get(&task)
        .filter(|window| window.steps.contains(step))
        .map_or(edge_floor, |window| edge_floor.max(window.floor))
}

/// The repository and task snapshot replay trusts when it checks merge rows.
pub(crate) struct ReplayTrust<'a> {
    /// The repository the run's merges landed in, when there is one.
    pub(crate) repo: Option<&'a Repo>,
    /// The issue folder's tasks as they stand at load.
    pub(crate) issue: &'a Issue,
    /// The integration base a merge commit must be an ancestor of.
    pub(crate) base: &'a str,
}

impl ReplayTrust<'_> {
    /// Whether the task's recorded merge verifies in git (the row being
    /// replayed is the recorded merge row).
    fn merge_verifies(&self, task: u32) -> bool {
        let Some(task) = self.issue.task(task) else {
            return false;
        };
        crate::merge::verify_task_merge(self.repo, self.base, task, true).is_verified()
    }
}

/// Whether the run's rows carry a successful merge row for `task` on a merge
/// step.
///
/// The row's presence alone never settles a task; [`verify_task_merge`] also
/// requires the repository commit and branch trailer, and replay drops a
/// `merged` completion whose merge does not verify.
pub(crate) fn has_merge_row(workflow: &Workflow, rows: &[String], task: u32) -> bool {
    rows.iter()
        .filter_map(|line| LogRow::parse(line))
        .any(|row| {
            row.task == Some(task)
                && row.outcome == "merged"
                && workflow
                    .step(&row.step)
                    .is_some_and(|step| step.kind == StepKind::Merge)
        })
}

/// What `run.md`'s log table replays to: the sets and rows both the resumed
/// scheduler and a read-only review query read.
pub(crate) struct RunReplay {
    /// The rows as written, with their line endings, so they can be kept.
    pub(crate) rows: Vec<String>,
    /// Non-per-task steps that finished.
    pub(crate) done: BTreeSet<String>,
    /// Per-task steps that finished, by step id and task number.
    pub(crate) completed: BTreeMap<String, BTreeSet<u32>>,
    /// Attempts spent, by step id and task number.
    pub(crate) attempts: BTreeMap<(String, Option<u32>), u32>,
    /// Sentences the record carries besides the stopping reason.
    pub(crate) record: Vec<String>,
    /// Fresh attempt windows Restart from code opened, by task number.
    pub(crate) task_windows: BTreeMap<u32, TaskWindow>,
    /// Fresh attempt windows Rerun from step opened, in record order.
    pub(crate) step_windows: Vec<StepWindow>,
}

/// Replay a `run.md` document's rows into completion, attempt and record state.
///
/// Rows are read in order because the last row for a step and task wins: a
/// step is complete only when its latest row is one of the successful
/// outcomes. A `sent-back` row is neither a success nor a failure; what it did
/// to the run is the target's un-completion, which no other row records, so it
/// is replayed here from the graph's rework edge: a resumed run walks back up
/// to the target instead of judging work from before the return.
///
/// A `skipped` row is a disabled step that never ran and contributes nothing.
/// A row for a step the graph no longer has stays in `rows` but contributes
/// nothing to the sets. `edge_floor` is the retry boundary: rounds before it
/// belong to the previous attempt window and do not count.
pub(crate) fn replay_run(workflow: &Workflow, document: &Document, edge_floor: usize) -> RunReplay {
    replay_run_with_trust(workflow, document, edge_floor, None)
}

/// [`replay_run`] with the repository trust context a resumed runner has.
///
/// With `trust`, a `merged` row completes its merge step only when the task's
/// recorded merge verifies against git; an unverified merge row is still kept
/// in `rows` for the record but no longer completes the step (ADR-0031). A
/// non-`merged` row on a merge step never completes it. `None` is the
/// read-only review view, which only consumes `rows`.
pub(crate) fn replay_run_with_trust(
    workflow: &Workflow,
    document: &Document,
    edge_floor: usize,
    trust: Option<&ReplayTrust<'_>>,
) -> RunReplay {
    let mut replay = RunReplay {
        rows: Vec::new(),
        done: BTreeSet::new(),
        completed: BTreeMap::new(),
        attempts: BTreeMap::new(),
        record: Vec::new(),
        task_windows: BTreeMap::new(),
        step_windows: Vec::new(),
    };
    let raw_windows = document
        .front
        .get(TASK_WINDOWS_KEY)
        .map(parse_task_windows)
        .unwrap_or_default();
    let mut task_windows: BTreeMap<u32, TaskWindow> = BTreeMap::new();
    for (task, (code_step, floor)) in raw_windows {
        let steps: BTreeSet<String> = workflow
            .per_task_downstream_of(&code_step)
            .into_iter()
            .collect();
        if steps.is_empty() {
            continue;
        }
        task_windows.insert(
            task,
            TaskWindow {
                code_step,
                floor,
                steps,
            },
        );
    }
    // A window's boundary is a log-row index: when the replay reaches that
    // row, the lane is un-completed exactly as the action did before writing
    // the marker; any rows after it rebuild the lane's new completions.
    let mut boundaries: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    for (task, window) in &task_windows {
        boundaries.entry(window.floor).or_default().push(*task);
    }
    let mut step_windows: Vec<StepWindow> = Vec::new();
    for (step, floor) in document
        .front
        .get(STEP_WINDOWS_KEY)
        .map(parse_step_windows)
        .unwrap_or_default()
    {
        let steps: BTreeSet<String> = step_downstream_closure(workflow, &step)
            .into_iter()
            .collect();
        if steps.is_empty() {
            continue;
        }
        step_windows.push(StepWindow { step, floor, steps });
    }
    let mut step_boundaries: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, window) in step_windows.iter().enumerate() {
        step_boundaries.entry(window.floor).or_default().push(index);
    }
    for line in document.body.split_inclusive('\n') {
        if let Some(note) = line.trim().strip_prefix("**Record:**") {
            let note = note.trim();
            if !note.is_empty() {
                replay.record.push(note.to_owned());
            }
            continue;
        }
        let Some(row) = LogRow::parse(line) else {
            continue;
        };
        let index = replay.rows.len();
        if let Some(tasks) = boundaries.remove(&index) {
            for task in tasks {
                apply_task_window(&mut replay, &task_windows, task);
            }
        }
        if let Some(indices) = step_boundaries.remove(&index) {
            for step_index in indices {
                apply_step_window(&mut replay, &step_windows[step_index].steps);
            }
        }
        replay.rows.push(row.line);
        if row.outcome == "skipped" {
            continue;
        }
        let Some(step) = workflow.step(&row.step) else {
            continue;
        };
        let per_task = step.per_task;
        // A `sent-back:<to>:<trigger>` row names the edge it took, so a
        // resumed run replays exactly that edge's span (ADR-0023).
        let target = row
            .outcome
            .strip_prefix("sent-back:")
            .and_then(|key| key.split(':').next())
            .map(str::to_owned);
        let success = if step.kind == StepKind::Merge {
            if row.outcome != "merged" {
                false
            } else {
                match (row.task, trust) {
                    (Some(task), Some(trust)) => trust.merge_verifies(task),
                    (_, None) => true,
                    (None, Some(_)) => false,
                }
            }
        } else {
            matches!(row.outcome.as_str(), "done" | "passed" | "merged")
        };
        // The log's third column is the durable round identity of the row
        // (the `attempts/` suffix), so the spent attempt count is the number
        // of attempt rows in this window, not the highest round printed in the
        // column: a review that took an edge round can reach round 3 while
        // only one attempt of its budget is spent. A question step's `waiting`
        // row is the ask that its answered row replaces, not another attempt;
        // a harness's `waiting` row is the attempt whose session asked.
        let counts_as_attempt = !row.outcome.starts_with("sent-back")
            && !(row.outcome == "waiting" && step.kind == StepKind::Question);
        // The newest attempt number per step and task is the window's
        // high-water mark, so a resumed run continues its budgets instead of
        // handing every step a fresh one. A `sent-back` row is not a spent
        // attempt — taking an edge leaves the step's budget whole — so it does
        // not raise the mark. A task window opened by Restart from code hides
        // its reopened lane's rows before the boundary from the attempt count,
        // without touching another task's budgets.
        if counts_as_attempt && index >= edge_floor {
            let in_earlier_window = row.task.is_some_and(|number| {
                task_windows
                    .get(&number)
                    .is_some_and(|window| index < window.floor && window.steps.contains(&row.step))
            });
            let in_earlier_step_window = step_windows
                .iter()
                .any(|window| index < window.floor && window.steps.contains(&row.step));
            if !in_earlier_window && !in_earlier_step_window {
                let key = (row.step.clone(), row.task);
                let spent = replay.attempts.entry(key).or_insert(0);
                *spent = spent.saturating_add(1);
            }
        }
        if per_task {
            let Some(number) = row.task else {
                continue;
            };
            let numbers = replay.completed.entry(row.step.clone()).or_default();
            if success {
                numbers.insert(number);
            } else {
                numbers.remove(&number);
            }
            if let Some(target) = &target {
                let span = workflow.edge_span(&row.step, target);
                uncomplete_span_in(&mut replay.done, &mut replay.completed, &span, Some(number));
            }
        } else if row.task.is_none() {
            if success {
                replay.done.insert(row.step.clone());
            } else {
                replay.done.remove(&row.step);
            }
            if let Some(target) = &target {
                let span = workflow.edge_span(&row.step, target);
                uncomplete_span_in(&mut replay.done, &mut replay.completed, &span, None);
            }
        }
    }
    // A boundary at or past the last recorded row starts after everything in
    // the table; apply its un-completion now because no later row rebuilds the
    // lane. Clamp the stored boundary to the row count the record now has.
    for (_, tasks) in boundaries {
        for task in tasks {
            apply_task_window(&mut replay, &task_windows, task);
        }
    }
    for (_, indices) in step_boundaries {
        for step_index in indices {
            apply_step_window(&mut replay, &step_windows[step_index].steps);
        }
    }
    for window in task_windows.values_mut() {
        window.floor = window.floor.min(replay.rows.len());
    }
    for window in step_windows.iter_mut() {
        window.floor = window.floor.min(replay.rows.len());
    }
    replay.task_windows = task_windows;
    replay.step_windows = step_windows;
    replay
}

/// Un-complete one task's reopened lane when the replay reaches its window.
fn apply_task_window(replay: &mut RunReplay, task_windows: &BTreeMap<u32, TaskWindow>, task: u32) {
    let Some(window) = task_windows.get(&task) else {
        return;
    };
    let span: Vec<String> = window.steps.iter().cloned().collect();
    uncomplete_span_in(&mut replay.done, &mut replay.completed, &span, Some(task));
}

/// Un-complete a rerun window's closure: the target and every downstream step,
/// for every task when the step is per-task.
fn apply_step_window(replay: &mut RunReplay, steps: &BTreeSet<String>) {
    for step in steps {
        replay.done.remove(step);
        replay.completed.remove(step);
    }
}

/// The last `**Run stopped:**` sentence of a record's body, if it has one.
///
/// A load-time obligation retry renders `run.md` before the drive loop runs,
/// so it must not drop the stopping sentence the record carried.
pub(crate) fn recorded_stop_note(body: &str) -> Option<String> {
    body.lines()
        .rev()
        .find_map(|line| {
            line.trim()
                .strip_prefix("**Run stopped:**")
                .map(|note| note.trim().to_owned())
        })
        .filter(|note| !note.is_empty())
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// How many steps this run may have in flight at once.
    pub(crate) fn max_parallel(&self) -> usize {
        self.workflow.max_parallel.max(1) as usize
    }

    /// Mark `step` complete for `task`, or for the graph when it has none.
    pub(crate) fn mark_done(&mut self, step: &Step, task: Option<&Task>) {
        // A per-task step without a task is the report `apply_report` refuses:
        // marking it done here would finish the graph for work no task did.
        if step.per_task && task.is_none() {
            debug_assert!(
                false,
                "a per-task step `{}` cannot be marked done without a task",
                step.id
            );
            return;
        }
        match task {
            Some(task) => {
                self.completed
                    .entry(step.id.clone())
                    .or_default()
                    .insert(task.number);
            }
            None => {
                self.done.insert(step.id.clone());
            }
        }
    }

    /// Take one of a step's edges: record the round and un-complete the target.
    ///
    /// The scheduler thread writes the row, like every other write to the issue
    /// folder, and the rows are the durable round number: the `sent-back` rows
    /// naming this edge for this step and task are the rounds taken so far, so
    /// a resumed run continues the budget instead of starting it over. The row
    /// carries the edge's key (`to:trigger`), which is what lets one step have
    /// several edges and still count each one's rounds apart (ADR-0023).
    ///
    /// Taking the edge is not a spent attempt. The row carries the attempt the
    /// step just ran as and `attempts` is left untouched, which is what keeps
    /// the step's own budget whole. A step that has taken the edge more often
    /// than its budget allows applies the edge's `on_exhausted` instead.
    ///
    /// `on_exhausted = "continue"` never launders the trigger (ADR-0023, D1):
    /// only a success trigger may let the step finish normally. When the
    /// trigger is a failure or rejection, the step's ordinary failure
    /// consequence is recorded here — for a gate a failed attempt, for a
    /// harness a blocked attempt, for a rejected question a stop — and the
    /// caller uses the returned outcome to block when the attempt budget is
    /// spent. The failure the trigger carried is passed in through `source`,
    /// and the findings repair is written only when the edge is actually taken
    /// or when `on_exhausted = "block"` preserves the last round's failure.
    pub(crate) fn take_edge(
        &mut self,
        step: &Step,
        edge: &Edge,
        task: Option<&Task>,
        attempt: u32,
        source: EdgeSource<'_>,
    ) -> Result<EdgeOutcome> {
        let target = edge.to.clone();
        let budget = edge.budget();
        let rounds = self.edge_rounds(&step.id, edge, task) + 1;
        if rounds > budget {
            if edge.exhausted() == OnExhausted::Continue {
                if edge_succeeds(edge.when) {
                    // The loop ran its course and the graph said a success may
                    // walk on: the caller records the step's ordinary outcome.
                    let line = format!(
                        "{} attempt {attempt}: the `{}` edge to `{target}` spent its budget \
                         of {budget} and is set to continue",
                        step_label(step, task),
                        edge.when.as_str()
                    );
                    self.log_line(&line);
                    return Ok(EdgeOutcome::Succeeded);
                }
                // `continue` only lets a success walk on. A failure or
                // rejection whose edge is spent keeps the step's ordinary
                // failure consequence: the failed attempt is recorded and
                // retried while the attempt budget lasts, and a rejection
                // stops the run with a repair naming what was rejected and the
                // spent budget.
                let line = format!(
                    "{} attempt {attempt}: the `{}` edge to `{target}` spent its budget of \
                     {budget}; `continue` does not pass a failure",
                    step_label(step, task),
                    edge.when.as_str()
                );
                self.log_line(&line);
                let failure = exhausted_failure(step, task, edge, budget, &target, &source);
                let retry = match edge.when {
                    Trigger::AnswerNo => Retry::Never,
                    _ => Retry::WhileBudget,
                };
                self.attempts
                    .insert((step.id.clone(), task.map(|task| task.number)), attempt);
                let blocked = self.register_failure(step, task, attempt, &failure, retry)?;
                return Ok(EdgeOutcome::Failed { blocked });
            }
            let failure = Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` took its `{}` edge {rounds} times and no round cleared it; \
                     the edge's budget is {budget}",
                    step.id,
                    edge.when.as_str()
                ),
                detail: Some(format!(
                    "`edges = [{{ to = \"{target}\", when = \"{}\", max = {budget} }}]`",
                    edge.when.as_str()
                )),
            };
            self.attempts
                .insert((step.id.clone(), task.map(|task| task.number)), attempt);
            // The triggering failure is the record of why the last round did
            // not clear the loop; its repair lands before the budget's.
            if let Some(trigger_failure) = source.failure {
                self.write_repair_round(
                    step,
                    task,
                    attempt,
                    budget.min(rounds),
                    trigger_failure,
                    Some(budget),
                )?;
            }
            // `Retry::Never` is what makes this the step's last attempt: the
            // loop has run its course, whatever the attempt budget still says.
            self.register_failure(step, task, attempt, &failure, Retry::Never)?;
            self.status = RunStatus::Blocked;
            self.write_run()?;
            self.log_line("run blocked");
            return Ok(EdgeOutcome::Stopped(RunStatus::Blocked));
        }

        // The round is within budget: the sender's findings repair (when the
        // trigger was a failure) lands before the row that moves the work back.
        if let Some(failure) = source.failure {
            self.write_repair_round(step, task, attempt, rounds, failure, Some(budget))?;
        }
        // A `sent-back` row records the round the edge took, not a spent
        // attempt: the column is the round's durable identity, so two rounds
        // of the same edge are two different rows even when the attempt budget
        // stayed whole.
        self.record_row_round(step, task, rounds, &format!("sent-back:{}", edge.key()))?;
        // A question that sent the work back has spent its answer: the round
        // that follows must ask again, or the same `no` would fire the edge on
        // every pass until the budget ran out. The engine owns the question
        // file's `state:`, and `consumed` is the word for "acted on, ask
        // again".
        if step.kind == StepKind::Question
            && let Some(path) = self.answered_question(step, task)?
        {
            self.mark_question_consumed(&path)?;
        }
        let span = self.workflow.edge_span(&step.id, &target);
        self.uncomplete_span(&span, task.map(|task| task.number));
        let line = format!(
            "{} attempt {attempt}: {}; sent the work back to `{target}` (round {rounds} of \
             {budget})",
            step_label(step, task),
            edge.when.as_str()
        );
        self.log_line(&line);
        Ok(EdgeOutcome::Looped)
    }

    /// Read the control seam at a step boundary.
    ///
    /// `None` means continue. A pause or an abandon records that status in
    /// `run.md` and one log line naming the step that did not run, then stops
    /// the loop. Nothing else is written: no question, no repair, no file.
    pub(crate) fn control_at_boundary(
        &mut self,
        step: &Step,
        task: Option<&Task>,
    ) -> Result<Option<RunStatus>> {
        self.stop_at_boundary(&step_label(step, task))
    }

    /// [`Runner::control_at_boundary`] for a boundary that has no single step
    /// to name: a run waiting on a session, or a stalled graph.
    pub(crate) fn stop_at_boundary(&mut self, label: &str) -> Result<Option<RunStatus>> {
        let (status, verb) = match self.control.check() {
            Signal::Continue => return Ok(None),
            Signal::Pause => (RunStatus::Paused, "paused"),
            Signal::Abandon => (RunStatus::Abandoned, "abandoned"),
        };
        self.status = status;
        self.note = None;
        self.write_run()?;
        let line = format!("run {verb} at {label}");
        self.log_line(&line);
        Ok(Some(status))
    }

    /// Reset the in-memory run and write the initial `run.md`.
    ///
    /// A fresh run is also where the disabled steps are recorded: one `skipped`
    /// row per disabled step, in declaration order, before the first step runs.
    /// A resume replays `run.md` and must not append them again, which is why
    /// this is here and not in the loop.
    pub(crate) fn start(&mut self) -> Result<()> {
        self.status = RunStatus::Running;
        self.done.clear();
        self.premerge_done.clear();
        self.completed.clear();
        self.rows.clear();
        self.pending_questions.clear();
        self.retried.clear();
        self.restarted.clear();
        self.restored.clear();
        self.task_windows.clear();
        self.step_windows.clear();
        self.agent_fallback.clear();
        self.held_result = false;
        self.edge_floor = 0;
        self.record.clear();
        self.note = None;
        self.door_wait = false;
        self.inline_door_wait = None;
        self.pending_commit = None;
        self.waiting_question = None;
        self.waiting_nonce = None;
        // One timestamp for the record and the skipped rows: they are written
        // together, before anything runs.
        let now = timestamp(SystemTime::now());
        self.started = now.clone();
        // A disabled step makes no attempt, so its row's attempt stays 0: the
        // step is part of the run's record without ever having been run.
        for step in self.workflow.steps.iter().filter(|step| !step.enabled) {
            self.rows.push(row_line(&step.id, None, 0, "skipped", &now));
        }
        // The first of the engine's commit points (AGENTS.md): a fresh run's
        // folder — spec, tasks, the pinned graph and the opening `run.md` —
        // lands before the first step reads it.
        // The obligation is written into `run.md` before the commit is
        // attempted and cleared only once it succeeds (ADR-0032).
        self.commit_obligation(PendingCommit::Issue)?;
        let line = format!(
            "run: `{}` revision {} on {}",
            self.workflow.name,
            self.workflow.revision,
            self.issue.display()
        );
        self.log_line(&line);
        Ok(())
    }

    /// Load `run.md`'s log table into the in-memory sets, keeping its rows.
    ///
    /// Rows are read in order because the last row for a step and task wins: a
    /// step is complete only when its latest row is one of the successful
    /// outcomes. A step or task the graph no longer has stays in the record but
    /// contributes nothing to the sets. A `skipped` row is a disabled step that
    /// never ran: it is neither a success nor a failure, so it leaves the step
    /// exactly where the graph has it — out of the work list for being disabled.
    ///
    /// A `sent-back` row is neither a success nor a failure. What it did to the
    /// run is the target's un-completion, which no other row records, so it is
    /// replayed here from the graph's rework edge: a resumed run walks back up
    /// to the target instead of judging work from before the return.
    pub(crate) fn load_run(&mut self) -> Result<()> {
        let path = self.issue.join("run.md");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // No record to continue: this is a fresh run, and `run()` must
                // call `start()` so the opening row, the skipped lanes and the
                // issue commit happen exactly as they do for `Runner::new`.
                self.resumed = false;
                return Ok(());
            }
            Err(error) => return Err(Error::io(&path, error)),
        };
        let document = Document::parse(&text).map_err(|error| error.at_path(&path))?;
        // A tampered pin is refused before any step can be driven; the record
        // and the pin are left untouched for a person (ADR-0031).
        crate::prepare::verify_pin_hashes(&self.issue, &document)?;
        if self.policy.is_none() {
            self.load_pinned_policy(&document)?;
        }
        // A record-commit obligation is retried before anything can be driven
        // or reported closed (ADR-0032). It takes precedence over the closed
        // status a record may already carry: a failed closing commit is not a
        // finished run until its commit lands.
        let pending = document
            .front
            .get(PENDING_COMMIT_KEY)
            .and_then(|value| PendingCommit::parse(value));
        // The agent-fallback warning is part of the record's history: keep it
        // even when this record is closed and will not be rewritten.
        if let Some(list) = document.front.get(AGENT_FALLBACK_KEY) {
            self.agent_fallback = list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect();
        }
        // A record a person closed (`abandoned`, `wontfix`) is not continued
        // and is not rewritten. A finished record (`done`, `merged`) is
        // checked below against each task's verified merge before it may say
        // it is finished (ADR-0031).
        if pending.is_none()
            && let Some(status) = document.front.get("status")
            && let Some(closed) = closed_run_status(status)
            && closed == RunStatus::Abandoned
        {
            self.status = closed;
            self.closed = Some(closed);
            self.resumed = true;
            return Ok(());
        }
        // The effective attempt budget lives in the record (D5): a resumed run
        // spends the budget it was started with, and an older record without
        // the field keeps the runner's configured default.
        if let Some(attempts) = document
            .front
            .get("max_attempts")
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|attempts| *attempts > 0)
        {
            self.max_attempts = attempts;
        }
        if let Some(started) = document.front.get("started") {
            self.started = started.to_owned();
        }
        // A retry opens a new attempt and edge window; the row boundary it
        // started at is part of the record so a later Continue resume counts
        // only the rounds since that retry.
        let edge_floor = document
            .front
            .get("attempt_window")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let issue_snapshot = Issue::open(&self.issue)?;
        let trust = ReplayTrust {
            repo: self.repo.as_ref(),
            issue: &issue_snapshot,
            base: "main",
        };
        let replay = replay_run_with_trust(&self.workflow, &document, edge_floor, Some(&trust));
        self.done = replay.done;
        self.premerge_done.clear();
        self.completed = replay.completed;
        self.attempts = replay.attempts;
        self.rows = replay.rows;
        self.task_windows = replay.task_windows;
        self.step_windows = replay.step_windows;
        self.pending_questions.clear();
        self.held_result = document
            .front
            .get(HELD_RESULT_KEY)
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
        self.waiting_question = document
            .front
            .get(WAITING_QUESTION_KEY)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.waiting_nonce = document
            .front
            .get(WAITING_NONCE_KEY)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.record = replay.record;
        self.door_wait = false;
        self.inline_door_wait = None;
        self.edge_floor = edge_floor.min(self.rows.len());
        if let Some(list) = document.front.get("retried") {
            self.retried = list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(list) = document.front.get(RESTARTED_KEY) {
            self.restarted = list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(list) = document.front.get(RESTORED_KEY) {
            self.restored = list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(pending) = pending {
            let status_word = document.front.get("status").map(str::trim).unwrap_or("");
            self.status = run_status_of_word(status_word).unwrap_or(RunStatus::Running);
            self.note = recorded_stop_note(&document.body);
            if pending == PendingCommit::Done {
                // The run finished; the closing commit is what is owed.
                self.status = RunStatus::Done;
                self.note = None;
            }
            self.retry_pending_commit(pending)?;
            self.pending_commit = None;
        }
        // A finished record is closed only while every task its record says
        // resolved is backed by a verified merge, and no task is left
        // unresolved. Otherwise it is reopened to blocked with a repair naming
        // the task, so a forged record is not presented as finished (ADR-0031).
        let intent = if pending == Some(PendingCommit::Done) {
            Some(RunStatus::Done)
        } else {
            closed_run_status(document.front.get("status").map(str::trim).unwrap_or(""))
        };
        if intent == Some(RunStatus::Done) {
            // Only a task the record claims resolved (or that once was) can
            // make a finished record a forgery: a task that is simply unresolved
            // is ordinary work the flow did not cover. A bare `resolved` line
            // without a verified merge is the forgery ADR-0031 closes.
            let unsettled: Vec<(Task, String)> = issue_snapshot
                .tasks()
                .iter()
                .filter(|task| task.status.is_resolved() && !self.task_settled(task))
                .map(|task| {
                    let reason = self
                        .task_merge_verification(task)
                        .reason()
                        .unwrap_or("the recorded merge does not verify")
                        .to_owned();
                    (task.clone(), reason)
                })
                .collect();
            if unsettled.is_empty() {
                self.status = RunStatus::Done;
                self.closed = Some(RunStatus::Done);
                self.resumed = true;
                return Ok(());
            }
            self.pending_commit = None;
            let mut named = Vec::new();
            for (task, reason) in &unsettled {
                let failure = self.unverified_merge_failure(task, reason);
                if let Some(step) = self.trust_repair_step().cloned() {
                    self.write_repair(&step, Some(task), 1, &failure)?;
                }
                named.push(format!("{:02} `{}`", task.number, task.title));
            }
            let note = format!(
                "closed record reopened: {} is not backed by a verified merge",
                named.join(", ")
            );
            self.status = RunStatus::Blocked;
            self.closed = Some(RunStatus::Blocked);
            self.resumed = true;
            self.note = Some(note.clone());
            self.record.push(format!("record reopened: {note}"));
            self.log_line(&note);
            self.write_run()?;
            return Ok(());
        }
        // A person's retry of a blocked run opens a new attempt window: the
        // numbers start again at 1, and this line is the record that says why.
        // Only the caller's [`ResumeReason::Retry`] reaches this: every other
        // resume of a `status: blocked` record — a crash restart, the host's
        // synthetic resume that records an abandon — keeps the budgets it
        // already spent, or a step that keeps failing would leave them every
        // time something continued the record. The status alone cannot tell
        // those apart, which is why the reason is carried and not read.
        if self.resume == ResumeReason::Retry
            && document.front.get("status") == Some("blocked")
            && let Some(step) = self
                .rows
                .last()
                .and_then(|line| LogRow::parse(line))
                .map(|row| row.step.clone())
        {
            self.retried
                .push(format!("{step} @ {}", timestamp(SystemTime::now())));
            self.attempts.clear();
            // A retry opens a new window for the rework edges too: the
            // `sent-back` rows before this one belong to the window whose
            // budget was spent, and counting them again would make the retry
            // a no-op.
            self.edge_floor = self.rows.len();
        }
        self.resumed = true;
        Ok(())
    }

    /// Load the pinned agent policy under `<issue>/agents/` into `self.policy`
    /// when the runner config did not supply one (for example a review action
    /// resuming with `policy: None`).
    ///
    /// Only a `<agent-id>.toml` file whose stem equals its policy's `agent` and
    /// that validates against this pinned workflow is adopted, so a stray
    /// `policy.toml` or unrelated TOML is never mistaken for the run's policy.
    /// `policy_hash` stays the recorded one when present (already verified by
    /// `verify_pin_hashes`), or is filled from the loaded policy's content hash
    /// so `write_run` keeps `policy:` and `policy_hash:` consistent.
    fn load_pinned_policy(&mut self, document: &Document) -> Result<()> {
        let folder = crate::layout::pinned_agents_dir(&self.issue);
        let named_agent = document
            .front
            .get("policy")
            .and_then(|value| value.split('@').next())
            .map(str::trim)
            .filter(|agent| !agent.is_empty());
        if let Some(agent) = named_agent {
            let path = crate::layout::pinned_policy(&self.issue, agent);
            if path.is_file() {
                let policy = Policy::read(&path)?;
                if path.file_stem().and_then(|stem| stem.to_str()) == Some(policy.agent.as_str())
                    && policy.validate(&self.workflow, &self.workflow.name).is_ok()
                {
                    if self.policy_hash.is_none() {
                        self.policy_hash = Some(policy.content_hash());
                    }
                    self.policy = Some(policy);
                    return Ok(());
                }
            }
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(Error::io(&folder, error)),
        };
        let mut found: Vec<Policy> = Vec::new();
        for entry in entries {
            let path = entry.map_err(|error| Error::io(&folder, error))?.path();
            if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
                continue;
            }
            let Ok(policy) = Policy::read(&path) else {
                continue;
            };
            if path.file_stem().and_then(|stem| stem.to_str()) != Some(policy.agent.as_str()) {
                continue;
            }
            if policy.validate(&self.workflow, &self.workflow.name).is_ok() {
                found.push(policy);
            }
        }
        if let [policy] = found.as_slice() {
            if self.policy_hash.is_none() {
                self.policy_hash = Some(policy.content_hash());
            }
            self.policy = Some(policy.clone());
        }
        Ok(())
    }

    /// Retry an outstanding `flow: issue` / `flow: done` obligation, then
    /// clear its marker with a second write (ADR-0032).
    ///
    /// The retry is a no-op when `HEAD` already carries the same commit for a
    /// clean issue folder; an issue outside the repository or a checkout off
    /// `main` keeps its existing note and does not leave the marker pending.
    pub(crate) fn retry_pending_commit(&mut self, pending: PendingCommit) -> Result<()> {
        let message = pending.message(&self.issue_name());
        match self.commit_issue_outcome(&message)? {
            CommitOutcome::NotOnMain { root, branch } => {
                self.pending_commit = Some(pending);
                self.note_uncommitted_off_main(&root, &branch)?;
            }
            CommitOutcome::OutsideRepository { root } => {
                self.pending_commit = Some(pending);
                self.note_uncommitted_issue(&root)?;
            }
            CommitOutcome::Committed
            | CommitOutcome::AlreadyLanded
            | CommitOutcome::NothingToCommit => {}
        }
        self.pending_commit = None;
        self.write_run()?;
        self.amend_issue_commit(&message)
    }

    /// Reopen every resolved task whose recorded merge does not verify, so its
    /// lane runs again instead of silently completing (ADR-0031).
    ///
    /// A task marked `resolved` without a verified merge is treated as
    /// unresolved: its `**Status:**` returns to `ready-for-agent`, a repair
    /// naming the task and the reason is written, and the record notes the
    /// reopen. Returns whether any task changed; the caller reopens the issue
    /// snapshot after a change.
    pub(crate) fn reconcile_unverified_resolved(&mut self) -> Result<bool> {
        let mut issue = Issue::open(&self.issue)?;
        let unverified = self.unverified_resolved_tasks(&issue);
        if unverified.is_empty() {
            return Ok(false);
        }
        for (number, reason) in &unverified {
            let Some(task) = issue.task(*number).cloned() else {
                continue;
            };
            if let Some(step) = self.trust_repair_step().cloned() {
                let failure = self.unverified_merge_failure(&task, reason);
                self.write_repair(&step, Some(&task), 1, &failure)?;
            }
            issue.set_status(*number, Status::ReadyForAgent)?;
            let note = format!(
                "task {number:02} was marked resolved without a verifiable merge; its lane was \
                 reopened"
            );
            if !self.record.contains(&note) {
                self.record.push(note);
            }
            let line = format!("task {number:02}: {reason}; reopened for its lane to run");
            self.log_line(&line);
        }
        self.write_run()?;
        Ok(true)
    }

    /// Block the run when any task is a bare `**Status:** wontfix` without the
    /// engine's `**Skipped:**` marker (ADR-0033).
    ///
    /// A hand-written `wontfix` is a request, not a completed disposition. The
    /// engine records a repair naming the task and stops before any step runs;
    /// the Skip task action is what records the disposition (or the person
    /// restores the task's status). Returns the blocking status when it blocked.
    pub(crate) fn block_bare_wontfix(&mut self) -> Result<Option<RunStatus>> {
        let issue = Issue::open(&self.issue)?;
        let bare: Vec<Task> = issue
            .tasks()
            .iter()
            .filter(|task| task.is_bare_wontfix())
            .cloned()
            .collect();
        if bare.is_empty() {
            return Ok(None);
        }
        let mut named = Vec::new();
        for task in &bare {
            let summary = format!(
                "task {:02} is wontfix but was not skipped by the engine; use Skip task to \
                 record it",
                task.number
            );
            if let Some(step) = self.trust_repair_step().cloned() {
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: summary.clone(),
                    detail: Some(format!(
                        "Task {:02} carries `**Status:** wontfix` without the engine-owned \
                         `**Skipped:**` line. A hand-written wontfix is a request, not a \
                         completed disposition (ADR-0033). Run `skip task {:02} --reason <text>` \
                         (or the Skip task action) to record it, or restore the task's status.",
                        task.number, task.number
                    )),
                };
                self.write_repair(&step, Some(task), 1, &failure)?;
            }
            named.push(format!("{:02} `{}`", task.number, task.title));
        }
        let note = if bare.len() == 1 {
            format!(
                "task {:02} `{}` is wontfix but was not skipped by the engine; use Skip task to \
                 record it",
                bare[0].number, bare[0].title
            )
        } else {
            format!(
                "tasks {} are wontfix but were not skipped by the engine; use Skip task to record \
                 them",
                named.join(", ")
            )
        };
        self.status = RunStatus::Blocked;
        self.note = Some(note.clone());
        self.write_run()?;
        self.log_line(&format!("run blocked: {note}"));
        Ok(Some(RunStatus::Blocked))
    }

    /// The steps that may run in this pass, in declaration order.
    ///
    /// A disabled step is never a candidate: it does not run, and its dependents
    /// are made ready by [`Workflow::resolve`] instead. A non-per-task step
    /// needs every resolved dependency in the graph-done set. A per-task step
    /// needs the same there; its own outstanding tasks are expanded when the
    /// work list is built.
    pub(crate) fn candidate_ids(&self) -> Vec<String> {
        self.workflow
            .steps
            .iter()
            .filter(|step| step.enabled)
            .filter(|step| self.deps_met(step, None))
            .filter(|step| step.per_task || !self.done.contains(&step.id))
            .map(|step| step.id.clone())
            .collect()
    }

    /// Whether `step`'s dependencies are met, either for the graph (`task` is
    /// `None`) or for one task.
    ///
    /// A disabled dependency is looked through by [`Workflow::resolve`]: it
    /// never runs, so waiting for it would wait forever, and its dependents wait
    /// for what it waited for instead.
    ///
    /// A per-task step waits for its non-per-task dependencies to be done for
    /// the graph, and for its per-task ones to be done for *its* task. A
    /// non-per-task step waits for every dependency to be done for the graph —
    /// which, for a per-task dependency, means every task has it. That is what
    /// lets a step after the task lanes (`bump`, `summary`) run once, at the
    /// end, instead of once per task.
    pub(crate) fn deps_met(&self, step: &Step, task: Option<u32>) -> bool {
        self.deps_met_in(step, task, &self.done)
    }

    /// [`Runner::deps_met`] against a graph-done set the caller is building.
    ///
    /// [`Runner::graph_done_where`] asks this question about a set it is still
    /// filling in, so it cannot read `self.done`.
    pub(crate) fn deps_met_in(
        &self,
        step: &Step,
        task: Option<u32>,
        done: &BTreeSet<String>,
    ) -> bool {
        self.workflow.resolve(step).iter().all(|dependency| {
            let Some(dependency) = self.workflow.step(dependency) else {
                return false;
            };
            match task {
                Some(number) if dependency.per_task => self
                    .completed
                    .get(&dependency.id)
                    .is_some_and(|numbers| numbers.contains(&number)),
                // A per-task step's per-task dependencies are measured one task
                // at a time, in `eligible_task`. Requiring them here too would
                // ask for every task to have the step before any task could
                // start it, which deadlocks a per-task chain.
                None if step.per_task && dependency.per_task => true,
                // A step above the merge queue must not wait for a task the
                // queue unblocks: a task `Blocked by:` another starts only once
                // that blocker is resolved, and only the queue resolves it.
                // `premerge_done` is `done` with those tasks set aside.
                _ if dependency.per_task && self.workflow.precedes_merge(step) => {
                    self.premerge_done.contains(&dependency.id)
                }
                _ => done.contains(&dependency.id),
            }
        })
    }

    /// The merge verification of one task against the repository and the
    /// current record rows (ADR-0031).
    pub(crate) fn task_merge_verification(&self, task: &Task) -> crate::merge::MergeVerification {
        // A workflow with no merge step cannot write a merge row. For such a
        // flow (for example a cleanup-only flow started after the merge) the
        // git-verifiable merge commit is the whole check; every flow with a
        // merge step must also show its successful row for the task.
        let has_merge_step = self
            .workflow
            .steps
            .iter()
            .any(|step| step.kind == StepKind::Merge);
        let merged_row = !has_merge_step || has_merge_row(&self.workflow, &self.rows, task.number);
        crate::merge::verify_task_merge(self.repo.as_ref(), "main", task, merged_row)
    }

    /// Whether `task` counts as settled for per-task steps.
    ///
    /// A task is settled only when it is resolved, has a successful merge row,
    /// and its recorded merge commit verifies in the repository. With no
    /// repository nothing can be verified, so nothing is settled: a bare
    /// `resolved` line never silently completes a lane.
    pub(crate) fn task_settled(&self, task: &Task) -> bool {
        self.task_merge_verification(task).is_verified()
    }

    /// Whether the task's recorded merge verifies in git, independent of a
    /// merge row in `run.md`.
    ///
    /// Cleanup uses this: a branch or worktree is removed only when the task
    /// is resolved and its recorded merge commit exists on `main` with the
    /// matching `Flow-Branch` trailer. A cleanup-only flow has no merge step
    /// to write a row, so the git check is the gate there.
    pub(crate) fn task_merge_git_verified(&self, task: &Task) -> bool {
        task.status.is_resolved()
            && crate::merge::verify_task_merge(self.repo.as_ref(), "main", task, true).is_verified()
    }

    /// The resolved tasks whose recorded merge does not verify, with the reason.
    pub(crate) fn unverified_resolved_tasks(&self, issue: &Issue) -> Vec<(u32, String)> {
        issue
            .tasks()
            .iter()
            .filter(|task| task.status.is_resolved())
            .filter_map(|task| match self.task_merge_verification(task) {
                crate::merge::MergeVerification::Verified { .. } => None,
                crate::merge::MergeVerification::Unverified { reason } => {
                    Some((task.number, reason))
                }
            })
            .collect()
    }

    /// The tasks that can start now, with every blocker verified settled.
    ///
    /// [`Issue::ready_tasks`] trusts a blocker's `resolved` line; this trusts
    /// only a blocker whose merge verifies (ADR-0031).
    pub(crate) fn ready_tasks<'a>(&self, issue: &'a Issue) -> Vec<&'a Task> {
        let settled: BTreeSet<u32> = issue
            .tasks()
            .iter()
            .filter(|task| self.task_settled(task))
            .map(|task| task.number)
            .collect();
        issue
            .tasks()
            .iter()
            .filter(|task| {
                task.status == Status::ReadyForAgent
                    && task
                        .blocked_by
                        .iter()
                        .all(|blocker| settled.contains(blocker))
            })
            .collect()
    }

    /// The step a repair naming an unverified task is recorded under.
    fn trust_repair_step(&self) -> Option<&Step> {
        self.workflow
            .steps
            .iter()
            .find(|step| step.kind == StepKind::Merge)
            .or_else(|| {
                self.workflow
                    .steps
                    .iter()
                    .find(|step| step.per_task && step.enabled)
            })
            .or_else(|| self.workflow.steps.iter().find(|step| step.enabled))
            .or_else(|| self.workflow.steps.first())
    }

    /// The repair failure for one unverified resolved task.
    fn unverified_merge_failure(&self, task: &Task, reason: &str) -> Failure {
        Failure {
            outcome: FailureOutcome::Blocked,
            summary: format!(
                "task {:02} `{}` is marked resolved, but its merge does not verify: {reason}",
                task.number, task.title
            ),
            detail: Some(format!(
                "Task {:02} is not settled: a merge counts only with a verified merge commit \
                 and merge row. Fix the task's `**Status:**`/`**Merged:**` or restore its \
                 merge commit; a task resolved without a verified merge has its lane reopened.",
                task.number
            )),
        }
    }

    /// The graph-done set: steps with no outstanding work at all.
    ///
    /// A per-task step is done when every task is either resolved (no work
    /// needed) or has that step recorded, which is what lets a `join` after the
    /// task lanes start, and what lets a run finish.
    pub(crate) fn graph_done(&self, issue: &Issue) -> BTreeSet<String> {
        self.graph_done_where(issue, |_| true)
    }

    /// The graph-done set a step above the merge queue reads.
    ///
    /// It is [`Runner::graph_done`] with the tasks the queue is going to
    /// unblock left out: only a task that can start now counts as outstanding.
    /// Without this, a run whose tasks form a `Blocked by:` chain deadlocks as
    /// soon as a run-wide step sits above the queue — the join waits for the
    /// last task, that task waits for an earlier one to be resolved, and only
    /// the merge the join holds back resolves it.
    pub(crate) fn graph_done_before_merge(&self, issue: &Issue) -> BTreeSet<String> {
        let ready: BTreeSet<u32> = self
            .ready_tasks(issue)
            .iter()
            .map(|task| task.number)
            .collect();
        self.graph_done_where(issue, |task| ready.contains(&task.number))
    }

    /// The graph-done set, counting a per-task step only for the tasks
    /// `counts` admits.
    ///
    /// A per-task step is done only once **nothing above it can still add
    /// tasks**. `all()` over an empty task list is `true`, so without that
    /// guard every per-task step reads as finished on the first pass of a fresh
    /// run — before `analyze` has written `issues/` — and a step after the task
    /// lanes (`cleanup`, `summary`) runs before there is anything to clean up
    /// or report. The guard is the step's own dependencies: while a step above
    /// it is unfinished, the task list is not final.
    ///
    /// The set is built to a fixed point, because "is this step's dependency
    /// done" is the same question this function answers. One pass would read
    /// the previous pass's answer for a per-task dependency and could call a
    /// step done a pass early; iterating until nothing changes makes the answer
    /// independent of the order the steps are declared in.
    pub(crate) fn graph_done_where(
        &self,
        issue: &Issue,
        counts: impl Fn(&Task) -> bool,
    ) -> BTreeSet<String> {
        // Settlement is a git check per resolved task; do it once for this
        // fixed-point pass rather than once per step and task.
        let settled: BTreeSet<u32> = issue
            .tasks()
            .iter()
            .filter(|task| self.task_settled(task))
            .map(|task| task.number)
            .collect();
        let mut done = self.done.clone();
        loop {
            let mut changed = false;
            for step in self
                .workflow
                .steps
                .iter()
                .filter(|step| step.enabled && step.per_task)
            {
                if done.contains(&step.id) {
                    continue;
                }
                let complete = self.deps_met_in(step, None, &done)
                    && issue.tasks().iter().all(|task| {
                        settled.contains(&task.number)
                            || task.is_skipped()
                            || !counts(task)
                            || self
                                .completed
                                .get(&step.id)
                                .is_some_and(|numbers| numbers.contains(&task.number))
                    });
                if complete {
                    done.insert(step.id.clone());
                    changed = true;
                }
            }
            if !changed {
                return done;
            }
        }
    }

    /// Why no step can advance, naming every task that holds the run back.
    ///
    /// A stalled join usually means the plan left work the engine will not do
    /// by itself: a `needs-info` task, a `wontfix`, or a task no step covered.
    /// The note names each one and its status, because a person deciding what
    /// to do next needs to see all of them, not the first one twice.
    pub(crate) fn stall_reason(&self, issue: &Issue) -> String {
        let skipped: BTreeSet<u32> = issue
            .tasks()
            .iter()
            .filter(|task| task.is_skipped())
            .map(|task| task.number)
            .collect();
        let unresolved: Vec<(String, &Task)> = issue
            .tasks()
            .iter()
            .filter(|task| !self.task_settled(task) && !task.is_skipped())
            .map(|task| {
                let status = if task.status.is_resolved() {
                    "resolved, merge unverified".to_owned()
                } else {
                    let blockers: Vec<u32> = task
                        .blocked_by
                        .iter()
                        .copied()
                        .filter(|blocker| skipped.contains(blocker))
                        .collect();
                    if blockers.is_empty() {
                        task.status.to_string()
                    } else {
                        let names = blockers
                            .iter()
                            .map(|number| format!("{number:02}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("{}, blocked by skipped task {names}", task.status)
                    }
                };
                (status, task)
            })
            .collect();
        match unresolved.as_slice() {
            [] => "no step can run".to_owned(),
            [(status, task)] => format!(
                "task {:02} `{}` is not resolved ({}) and no step can advance it",
                task.number, task.title, status
            ),
            tasks => {
                let named = tasks
                    .iter()
                    .map(|(status, task)| format!("{:02} `{}` ({status})", task.number, task.title))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("tasks {named} are not resolved and no step can advance them")
            }
        }
    }

    /// The one decision a finished harness attempt makes: read the verdict the
    /// step declared, and take its edge if that is what the verdict says.
    ///
    /// Both paths that finish a harness attempt call this — the dispatched one
    /// ([`Runner::apply_report`]) and the inline one a merge's turn runs
    /// ([`Runner::run_step_inner`]) — so a step that declares `rework_to` (now
    /// `edges`/`verdict_changes`) cannot be honoured on one path and silently
    /// ignored on the other. That divergence was a real bug: a `rework_to`
    /// verdict was read for a dispatched step and dropped for a step the merge
    /// ran inside its own turn.
    ///
    /// A step with no verdict edge has nothing to read: its `Done` is `Done`.
    /// A step with one is judged by the artifact it wrote, and a verdict that is
    /// missing, unreadable or outside the vocabulary becomes the failed attempt
    /// its repair describes.
    ///
    /// A harness step that declares `produces` is checked even when it declares
    /// no verdict edge: `Done` with no readable artifact is not a finished step,
    /// because the next step (and the person reading the record) would read a
    /// file the session never wrote.
    pub(crate) fn verdict_decision(
        &self,
        step: &Step,
        task: Option<&Task>,
        artifact_before: Option<&str>,
    ) -> VerdictDecision {
        if step.kind != StepKind::Harness {
            return VerdictDecision::none();
        }
        // The analyze step's contract has two outputs: `spec.md` and the task
        // files it cuts. A plan with no task files would let every per-task
        // step read as done over an empty list and the run finish with no work,
        // so the engine refuses it at the plan boundary.
        if let Some(failure) = self.missing_plan_tasks(step) {
            return VerdictDecision {
                trigger: None,
                failure: Some(failure),
            };
        }
        // An analyze step in a workflow without per-task steps has no task
        // files to prove its output landed in the issue folder. There, an
        // unchanged `spec.md` on its first production is the sign that the
        // session wrote nowhere (or another folder).
        if let Some(failure) = self.unchanged_analyze_spec(step, task, artifact_before) {
            return VerdictDecision {
                trigger: None,
                failure: Some(failure),
            };
        }
        let has_verdict_edge = step
            .edges
            .iter()
            .any(|edge| matches!(edge.when, Trigger::VerdictChanges | Trigger::VerdictReady));
        if !has_verdict_edge {
            // No verdict to judge, but the artifact the step promises still has
            // to exist and be readable before its `Done` can stand.
            if artifact_name(step, task).is_some()
                && let Err(failure) = self.produced_artifact(step, task)
            {
                return VerdictDecision {
                    trigger: None,
                    failure: Some(failure),
                };
            }
            return VerdictDecision::none();
        }
        match self.verdict(step, task) {
            Verdict::Ready => VerdictDecision {
                trigger: Some(Trigger::VerdictReady),
                failure: None,
            },
            Verdict::Changes => {
                if step
                    .edges
                    .iter()
                    .any(|edge| edge.when == Trigger::VerdictChanges)
                {
                    VerdictDecision {
                        trigger: Some(Trigger::VerdictChanges),
                        failure: None,
                    }
                } else {
                    // `changes` is a refusal to advance: without an edge that
                    // says where the work goes, treating the step as done
                    // would let the very verdict that rejected the work pass
                    // it.
                    let name =
                        artifact_name(step, task).unwrap_or_else(|| "its artifact".to_owned());
                    VerdictDecision {
                        trigger: None,
                        failure: Some(Failure {
                            outcome: FailureOutcome::Blocked,
                            summary: format!(
                                "step `{}` wrote `{name}` with `verdict: changes`, but declares no \
                                 `verdict_changes` edge saying where the work goes",
                                step.id
                            ),
                            detail: Some(
                                "Add an edge with `when = \"verdict_changes\"` to the step, or \
                                 write `verdict: ready` when the work is ready."
                                    .to_owned(),
                            ),
                        }),
                    }
                }
            }
            // A refused verdict has no edge to take: the attempt fails and its
            // repair names the file and what was wrong with it.
            Verdict::Refused(failure) => VerdictDecision {
                trigger: None,
                failure: Some(failure),
            },
        }
    }

    /// [`Runner::verdict_decision`] applied by a step that runs inline.
    ///
    /// A dispatched step folds the same decision into
    /// [`Runner::apply_report`]'s trigger table, because a gate has a second
    /// trigger of its own there; a step the merge runs inside its own turn has
    /// no such table, so this is the whole of its post-`Done` work.
    pub(crate) fn verdict_step(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
        artifact_before: Option<&str>,
    ) -> Result<VerdictStep> {
        let VerdictDecision { trigger, failure } =
            self.verdict_decision(step, task, artifact_before);
        if let Some(failure) = failure {
            // A refused verdict is a spent attempt (unlike taking an edge,
            // which deliberately leaves the sender's budget whole).
            self.attempts
                .insert((step.id.clone(), task.map(|task| task.number)), attempt);
            let blocked =
                self.register_failure(step, task, attempt, &failure, Retry::WhileBudget)?;
            return Ok(VerdictStep::Retried { blocked });
        }
        let edge = trigger.and_then(|trigger| step.edges.iter().find(|edge| edge.when == trigger));
        match edge {
            None => Ok(VerdictStep::Ready),
            Some(edge) => match self.take_edge(
                step,
                edge,
                task,
                attempt,
                EdgeSource {
                    failure: None,
                    answer: None,
                },
            )? {
                EdgeOutcome::Looped => Ok(VerdictStep::Looped),
                // A `verdict_ready` edge spent with `continue` is still a
                // ready verdict: the caller records the ordinary success.
                EdgeOutcome::Succeeded => Ok(VerdictStep::Ready),
                // A `verdict_changes` edge spent with `continue` keeps the
                // rejection: the failure was recorded, and the attempt is
                // retried while the budget lasts or the run blocks.
                EdgeOutcome::Failed { blocked } => Ok(VerdictStep::Retried { blocked }),
                EdgeOutcome::Stopped(status) => Ok(VerdictStep::Stopped(status)),
            },
        }
    }

    /// The verdict a step wrote into the artifact it declares.
    ///
    /// This is the one place a session's own judgement moves a run, and it may
    /// only do so through a declared file with a stated shape (ADR-0016): the
    /// artifact's front matter is read here where the session's prose is not.
    /// The name comes from the same helper the prompt used, so the file the
    /// session was told to write and the file the engine reads cannot disagree.
    ///
    /// A missing or unreadable artifact, and a verdict that is neither `ready`
    /// nor `changes`, are refusals rather than guesses: each becomes a failed
    /// attempt whose repair names the file and what was wrong with it.
    ///
    /// A missing or blank `verdict:` is refused too: a step that declares a
    /// verdict edge must state one of the two words the engine can act on
    /// (D2). Silence is not `ready`.
    pub(crate) fn verdict(&self, step: &Step, task: Option<&Task>) -> Verdict {
        let (name, document) = match self.produced_artifact(step, task) {
            Ok(found) => found,
            Err(failure) => return Verdict::Refused(failure),
        };
        match document.front.get("verdict").map(str::trim) {
            Some("ready") => Verdict::Ready,
            Some("changes") => Verdict::Changes,
            None | Some("") => Verdict::Refused(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` wrote `{name}` with a missing or blank `verdict:` field; \
                     expected `verdict: ready` or `verdict: changes`",
                    step.id
                ),
                detail: None,
            }),
            Some(other) => Verdict::Refused(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` wrote `{name}` with `verdict: {other}`; expected `ready` or \
                     `changes`",
                    step.id
                ),
                detail: None,
            }),
        }
    }

    /// The failure for an analyze step that left the raw `spec.md` in place.
    ///
    /// The check needs the bytes from before the attempt because the canonical
    /// file is an input: the raw request already sits at `spec.md`. It applies
    /// only when the workflow has no per-task step; with one, the task-file
    /// check is the proof that analyze wrote its output in the issue folder and
    /// analyze may legitimately leave a person's spec alone while cutting or
    /// revising task files.
    ///
    /// Only the first production is required to change the bytes. Once an
    /// earlier attempt changed the spec, `attempts/<artifact>-a<attempt>.md`
    /// exists and a later attempt may leave the canonical file as it was.
    fn unchanged_analyze_spec(
        &self,
        step: &Step,
        task: Option<&Task>,
        before: Option<&str>,
    ) -> Option<Failure> {
        let is_analyze = step.skill.as_deref() == Some("analyze") || step.id == "analyze";
        if !is_analyze {
            return None;
        }
        if self
            .workflow
            .steps
            .iter()
            .any(|candidate| candidate.enabled && candidate.per_task)
        {
            return None;
        }
        let before = before?;
        let name = artifact_name(step, task)?;
        let path = self.issue.join(&name);
        let after = fs::read_to_string(&path).ok()?;
        if after != before {
            return None;
        }
        if self.artifact_was_produced(step, task) {
            return None;
        }
        Some(Failure {
            outcome: FailureOutcome::Blocked,
            summary: format!(
                "step `{}` finished without writing `{name}` in the issue folder: {} is \
                 unchanged and no earlier attempt produced it",
                step.id,
                path.display()
            ),
            detail: Some(format!(
                "The prompt names the issue folder as {}. Write the result to `{}`, creating \
                 no other folder, and finish.",
                self.issue.display(),
                path.display()
            )),
        })
    }

    /// Whether an earlier attempt changed this step's declared artifact.
    ///
    /// The archive is written only when the artifact's bytes changed during an
    /// attempt, so its presence is the durable fact that the step has produced
    /// the file at least once.
    fn artifact_was_produced(&self, step: &Step, task: Option<&Task>) -> bool {
        let Some(name) = artifact_name(step, task) else {
            return false;
        };
        let high = self
            .next_history_attempt(&step.id, task.map(|task| task.number))
            .saturating_sub(1);
        (1..=high).any(|round| {
            crate::evidence::artifact_attempt_path(&self.issue, &name, round).is_file()
        })
    }

    /// The failure for an analyze step that produced no task files.
    ///
    /// `analyze` promises two outputs — `spec.md` and the task files under
    /// `issues/` — and the rest of the run is per task. Without a task file the
    /// engine's per-task steps would all be vacuously done and the run would
    /// finish having built nothing. The check applies only when the workflow
    /// actually has a per-task step.
    fn missing_plan_tasks(&self, step: &Step) -> Option<Failure> {
        let is_analyze = step.skill.as_deref() == Some("analyze") || step.id == "analyze";
        if !is_analyze {
            return None;
        }
        if !self
            .workflow
            .steps
            .iter()
            .any(|candidate| candidate.enabled && candidate.per_task)
        {
            return None;
        }
        let tasks = self.issue.join("issues");
        match Issue::open(&self.issue) {
            Ok(issue) if !issue.tasks().is_empty() => None,
            Ok(_) => Some(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` finished without writing any task file under `{}`; the run \
                     cannot build an empty plan",
                    step.id,
                    tasks.display()
                ),
                detail: Some(format!(
                    "Write `spec.md` and at least one `issues/NN-<slug>.md` task file under \
                     `{}`; the per-task steps build from those files.",
                    self.issue.display()
                )),
            }),
            Err(error) => Some(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` finished but its task files under `{}` cannot be read: {error}",
                    step.id,
                    tasks.display()
                ),
                detail: None,
            }),
        }
    }

    /// The artifact `step` declared, read and ready for its verdict.
    ///
    /// The name comes from [`artifact_name`], the same helper the prompt uses,
    /// so a per-task artifact is the numbered file the session was told to
    /// write. A step with no artifact, or with one that is missing or cannot be
    /// read, is a failed attempt whose repair names the expected file.
    fn produced_artifact(
        &self,
        step: &Step,
        task: Option<&Task>,
    ) -> std::result::Result<(String, Document), Failure> {
        let Some(name) = artifact_name(step, task) else {
            return Err(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` declares a verdict edge but names no artifact to judge",
                    step.id
                ),
                detail: None,
            });
        };
        let path = self.issue.join(&name);
        match Document::read(&path) {
            Ok(document) => Ok((name, document)),
            Err(error) => Err(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` declares `{name}` but wrote no readable artifact: {error}",
                    step.id
                ),
                detail: None,
            }),
        }
    }

    /// How many times this step has sent this task's work back so far.
    ///
    /// The rows are the durable round number: a resumed run reads them back and
    /// continues the budget rather than starting it over.
    ///
    /// The row's outcome is `sent-back:<to>:<trigger>`, so one step's several
    /// edges count their rounds apart (ADR-0023).
    pub(crate) fn edge_rounds(&self, step: &str, edge: &Edge, task: Option<&Task>) -> u32 {
        let task_number = task.map(|task| task.number);
        let floor = task_edge_floor(&self.task_windows, self.edge_floor, step, task_number)
            .max(step_window_floor(&self.step_windows, step));
        edge_rounds_in(&self.rows, floor, step, edge, task_number)
    }

    /// Whether this step has taken any edge back to `target` for this task.
    ///
    /// A step that is the target of an edge reads the findings of the step that
    /// sent its work back, and this is what tells the prompt whether there is
    /// anything to read. The scopes cross in both directions: a run-wide
    /// sender (`task = None`) sent back every task's work, so its row is
    /// evidence for a per-task target; a per-task sender's row is evidence for
    /// a run-wide target, whose prompt reads that sender's per-task findings.
    pub(crate) fn has_sent_back(&self, step: &str, target: &str, task: Option<&Task>) -> bool {
        let number = task.map(|task| task.number);
        let prefix = format!("sent-back:{target}:");
        self.rows
            .iter()
            .filter_map(|line| LogRow::parse(line))
            .any(|row| {
                row.step == step
                    && row.outcome.starts_with(&prefix)
                    && match number {
                        Some(number) => row.task.is_none() || row.task == Some(number),
                        None => true,
                    }
            })
    }

    /// The tasks whose work `step` sent back to `target`.
    ///
    /// A per-task sender's rows name the tasks whose findings a run-wide
    /// target must read; the artifacts and repairs are per task, so the prompt
    /// names only the tasks that actually came back.
    pub(crate) fn sent_back_tasks(&self, step: &str, target: &str) -> BTreeSet<u32> {
        let prefix = format!("sent-back:{target}:");
        self.rows
            .iter()
            .filter_map(|line| LogRow::parse(line))
            .filter(|row| row.step == step && row.outcome.starts_with(&prefix))
            .filter_map(|row| row.task)
            .collect()
    }

    /// The newest repair this step wrote, for the findings paragraph of the
    /// prompt an edge's target receives.
    ///
    /// A repair is where a failed gate's output survives the report: the
    /// `sent-back` row names the round, and this file names what went wrong.
    /// Reading it back by number keeps the pointer stable across a resume.
    pub(crate) fn latest_repair(&self, step: &str, task: Option<&Task>) -> Option<PathBuf> {
        self.latest_repair_for(step, task.map(|task| task.number))
    }

    /// [`Runner::latest_repair`] by task number, for a prompt that reads a
    /// per-task sender's findings for a run-wide target.
    pub(crate) fn latest_repair_for(&self, step: &str, task: Option<u32>) -> Option<PathBuf> {
        let dir = self.issue.join("repairs");
        let entries = fs::read_dir(&dir).ok()?;
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
            .collect();
        // Repairs are numbered by `next_number`, so the newest is the highest
        // number — not the lexicographically last name, which ranks `99.md`
        // above `100.md`. Numeric names come first, newest first; anything else
        // (a planted file) keeps a deterministic reverse-name order behind them.
        let repair_number = |path: &PathBuf| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<u32>().ok())
        };
        paths.sort_by(
            |left, right| match (repair_number(left), repair_number(right)) {
                (Some(left_number), Some(right_number)) => {
                    right_number.cmp(&left_number).then_with(|| right.cmp(left))
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => right.cmp(left),
            },
        );
        let wanted_task = task.map(|number| format!("{number:02}"));
        let mut fallback = None;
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
                // A step that runs once (a gate above the merge queue) writes
                // its repair without a task; it still names the work it sent
                // back, so it is the fallback for a per-task target.
                if document.front.get("task").is_none() {
                    fallback.get_or_insert(path);
                }
                continue;
            }
            return Some(path);
        }
        fallback
    }

    /// Un-complete `span` for `task`, so the run walks up to the target again.
    ///
    /// A per-task step is cleared for one task only: the other tasks' work was
    /// not sent back, and clearing them would rattle their lanes. A step that
    /// runs once is cleared from the graph-done set instead, and `task` is the
    /// task of the step that took the edge — `None` when that step runs once,
    /// in which case its findings concern every task and every task's work is
    /// cleared.
    pub(crate) fn uncomplete_span(&mut self, span: &[String], task: Option<u32>) {
        uncomplete_span_in(&mut self.done, &mut self.completed, span, task);
    }
}

#[cfg(test)]
pub(crate) mod tests;
