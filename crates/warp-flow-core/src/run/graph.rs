//! The graph as a run sees it: what is ready, what is done, and the record's
//! edges back.
//!
//! A pass collects the enabled steps whose dependencies are done and expands a
//! `per_task` step across the ready tasks it has not run for yet. A rework edge
//! is the one loop the graph allows (ADR-0016); every round is a `sent-back` row
//! in `run.md`, so a resumed run continues the budget instead of starting over.

use std::collections::BTreeSet;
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

/// Remove the run's landed work: each merged task's worktree and branch, then
/// whatever git still lists (ADR-0021).
///
/// Idempotent: a worktree or branch that is already gone is skipped, so a
/// resumed cleanup finishes what a failed one started. A branch is deleted with
/// `-d`, which refuses an unmerged branch — but every task here is resolved, so
/// its branch is on `main`.
pub(crate) fn run_cleanup(repo: &Repo, tasks: &[Task]) -> Result<StepOutcome> {
    let mut removed = 0usize;
    for task in tasks {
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
        let deleted = git(&repo.root, &["branch", "-d", "--", &branch])?;
        require_git(
            &deleted,
            &format!("delete the merged branch `{branch}`"),
            &repo.root,
        )?;
        removed += 1;
    }
    let pruned = crate::worktree::prune(repo)?;
    Ok(StepOutcome::Done {
        wrote: Vec::new(),
        text: format!("cleaned up {removed} merged task(s); pruned {pruned} worktree(s)"),
    })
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
    /// than its budget allows applies the edge's `on_exhausted` instead: by
    /// default it fails here, and `run.md` records a `blocked` row rather than
    /// one more `sent-back`.
    pub(crate) fn take_edge(
        &mut self,
        step: &Step,
        edge: &Edge,
        task: Option<&Task>,
        attempt: u32,
    ) -> Result<Option<RunStatus>> {
        let target = edge.to.clone();
        let budget = edge.budget();
        let rounds = self.edge_rounds(&step.id, edge, task) + 1;
        if rounds > budget {
            if edge.exhausted() == OnExhausted::Continue {
                // The loop ran its course and the graph said that is tolerable:
                // the step finishes as it would have without the edge.
                if step.kind == StepKind::Question
                    && let Some(path) = self.answered_question(step, task)?
                {
                    self.mark_question_consumed(&path)?;
                }
                let outcome = if step.kind == StepKind::Gate {
                    "passed"
                } else {
                    "done"
                };
                self.attempts
                    .insert((step.id.clone(), task.map(|task| task.number)), attempt);
                self.record_row(step, task, attempt, outcome)?;
                self.mark_done(step, task);
                let line = format!(
                    "{} attempt {attempt}: {outcome}; the edge to `{target}` spent its budget \
                     of {budget} and is set to continue",
                    step_label(step, task)
                );
                self.log_line(&line);
                return Ok(None);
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
            // `Retry::Never` is what makes this the step's last attempt: the
            // loop has run its course, whatever the attempt budget still says.
            self.register_failure(step, task, attempt, &failure, Retry::Never)?;
            self.status = RunStatus::Blocked;
            self.write_run()?;
            self.log_line("run blocked");
            return Ok(Some(RunStatus::Blocked));
        }

        self.record_row(step, task, attempt, &format!("sent-back:{}", edge.key()))?;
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
        Ok(None)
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
        self.edge_floor = 0;
        self.record.clear();
        self.note = None;
        // One timestamp for the record and the skipped rows: they are written
        // together, before anything runs.
        let now = timestamp(SystemTime::now());
        self.started = now.clone();
        // A disabled step makes no attempt, so its row's attempt stays 0: the
        // step is part of the run's record without ever having been run.
        for step in self.workflow.steps.iter().filter(|step| !step.enabled) {
            self.rows.push(row_line(&step.id, None, 0, "skipped", &now));
        }
        self.write_run()?;
        // The first of the engine's commit points (AGENTS.md): a fresh run's
        // folder — spec, tasks, the pinned graph and the opening `run.md` —
        // lands before the first step reads it.
        self.commit_issue(&format!("flow: issue {}", self.issue_name()))?;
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
        if let Some(started) = document.front.get("started") {
            self.started = started.to_owned();
        }
        // A retry opens a new attempt and edge window; the row boundary it
        // started at is part of the record so a later Continue resume counts
        // only the rounds since that retry.
        self.edge_floor = document
            .front
            .get("attempt_window")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        self.done.clear();
        self.premerge_done.clear();
        self.completed.clear();
        self.rows.clear();
        self.pending_questions.clear();
        self.record.clear();
        for line in document.body.split_inclusive('\n') {
            if let Some(note) = line.trim().strip_prefix("**Record:**") {
                let note = note.trim();
                if !note.is_empty() {
                    self.record.push(note.to_owned());
                }
                continue;
            }
            let Some(row) = LogRow::parse(line) else {
                continue;
            };
            let index = self.rows.len();
            self.rows.push(row.line);
            if row.outcome == "skipped" {
                continue;
            }
            let Some(step) = self.workflow.step(&row.step) else {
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
            let success = matches!(row.outcome.as_str(), "done" | "passed" | "merged");
            // The newest attempt number per step and task is the window's
            // high-water mark, so a resumed run continues its budgets instead
            // of handing every step a fresh one. A `sent-back` row is not a
            // spent attempt — taking an edge leaves the step's budget whole —
            // so it does not raise the mark.
            if !row.outcome.starts_with("sent-back") && index >= self.edge_floor {
                let key = (row.step.clone(), row.task);
                let spent = self.attempts.entry(key).or_insert(0);
                *spent = (*spent).max(row.attempt);
            }
            if per_task {
                let Some(number) = row.task else {
                    continue;
                };
                {
                    let numbers = self.completed.entry(row.step.clone()).or_default();
                    if success {
                        numbers.insert(number);
                    } else {
                        numbers.remove(&number);
                    }
                }
                if let Some(target) = &target {
                    let span = self.workflow.edge_span(&row.step, target);
                    self.uncomplete_span(&span, Some(number));
                }
            } else if row.task.is_none() {
                if success {
                    self.done.insert(row.step.clone());
                } else {
                    self.done.remove(&row.step);
                }
                if let Some(target) = &target {
                    let span = self.workflow.edge_span(&row.step, target);
                    self.uncomplete_span(&span, None);
                }
            }
        }
        self.edge_floor = self.edge_floor.min(self.rows.len());
        if let Some(list) = document.front.get("retried") {
            self.retried = list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect();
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
        let ready: BTreeSet<u32> = issue.ready_tasks().iter().map(|task| task.number).collect();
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
                        task.status.is_resolved()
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
        let unresolved: Vec<&Task> = issue
            .tasks()
            .iter()
            .filter(|task| !task.status.is_resolved())
            .collect();
        match unresolved.as_slice() {
            [] => "no step can run".to_owned(),
            [task] => format!(
                "task {:02} `{}` is not resolved ({}) and no step can advance it",
                task.number, task.title, task.status
            ),
            tasks => {
                let named = tasks
                    .iter()
                    .map(|task| format!("{:02} `{}` ({})", task.number, task.title, task.status))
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
    pub(crate) fn verdict_decision(&self, step: &Step, task: Option<&Task>) -> VerdictDecision {
        // A step that declares no verdict edge has nothing to read: its `Done`
        // is `Done`, exactly as it was before edges existed.
        if !step
            .edges
            .iter()
            .any(|edge| matches!(edge.when, Trigger::VerdictChanges | Trigger::VerdictReady))
        {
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
    ) -> Result<VerdictStep> {
        let VerdictDecision { trigger, failure } = self.verdict_decision(step, task);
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
            Some(edge) => match self.take_edge(step, edge, task, attempt)? {
                Some(status) => Ok(VerdictStep::Stopped(status)),
                None => Ok(VerdictStep::Looped),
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
    pub(crate) fn verdict(&self, step: &Step, task: Option<&Task>) -> Verdict {
        let Some(name) = artifact_name(step, task) else {
            return Verdict::Refused(Failure {
                outcome: FailureOutcome::Blocked,
                summary: format!(
                    "step `{}` reworks an earlier step but declares no artifact to judge",
                    step.id
                ),
                detail: None,
            });
        };
        let path = self.issue.join(&name);
        let document = match Document::read(&path) {
            Ok(document) => document,
            Err(error) => {
                return Verdict::Refused(Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: format!(
                        "step `{}` declares `{name}` but wrote no readable artifact: {error}",
                        step.id
                    ),
                    detail: None,
                });
            }
        };
        match document.front.get("verdict").map(str::trim) {
            // A step that says nothing about its verdict has finished: only
            // `changes` sends work back, so everything else advances the run as
            // it always has.
            None | Some("") | Some("ready") => Verdict::Ready,
            Some("changes") => Verdict::Changes,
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

    /// How many times this step has sent this task's work back so far.
    ///
    /// The rows are the durable round number: a resumed run reads them back and
    /// continues the budget rather than starting it over.
    ///
    /// The row's outcome is `sent-back:<to>:<trigger>`, so one step's several
    /// edges count their rounds apart (ADR-0023).
    pub(crate) fn edge_rounds(&self, step: &str, edge: &Edge, task: Option<&Task>) -> u32 {
        let number = task.map(|task| task.number);
        let key = format!("sent-back:{}", edge.key());
        self.rows
            .iter()
            // A person's retry opens a new window: only the rounds taken
            // since then count against the edge's budget.
            .skip(self.edge_floor)
            .filter_map(|line| LogRow::parse(line))
            .filter(|row| row.step == step && row.task == number && row.outcome == key)
            .count() as u32
    }

    /// Whether this step has taken any edge back to `target` for this task.
    ///
    /// A step that is the target of an edge reads the findings of the step that
    /// sent its work back, and this is what tells the prompt whether there is
    /// anything to read.
    pub(crate) fn has_sent_back(&self, step: &str, target: &str, task: Option<&Task>) -> bool {
        let number = task.map(|task| task.number);
        let prefix = format!("sent-back:{target}:");
        self.rows
            .iter()
            .filter_map(|line| LogRow::parse(line))
            .any(|row| row.step == step && row.task == number && row.outcome.starts_with(&prefix))
    }

    /// The newest repair this step wrote, for the findings paragraph of the
    /// prompt an edge's target receives.
    ///
    /// A repair is where a failed gate's output survives the report: the
    /// `sent-back` row names the round, and this file names what went wrong.
    /// Reading it back by number keeps the pointer stable across a resume.
    pub(crate) fn latest_repair(&self, step: &str, task: Option<&Task>) -> Option<PathBuf> {
        let dir = self.issue.join("repairs");
        let entries = fs::read_dir(&dir).ok()?;
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
            .collect();
        paths.sort();
        paths.reverse();
        let wanted_task = task.map(|task| format!("{:02}", task.number));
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
        for id in span {
            self.done.remove(id);
            match task {
                Some(number) => {
                    if let Some(numbers) = self.completed.get_mut(id) {
                        numbers.remove(&number);
                    }
                }
                None => {
                    self.completed.remove(id);
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
