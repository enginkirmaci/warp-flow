//! Turning a run's log and task files into the step bands and lanes the run
//! screen draws.

use std::collections::{BTreeMap, BTreeSet};

use warp_flow_core::graph::{Step, StepKind, Workflow};

use super::model::{LaneView, LogGroup, Question, RunRow, RunState, StepState, StepView, TaskRow};

/// The workflow's steps in topological order. Independent steps keep their
/// declaration order. A cycle or an unknown dependency (which the engine
/// rejects) falls back to declaration order, so a bad copy still draws.
pub(super) fn topological_steps(workflow: &Workflow) -> Vec<&Step> {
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
pub(super) fn step_views(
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
pub(super) fn log_steps(rows: &[RunRow], questions: &[Question]) -> Vec<StepView> {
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
pub(super) fn lane_view(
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
pub(super) fn step_state(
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
            // A `waiting` row records that a question was asked; the question
            // file is what says it is still open. A harness step whose answer
            // was written (the question file is no longer open) must not keep
            // saying "Waiting on you": it is answered and the engine's next row
            // says what happened. That is the same reading the log-only
            // fallback (`log_steps`) gives, and the same rule a question step
            // already had.
            return if open {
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
pub(super) fn aggregate_state(lanes: &[LaneView]) -> StepState {
    if lanes.is_empty() {
        return StepState::Idle;
    }
    if lanes.iter().any(|lane| lane.state == StepState::Failed) {
        return StepState::Failed;
    }
    if lanes.iter().any(|lane| lane.state == StepState::Running) {
        return StepState::Running;
    }
    // A held result is a human stop of its own, never done and never an open
    // question; it outranks an idle lane in the band's one state.
    if lanes.iter().any(|lane| lane.state == StepState::Held) {
        return StepState::Held;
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
        // The engine's durable held result: the result gate answered `no`
        // and awaits a fresh approval. Not `done`, so the rail and counts
        // never report the gate as finished while the run is held.
        "held" => StepState::Held,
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
    if step.kind == StepKind::Summary {
        parts.push("deterministic report".to_owned());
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
                latest_row(rows, &step.id, None).map(|row| {
                    if row.outcome == "held" {
                        // A held result is not an approval: the `no` was
                        // consumed and the engine awaits a fresh Approve
                        // result.
                        "result held".to_owned()
                    } else {
                        format!("answered · {}", row.at)
                    }
                })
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
