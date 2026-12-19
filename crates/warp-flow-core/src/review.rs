//! Review actions: the engine's durable verbs for a person reviewing a run.
//!
//! A review action is not a UI transition. The engine decides eligibility from
//! the pinned workflow and the run record, refuses with a sentence when a
//! condition is missing, and records an accepted action under the issue folder
//! so a rebuilt runner replays the same state (ADR-0009, ADR-0023). This module
//! owns the Request changes verb:
//!
//! - eligibility is a read-only query over the pinned workflow, `run.md`, the
//!   task files and the open question files;
//! - an accepted action writes the person's note as a numbered finding under
//!   `findings/` and takes the completed review step's declared
//!   `verdict_changes` edge through the scheduler's own edge helpers, consuming
//!   one round and un-completing the target's per-task span;
//! - the model's review artifact is never rewritten, and a refusal writes
//!   nothing at all — it does not even acquire the run lock.
//!
//! Taking the edge is the same operation a `verdict: changes` review artifact
//! performs: the `sent-back:<to>:<trigger>` row in `run.md` is the durable
//! round, and the next code attempt's prompt names the finding written for that
//! round.

use std::cmp::Ordering;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::artifact::{Document, FrontMatter, Issue, Task};
use crate::graph::{Edge, Step, StepKind, Trigger, Workflow};
use crate::harness::{Harness, SharedHarness, StepOutcome, StepRequest};
use crate::layout;
use crate::run::graph::{EdgeOutcome, EdgeSource, RunReplay, edge_rounds_in, replay_run};
use crate::run::session::{next_number, timestamp};
use crate::run::state::{LogRow, is_closed_status};
use crate::run::steps::artifact_name_for;
use crate::run::{NullLog, Runner, RunnerConfig};
use crate::worktree::Repo;
use crate::{Error, Result};

/// The engine's answer to which review actions apply to one task of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewEligibility {
    /// The task the query was for.
    pub task: u32,
    /// Whether Request changes is available for that task, and if not why.
    pub request_changes: RequestChangesEligibility,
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

/// The pinned workflow and the run's record as a read-only review query sees
/// them.
struct RunView {
    issue: PathBuf,
    workflow: Workflow,
    tasks: Issue,
    document: Document,
    replay: RunReplay,
    edge_floor: usize,
}

/// Read the pinned workflow, validating the graph the run pinned.
fn load_workflow(issue: &Path) -> Result<Workflow> {
    let path = layout::pinned_workflow(issue);
    let workflow = match Workflow::read(&path) {
        Ok(workflow) => workflow,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
            return Err(Error::Run(format!(
                "`{}` has no pinned workflow; prepare the run before requesting changes.",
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
fn load_view(issue: &Path) -> Result<Option<RunView>> {
    let run_path = issue.join("run.md");
    let text = match fs::read_to_string(&run_path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(&run_path, error)),
    };
    let document = Document::parse(&text).map_err(|error| error.at_path(&run_path))?;
    let workflow = load_workflow(issue)?;
    let tasks = Issue::open(issue)?;
    let raw_edge_floor = document
        .front
        .get("attempt_window")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let replay = replay_run(&workflow, &document, raw_edge_floor);
    let edge_floor = raw_edge_floor.min(replay.rows.len());
    Ok(Some(RunView {
        issue: issue.to_path_buf(),
        workflow,
        tasks,
        document,
        replay,
        edge_floor,
    }))
}

fn issue_id(issue: &Path) -> String {
    issue
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| issue.display().to_string())
}

fn no_run_record(issue: &Path) -> String {
    format!(
        "`{}` has no run record yet; start the run before requesting changes.",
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
fn merge_refusal(view: &RunView) -> Option<String> {
    if let Some(running) = view.document.front.get("running") {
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
                return Some(format!(
                    "a merge is in flight (`{label}`); wait for it to finish before requesting \
                     changes."
                ));
            }
        }
    }
    if let Some(task) = view
        .tasks
        .tasks()
        .iter()
        .find(|task| task.status.is_resolved())
    {
        return Some(format!(
            "task {:02} is resolved, so a merge has already landed for this run; code on `main` \
             cannot be sent back.",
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
                "step `{}` landed a merge for {task}; code on `main` cannot be sent back.",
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
             that reset code are refused once a merge has started."
        ));
    }
    None
}

/// The engine's Request changes decision for one task of a loaded run view.
///
/// This is the one place the conditions are ordered: open record, existing
/// task, no open question, no merge started/landed/in flight, then a completed
/// per-task review step with a declared `verdict_changes` edge, its real
/// per-task artifact and a round left in the edge's budget.
fn request_changes_plan(view: &RunView, task: u32) -> Result<RequestChangesEligibility> {
    if let Some(status) = view.document.front.get("status")
        && is_closed_status(status.trim())
    {
        return Ok(RequestChangesEligibility::Refused {
            reason: closed_record(&view.issue, status.trim()),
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
    if let Some(reason) = merge_refusal(view) {
        return Ok(RequestChangesEligibility::Refused { reason });
    }

    let candidates: Vec<&Step> = view
        .workflow
        .steps
        .iter()
        .filter(|step| is_review_step(step))
        .collect();
    if candidates.is_empty() {
        return Ok(RequestChangesEligibility::Refused {
            reason: "the pinned workflow has no per-task review step; add a harness step with a \
                     `verdict_changes` edge before requesting changes."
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
                 goes; add one to the pinned workflow before requesting changes."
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
            view.edge_floor,
            &step.id,
            edge,
            Some(task),
        );
        let budget = edge.budget();
        if rounds >= budget {
            refusal.get_or_insert_with(|| {
                format!(
                    "`{}`'s `verdict_changes` edge to `{}` has spent its budget of {budget} for \
                     task {task:02}; raise the edge's budget in the pinned workflow before \
                     requesting changes.",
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
                 pinned workflow's review step and edge budget."
            )
        }),
    })
}

/// The read-only eligibility query for one task of one run.
///
/// It reads the pinned workflow, `run.md`, the task files and the open question
/// files without taking the run lock and without writing anything, so a view
/// can ask why an action is unavailable without racing the engine.
pub fn eligibility(issue: &Path, task: u32) -> Result<ReviewEligibility> {
    let request_changes = match load_view(issue)? {
        Some(view) => request_changes_plan(&view, task)?,
        None => RequestChangesEligibility::Refused {
            reason: no_run_record(issue),
        },
    };
    Ok(ReviewEligibility {
        task,
        request_changes,
    })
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
    let Some(view) = load_view(issue)? else {
        return Ok(RequestChangesOutcome::Refused {
            reason: no_run_record(issue),
        });
    };
    if let RequestChangesEligibility::Refused { reason } = request_changes_plan(&view, task)? {
        return Ok(RequestChangesOutcome::Refused { reason });
    }
    let workflow = view.workflow.clone();

    // Reuse the scheduler's own record writers and edge helpers under the
    // engine's run lock. The runner never dispatches a session here: the
    // action only needs its loaded state and its `take_edge`.
    let repo = Repo::open(issue).ok();
    let mut config =
        RunnerConfig::with_factory(issue.to_path_buf(), workflow, SharedHarness(NoopHarness));
    config.workdir = repo
        .as_ref()
        .map_or_else(|| issue.to_path_buf(), |repo| repo.root.clone());
    config.repo = repo;
    config.log = Box::new(NullLog);
    let mut runner = Runner::resume_with_factory(config)?;

    // Re-read under the lock: the state that will be mutated is the state the
    // record holds now, not the state the pre-check saw.
    let Some(view) = load_view(issue)? else {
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
        let entries = fs::read_dir(&dir).ok()?;
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
            .collect();
        let finding_number = |path: &PathBuf| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<u32>().ok())
        };
        paths.sort_by(
            |left, right| match (finding_number(left), finding_number(right)) {
                (Some(left_number), Some(right_number)) => {
                    right_number.cmp(&left_number).then_with(|| right.cmp(left))
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => right.cmp(left),
            },
        );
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
}
