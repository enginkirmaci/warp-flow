//! The merge queue and the engine's own commits into the issue folder.
//!
//! A merge is a barrier: it waits for everything in flight and starts nothing,
//! because the queue refuses a checkout with uncommitted work. Only a merge that
//! lands a commit resolves a task.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

/// What one attempt to commit the issue folder did.
pub(crate) enum CommitOutcome {
    /// The issue folder was committed under the message.
    Committed,
    /// `HEAD` already carries that message and the issue folder is clean.
    AlreadyLanded,
    /// There was nothing to commit (or no repository to commit from).
    NothingToCommit,
    /// The checkout is on another branch or a detached HEAD.
    NotOnMain { root: PathBuf, branch: String },
    /// The issue folder is outside the repository.
    OutsideRepository { root: PathBuf },
}

/// Run one git command in `dir` with no terminal prompt.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    crate::process::hide_console(&mut command);
    command
        .output()
        .map_err(|error| Error::Run(format!("could not run git in {}: {error}", dir.display())))
}

/// Parse a `push pending: task NN step ID attempt A` record marker.
fn parse_push_marker(note: &str) -> Option<(u32, String, u32)> {
    let rest = note.strip_prefix("push pending: task ")?;
    let mut words = rest.split_whitespace();
    let task = words.next()?.parse::<u32>().ok()?;
    if words.next()? != "step" {
        return None;
    }
    let step = words.next()?.to_owned();
    if words.next()? != "attempt" {
        return None;
    }
    let attempt = words.next()?.parse::<u32>().ok()?;
    Some((task, step, attempt))
}

/// Turn a failed git invocation into an engine error with git's last line.
pub(crate) fn require_git(output: &std::process::Output, action: &str, dir: &Path) -> Result<()> {
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("git failed");
    Err(Error::Run(format!(
        "git could not {action} in {}: {reason}",
        dir.display()
    )))
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// Run the merge queue for one task and write `resolved` on success.
    pub(crate) fn run_merge_step(&mut self, step: &Step, task: Option<&Task>) -> Result<StepRun> {
        let task = task.ok_or_else(|| {
            Error::Run(format!(
                "merge step `{}` is per task but no task is ready for it",
                step.id
            ))
        })?;
        let repo = self.repo.clone().ok_or_else(|| {
            Error::Run(format!(
                "merge step `{}` needs a repository in the runner config",
                step.id
            ))
        })?;
        let worktree = self.worktree(task)?;
        let label = step_label(step, Some(task));
        // A resumed merge continues from the attempts its record already
        // spent. Starting at 1 again would repeat row numbers and hand a
        // resumed run a second budget it never opened (a person's retry is the
        // ResumeReason that clears the map, not a merge loop).
        let key = (step.id.clone(), Some(task.number));
        let mut attempt = self
            .attempts
            .get(&key)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);

        // PR mode is a different merge turn (ADR-0035): it pushes the branch,
        // opens or reuses the PR and waits for a person; it never runs the
        // local merge queue or its conflict/gate repair steps.
        if step.is_pr_merge() {
            return self.run_pr_merge_step(step, task, &repo, &worktree, &label, attempt);
        }

        // A question asked by one of the merge's named repair steps is a
        // person's turn: the merge cannot hold its turn open for it, so the
        // turn blocks with a repair naming the open question (ADR-0025, D3)
        // without spending another merge attempt on the unchanged branch.
        for target in [step.on_conflict.as_deref(), step.on_gate_failed.as_deref()]
            .into_iter()
            .flatten()
        {
            let Some(target_step) = self.workflow.step(target).cloned() else {
                continue;
            };
            if let Some(path) = self.session_waiting(&target_step, Some(task))? {
                let line = format!("{label}: still waiting on {}", path.display());
                self.log_line(&line);
                self.note = Some(format!(
                    "the merge's `{target}` step asked a question: {}",
                    path.display()
                ));
                return Ok(StepRun::Blocked);
            }
        }

        // A question that was answered is the named step's next input, not a
        // reason to try the unchanged branch again: run the step with the
        // answer before the merge attempt, so a question never spends a merge
        // attempt and `max_attempts = 2` still reaches the step.
        for target in [step.on_conflict.as_deref(), step.on_gate_failed.as_deref()]
            .into_iter()
            .flatten()
        {
            let Some(target_step) = self.workflow.step(target).cloned() else {
                continue;
            };
            // The first pass blocked if an open question was still waiting
            // (`session_waiting`). A newest `waiting` row with no open question
            // therefore means the answer was written — or was already consumed
            // by a turn that crashed before its session reported — so the
            // step runs with that answer before the merge is attempted again.
            if self
                .newest_row(&target_step.id, Some(task.number))
                .is_none_or(|row| row.outcome != "waiting")
            {
                continue;
            }
            let conflict = step.on_conflict.as_deref() == Some(target);
            let outcome = self.run_merge_repair(step, task, &target_step)?;
            if let Some(result) = self.apply_merge_repair_outcome(
                step,
                task,
                attempt,
                target,
                conflict,
                &worktree.path,
                outcome,
            )? {
                return Ok(result);
            }
        }

        loop {
            // The engine owns the issue folder, so whatever it wrote since the
            // last merge (spec, tasks, run.md, a repair) is committed before the
            // queue insists on a clean main checkout. A failed commit is the
            // engine's failure, recorded as a blocked attempt with a repair
            // instead of leaving `run.md` saying `running`.
            // No `flow: record` commit here (K01): the issue folder's uncommitted
            // record is staged into the task's squash commit by the queue, so
            // the task lands on `main` as one commit.
            self.attempts.insert(key.clone(), attempt);

            // A git failure — an unclean task worktree, a main checkout on
            // another branch, a rebase that could not start — is a failed
            // attempt with a repair, not an engine error that abandons the run
            // with `run.md` still saying `running`. Retrying cannot fix most of
            // them, so the repair is the record and the person's retry is the
            // next window.
            let outcome = match crate::merge::merge_with_revision(
                MergeRequest {
                    repo: repo.clone(),
                    worktree: worktree.clone(),
                    main: "main".to_owned(),
                    gates: self.merge_gates(step)?,
                    push: step.push,
                    ledger: Some(self.issue.clone()),
                },
                Some(self.workflow.revision),
            ) {
                Ok(outcome) => outcome,
                Err(error) => {
                    // The squash commit now carries the engine's record, so a
                    // commit that git refuses (a locked index, a failing hook)
                    // is the engine failing to record its work: blocked, with
                    // the repair that names it.
                    if error
                        .to_string()
                        .contains("git could not commit the squash")
                        || error
                            .to_string()
                            .contains("git could not stage the issue folder")
                        || error.to_string().contains("squashing ")
                    {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    let failure = Failure {
                        outcome: FailureOutcome::Failed,
                        summary: format!("the merge queue could not finish: {error}"),
                        detail: None,
                    };
                    self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
                    return Ok(StepRun::Blocked);
                }
            };

            match outcome {
                MergeOutcome::Merged { commit } => {
                    // Record the push obligation before any record write: a
                    // crash anywhere between here and the push leaves a durable
                    // marker the next resume settles, so the run can never
                    // finish while the remote is behind.
                    if step.push {
                        self.mark_push_pending(step, task, attempt)?;
                    }
                    // Resolve the task before the `merged` row is written: a
                    // crash between the two then leaves the task resolved
                    // without the row (or both), never a `merged` row whose
                    // task is still ready for the merge's named repair steps
                    // to receive as ordinary work.
                    if let Err(error) = self.resolve_task(task.number, &commit) {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    if let Err(error) = self.record_row(step, Some(task), attempt, "merged") {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    // No `flow: resolve` commit (K01): the resolved task and the
                    // `merged` row are amended into the squash commit that just
                    // landed, while it is still `main`'s unpushed tip. The
                    // amend changes the commit id, so the task records it again
                    // and that line is folded in by a second amend.
                    let folded = match crate::merge::fold_ledger_into(
                        &repo,
                        &commit,
                        task.number,
                        &self.issue,
                    ) {
                        Ok(folded) => folded,
                        Err(error) => {
                            return self.block_merge_engine_failure(step, task, attempt, &error);
                        }
                    };
                    let commit = folded;
                    // The `**Merged:**` line names the final commit, which an
                    // amend cannot contain itself. It is written now and joins
                    // `main` with the next task's squash commit, or with the
                    // run's closing `flow: done` record.
                    if let Err(error) = self.resolve_task(task.number, &commit) {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    if step.push {
                        if let Err(error) =
                            crate::merge::push_main(&repo.root, &format!("merged {commit} locally"))
                        {
                            return self.block_merge_push_failure(step, task, attempt, &error);
                        }
                        self.clear_push_pending(&step.id, task.number)?;
                    }
                    let line = format!("{label} attempt {attempt}: merged {commit}");
                    self.log_line(&line);
                    return Ok(StepRun::Done);
                }
                MergeOutcome::AlreadyMerged { commit } => {
                    // The merge landed before the run recorded it (a crash
                    // between `git merge` and the row). The branch is already
                    // an ancestor of `main` with a merge commit naming it, so
                    // the record is reconciled instead of merging it twice.
                    // The same order as a fresh merge keeps the record from
                    // ever saying merged while the task still waits for work,
                    // and a requested push is owed here too (EN-01).
                    if step.push {
                        self.mark_push_pending(step, task, attempt)?;
                    }
                    if let Err(error) = self.resolve_task(task.number, &commit) {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    if let Err(error) = self.record_row(step, Some(task), attempt, "merged") {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    // No `flow: resolve` commit (K01): the reconciled record joins
                    // the task's squash commit when that commit is still `main`'s
                    // tip, and otherwise stays uncommitted until the next squash
                    // commit or the run's closing `flow: done` record.
                    let folded = match crate::merge::fold_ledger_into(
                        &repo,
                        &commit,
                        task.number,
                        &self.issue,
                    ) {
                        Ok(folded) => folded,
                        Err(error) => {
                            return self.block_merge_engine_failure(step, task, attempt, &error);
                        }
                    };
                    if let Err(error) = self.resolve_task(task.number, &folded) {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                    if step.push {
                        let context = format!(
                            "task branch `{}` was already merged as {commit}",
                            worktree.branch
                        );
                        if let Err(error) = crate::merge::push_main(&repo.root, &context) {
                            return self.block_merge_push_failure(step, task, attempt, &error);
                        }
                        self.clear_push_pending(&step.id, task.number)?;
                    }
                    let line = format!(
                        "{label} attempt {attempt}: already merged as {commit}; task resolved"
                    );
                    self.log_line(&line);
                    return Ok(StepRun::Done);
                }
                MergeOutcome::NothingToDo => {
                    // An empty branch is not a merge: the task landed nothing,
                    // so resolving it would close the run on work that does not
                    // exist. The branch cannot gain commits between two attempts,
                    // so this is the step's last attempt: retrying the identical
                    // merge would only spend the budget, and the summary names
                    // the repository the queue measured because an empty branch
                    // usually means the `code` step committed into another
                    // checkout.
                    let failure = Failure {
                        outcome: FailureOutcome::Empty,
                        summary: format!(
                            "task {:02}'s branch has no commits to merge into `{}`",
                            task.number,
                            repo.root.display()
                        ),
                        detail: None,
                    };
                    // `Retry::Never` leaves the merge's attempt budget intact:
                    // the failure is not a spent attempt on a strategy that
                    // could work, and a person's retry of the blocked run opens
                    // a new window with the whole budget.
                    self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
                    return Ok(StepRun::Blocked);
                }
                MergeOutcome::Conflicted { files } => {
                    let summary = if files.is_empty() {
                        "the rebase or the merge conflicted".to_owned()
                    } else {
                        format!("the merge conflicted in: {}", files.join(", "))
                    };
                    let failure = Failure {
                        outcome: FailureOutcome::Conflicted,
                        summary,
                        detail: (!files.is_empty()).then(|| files.join("\n")),
                    };
                    if self.register_failure(
                        step,
                        Some(task),
                        attempt,
                        &failure,
                        Retry::WhileBudget,
                    )? {
                        return Ok(StepRun::Blocked);
                    }
                    // The conflicted attempt wrote the repair its conflict step
                    // reads. Run that step inside the merge's turn: the merge is
                    // a barrier, so nothing else is in flight, and its own
                    // attempt loop records its rows and repairs on this thread.
                    if let Some(target) = step.on_conflict.as_deref() {
                        let resolver = self.workflow.step(target).cloned().ok_or_else(|| {
                            Error::Run(format!(
                                "merge step `{}` names the conflict step `{target}`, which is \
                                 not in the graph",
                                step.id
                            ))
                        })?;
                        let outcome = self.run_merge_repair(step, task, &resolver)?;
                        if let Some(result) = self.apply_merge_repair_outcome(
                            step,
                            task,
                            attempt,
                            target,
                            true,
                            &worktree.path,
                            outcome,
                        )? {
                            return Ok(result);
                        }
                    }
                }
                MergeOutcome::GateFailed { gate, tail } => {
                    let failure = Failure {
                        outcome: FailureOutcome::GateFailed,
                        summary: format!("gate `{gate}` failed on the rebased task branch"),
                        detail: (!tail.is_empty()).then_some(tail),
                    };
                    if self.register_failure(
                        step,
                        Some(task),
                        attempt,
                        &failure,
                        Retry::WhileBudget,
                    )? {
                        return Ok(StepRun::Blocked);
                    }
                    // Retrying the identical merge can only fail again: the
                    // branch has not changed since the gate measured it. A
                    // merge may name the step that repairs the branch, and it
                    // runs inside the merge's turn so the next attempt
                    // measures the new commits (ADR-0024).
                    if let Some(target) = step.on_gate_failed.as_deref() {
                        let fixer = self.workflow.step(target).cloned().ok_or_else(|| {
                            Error::Run(format!(
                                "merge step `{}` names the gate-failure step `{target}`, which \
                                 is not in the graph",
                                step.id
                            ))
                        })?;
                        let outcome = self.run_merge_repair(step, task, &fixer)?;
                        if let Some(result) = self.apply_merge_repair_outcome(
                            step,
                            task,
                            attempt,
                            target,
                            false,
                            &worktree.path,
                            outcome,
                        )? {
                            return Ok(result);
                        }
                    }
                }
                MergeOutcome::DirtyWorktree { paths } => {
                    // The gates passed in a tree the merge would not land: an
                    // uncommitted or untracked file would be silently dropped
                    // by a merge of the branch ref. Refuse and name the paths.
                    let named = paths.join(", ");
                    let note = format!(
                        "the task worktree {} has uncommitted changes after the gates; the \
                         merge queue refuses to merge task {:02} until it is clean",
                        worktree.path.display(),
                        task.number
                    );
                    let failure = Failure {
                        outcome: FailureOutcome::Dirty,
                        summary: if named.is_empty() {
                            note.clone()
                        } else {
                            format!("{note}: {named}")
                        },
                        detail: (!named.is_empty()).then_some(paths.join("\n")),
                    };
                    self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
                    self.note = Some(note);
                    return Ok(StepRun::Blocked);
                }
                MergeOutcome::NotOnMain { branch } => {
                    // The main checkout moved off `main` before the merge
                    // landed: merging now would move a branch the run did not
                    // mean to touch. Name the branch in the repair.
                    let on = match branch.as_deref() {
                        Some(branch) => format!("`{branch}`"),
                        None => "a detached HEAD".to_owned(),
                    };
                    let failure = Failure {
                        outcome: FailureOutcome::Failed,
                        summary: format!(
                            "the merge queue could not finish: the main checkout {} is on {on}, \
                             not `main`",
                            repo.root.display()
                        ),
                        detail: None,
                    };
                    self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
                    return Ok(StepRun::Blocked);
                }
                MergeOutcome::DirtyMain { paths } => {
                    // A dirty main is a refusal, not a failed merge: retrying
                    // the identical merge cannot clean the checkout, so this is
                    // the step's last attempt. Every other refusal leaves a
                    // repair a person can read, and so does this one — with the
                    // paths `git status` holds up, so the person knows what to
                    // clean.
                    let named = paths.join(", ");
                    let note = format!(
                        "the main checkout is dirty; the merge queue refuses to merge task {:02} \
                         until it is clean",
                        task.number
                    );
                    let failure = Failure {
                        outcome: FailureOutcome::Dirty,
                        summary: if named.is_empty() {
                            format!("{note}: `{}`", repo.root.display())
                        } else {
                            format!("{note}: {named} (`{}`)", repo.root.display())
                        },
                        detail: (!named.is_empty()).then_some(paths.join("\n")),
                    };
                    self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
                    // The repair is the readable record of *what* is dirty; the
                    // run's stopping note is the one-sentence reason a screen
                    // shows beside the blocked run.
                    self.note = Some(note);
                    return Ok(StepRun::Blocked);
                }
            }
            attempt = attempt.saturating_add(1);
        }
    }

    /// Run a merge's named repair step (conflict resolver or gate fixer)
    /// inside the merge's turn, with `running:` naming both steps.
    ///
    /// The merge's turn is not over until its named step reports: the record
    /// names both, so neither band reads as failed while the repair is being
    /// written. The outcome is returned untouched for the caller to apply.
    fn run_merge_repair(&mut self, merge: &Step, task: &Task, target: &Step) -> Result<StepRun> {
        let merge_label = running_label(&merge.id, Some(task.number));
        let target_label = running_label(&target.id, Some(task.number));
        self.current_step = Some(format!("{merge_label}, {target_label}"));
        self.write_run()?;
        let label = running_label(&target.id, Some(task.number));
        let outcome = self.run_step_inner(target, Some(task), &label);
        self.current_step = Some(merge_label);
        self.write_run()?;
        outcome
    }

    /// Apply a named repair step's outcome to the merge turn.
    ///
    /// `None` means the repair finished and the merge may try again. `Some`
    /// is the merge turn's outcome, propagated rather than collapsed: a
    /// question blocks with a repair naming it (ADR-0025, D3), and a loop or
    /// stop the named step took is the merge's outcome too (ADR-0020,
    /// ADR-0024).
    #[allow(clippy::too_many_arguments)]
    fn apply_merge_repair_outcome(
        &mut self,
        merge: &Step,
        task: &Task,
        attempt: u32,
        target: &str,
        conflict: bool,
        worktree: &Path,
        outcome: StepRun,
    ) -> Result<Option<StepRun>> {
        match outcome {
            StepRun::Done => {
                // A resolver that said done but left the rebase in progress
                // would make the next `git rebase` fail on unmerged paths. The
                // engine cannot trust a session's cleanup, so it checks.
                if conflict && crate::merge::rebase_in_progress(worktree) {
                    crate::merge::abort_rebase(worktree);
                    let failure = Failure {
                        outcome: FailureOutcome::Conflicted,
                        summary: format!(
                            "conflict step `{target}` reported done, but the rebase was still \
                             in progress; it was aborted"
                        ),
                        detail: None,
                    };
                    self.register_failure(merge, Some(task), attempt, &failure, Retry::Never)?;
                    return Ok(Some(StepRun::Blocked));
                }
                Ok(None)
            }
            StepRun::Waiting(question) => {
                if conflict {
                    crate::merge::abort_rebase(worktree);
                }
                // ADR-0025: the merge cannot hold its turn open for a person,
                // so the turn blocks with a repair naming the question.
                self.note_merge_question(merge, Some(task), attempt, target, &question)?;
                Ok(Some(StepRun::Blocked))
            }
            StepRun::Blocked => {
                if conflict {
                    crate::merge::abort_rebase(worktree);
                }
                Ok(Some(StepRun::Blocked))
            }
            StepRun::Stopped(status) => {
                if conflict {
                    crate::merge::abort_rebase(worktree);
                }
                Ok(Some(StepRun::Stopped(status)))
            }
            StepRun::Looped => {
                if conflict {
                    crate::merge::abort_rebase(worktree);
                }
                Ok(Some(StepRun::Looped))
            }
        }
    }

    /// Name the push obligation for this task in the durable run record.
    ///
    /// The marker is a `**Record:**` line (`push pending: task 01 step merge
    /// attempt 1`), so it survives a crash and a resume without a second store
    /// (D2) and a person reading `run.md` sees that a push is still owed.
    fn mark_push_pending(&mut self, step: &Step, task: &Task, attempt: u32) -> Result<()> {
        let prefix = format!("push pending: task {:02} step {} ", task.number, step.id);
        self.record.retain(|note| !note.starts_with(&prefix));
        self.record.push(format!("{prefix}attempt {attempt}"));
        self.write_run()
    }

    /// Drop the pending-push marker for one task once the push succeeded.
    fn clear_push_pending(&mut self, step_id: &str, task: u32) -> Result<()> {
        let prefix = format!("push pending: task {task:02} step {step_id} ");
        let before = self.record.len();
        self.record.retain(|note| !note.starts_with(&prefix));
        if self.record.len() != before {
            self.write_run()?;
        }
        Ok(())
    }

    /// Block a merge whose local commit landed but whose push failed.
    ///
    /// The marker stays in `run.md` and the task returns to `ready-for-agent`
    /// with its `merged` row removed: the run does not claim a merged task
    /// while the remote is behind, and the resume settles the recorded push.
    fn block_merge_push_failure(
        &mut self,
        step: &Step,
        task: &Task,
        attempt: u32,
        error: &Error,
    ) -> Result<StepRun> {
        let mut issue = Issue::open(&self.issue)?;
        issue.set_status(task.number, Status::ReadyForAgent)?;
        self.remove_merged_row(step, task, attempt);
        let failure = Failure {
            outcome: FailureOutcome::Blocked,
            summary: format!("the merge could not push its work: {error}"),
            detail: None,
        };
        self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
        self.status = RunStatus::Blocked;
        self.clear_running(&step.id, Some(task.number));
        self.write_run()?;
        self.log_line("run blocked");
        Ok(StepRun::Blocked)
    }

    /// Remove the `merged` row this attempt wrote, when a push failure sends
    /// the task back to unresolved. A row for an earlier durable round stays.
    ///
    /// `record_row` writes `durable_round` (the `attempts/` high-water mark),
    /// not the window `attempt`, into a merge row's third column. After a Retry
    /// resets the window attempt to 1 the two diverge, so match on the durable
    /// round computed before `register_failure` archives another attempt.
    fn remove_merged_row(&mut self, step: &Step, task: &Task, attempt: u32) {
        let round = self.durable_round(&step.id, Some(task.number), attempt);
        if let Some(index) = self.rows.iter().rposition(|line| {
            LogRow::parse(line).is_some_and(|row| {
                row.step == step.id
                    && row.task == Some(task.number)
                    && row.attempt == round
                    && row.outcome == "merged"
            })
        }) {
            self.rows.remove(index);
        }
        if let Some(numbers) = self.completed.get_mut(&step.id) {
            numbers.remove(&task.number);
        }
    }

    /// Settle recorded push obligations before the drive loop does any work.
    ///
    /// A blocked run resumed after a push failure (or a crash between the
    /// local merge and the push) carries the marker in `run.md`. If the task
    /// was recorded resolved and the `merged` row written, the local squash is
    /// complete (fold the record in when the crash happened before the amend)
    /// and the push is retried here; only a successful push clears the marker,
    /// so a finished run never leaves the remote behind. If the record is not
    /// complete, the merge step is still ahead in the drive loop and the
    /// marker is left for it to reconcile.
    pub(crate) fn settle_pending_pushes(&mut self) -> Result<Option<RunStatus>> {
        let Some(repo) = self.repo.clone() else {
            return Ok(None);
        };
        let mut entries: Vec<(u32, String, u32)> = self
            .record
            .iter()
            .filter_map(|note| parse_push_marker(note))
            .collect();
        // A resolved task with no `merged` row under a `push = true` merge step
        // is the other shape of an interrupted push (a crash between writing
        // the resolved task and the row, or a record from before the marker
        // existed). It is owed the same push, so give it a marker and settle it
        // here instead of letting a resolved task close the run while the
        // remote is behind.
        let push_steps: Vec<Step> = self
            .workflow
            .steps
            .iter()
            .filter(|step| step.enabled && step.kind == StepKind::Merge && step.push)
            .cloned()
            .collect();
        if !push_steps.is_empty() {
            let issue = Issue::open(&self.issue)?;
            for step in &push_steps {
                for task in issue
                    .tasks()
                    .iter()
                    .filter(|task| task.status.is_resolved())
                {
                    let has_merged_row = self.rows.iter().any(|line| {
                        LogRow::parse(line).is_some_and(|row| {
                            row.step == step.id
                                && row.task == Some(task.number)
                                && row.outcome == "merged"
                        })
                    });
                    if has_merged_row {
                        continue;
                    }
                    let has_marker = entries
                        .iter()
                        .any(|(number, id, _)| *number == task.number && *id == step.id);
                    if has_marker {
                        continue;
                    }
                    let attempt = self
                        .attempts
                        .get(&(step.id.clone(), Some(task.number)))
                        .copied()
                        .unwrap_or(1);
                    entries.push((task.number, step.id.clone(), attempt));
                }
            }
        }
        if entries.is_empty() {
            return Ok(None);
        }
        for (task_number, step_id, attempt) in entries {
            let Some(step) = self.workflow.step(&step_id).cloned() else {
                continue;
            };
            let Some(task) = Issue::open(&self.issue)?.task(task_number).cloned() else {
                continue;
            };
            if !task.status.is_resolved() {
                // Not recorded as landed yet: the merge step runs next and
                // settles the marker itself.
                continue;
            }
            let has_marker = self
                .record
                .iter()
                .filter_map(|note| parse_push_marker(note))
                .any(|(number, id, _)| number == task_number && id == step_id);
            if !has_marker {
                self.mark_push_pending(&step, &task, attempt)?;
            }
            let has_merged_row = self.rows.iter().any(|line| {
                LogRow::parse(line).is_some_and(|row| {
                    row.step == step_id && row.task == Some(task_number) && row.outcome == "merged"
                })
            });
            if !has_merged_row {
                self.record_row(&step, Some(&task), attempt, "merged")?;
            }
            let head = crate::merge::head_commit(&repo.root)?;
            let commit =
                if crate::merge::commit_has_resolved_task(&repo.root, &head, &task, &self.issue) {
                    head
                } else {
                    // The crash landed between writing the records and folding
                    // them into the squash commit: fold first, then push the
                    // commit that carries them.
                    let folded =
                        crate::merge::fold_ledger_into(&repo, &head, task_number, &self.issue)?;
                    let _ = self.resolve_task(task_number, &folded);
                    self.write_run()?;
                    folded
                };
            if let Err(error) =
                crate::merge::push_main(&repo.root, &format!("merged {commit} locally"))
            {
                self.block_merge_push_failure(&step, &task, attempt, &error)?;
                return Ok(Some(RunStatus::Blocked));
            }
            self.clear_push_pending(&step_id, task_number)?;
            let line = format!(
                "merge task {task_number:02}: push pending for {step_id} reached the remote"
            );
            self.log_line(&line);
        }
        Ok(None)
    }

    /// Note, once, that the checkout moved off `main` before an engine commit.
    pub(crate) fn note_uncommitted_off_main(&mut self, root: &Path, branch: &str) -> Result<()> {
        let on = if branch.is_empty() {
            "a detached HEAD".to_owned()
        } else {
            format!("`{branch}`")
        };
        let note = format!(
            "the checkout {} is on {on}, not `main`, so the issue folder could not be \
             committed to `main`",
            root.display()
        );
        if self.record.contains(&note) {
            return Ok(());
        }
        self.record.push(note);
        let line = format!("not committing the issue folder: the checkout is on {on}");
        self.log_line(&line);
        self.write_run()
    }

    /// Record a failed engine commit or record write inside the merge turn as
    /// a blocked attempt with a repair.
    ///
    /// A failure to commit the issue folder (or to update the record around a
    /// landed merge) is the engine's failure. Returning `Err` would leave
    /// `run.md` saying `running`; the recorded failure leaves a repair, a
    /// blocked row/status and no stale `running:` entry instead.
    pub(crate) fn block_merge_engine_failure(
        &mut self,
        step: &Step,
        task: &Task,
        attempt: u32,
        error: &Error,
    ) -> Result<StepRun> {
        let failure = Failure {
            outcome: FailureOutcome::Blocked,
            summary: format!(
                "the merge could not record its work in `{}`: {error}",
                self.issue.display()
            ),
            detail: None,
        };
        self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
        self.status = RunStatus::Blocked;
        self.clear_running(&step.id, Some(task.number));
        self.write_run()?;
        self.log_line("run blocked");
        Ok(StepRun::Blocked)
    }

    /// The gates the merge queue runs for `step`: the enabled gate steps above
    /// it that are marked `per_task`, in graph order.
    ///
    /// A rebase changes the branch a per-task gate measured, so the merge
    /// re-runs that gate on the rebased tree. A gate declared for the whole run
    /// must not run again: a gate may act rather than only check (ADR-0019), and
    /// an acting gate is not idempotent — a bump that moves a version and
    /// commits on `main` would repeat the bump inside a task worktree. A check
    /// that must gate every merge is therefore marked `per_task`.
    ///
    /// Which gate steps those are is the graph's answer (ADR-0015): a gate step
    /// the merge does not depend on does not gate the merge. The whole chain
    /// counts, not only the direct dependencies — a merge below `test` which
    /// sits below `lint` runs both — so this asks the graph for its ancestors
    /// rather than for [`Workflow::resolve`], which stops at an enabled step.
    /// Disabled gate steps are transparent, and a gate step's own `cwd` is
    /// resolved against the worktree the merge measures.
    pub(crate) fn merge_gates(&self, step: &Step) -> Result<Vec<Gate>> {
        self.workflow
            .gate_ancestors(step)
            .into_iter()
            .filter(|ancestor| ancestor.per_task)
            .map(|ancestor| self.gate_for(ancestor))
            .collect()
    }

    /// Write `resolved` on a task; the merge step is the only caller.
    pub(crate) fn resolve_task(&self, number: u32, merged: &str) -> Result<()> {
        let mut issue = Issue::open(&self.issue)?;
        // Record the landed commit before the task is closed: a crash between
        // the two leaves a merged reference on an open task (the next merge
        // attempt reconciles it as already merged) rather than a closed task
        // whose changes can no longer be resolved after cleanup.
        issue.set_merged(number, merged)?;
        issue.set_status(number, Status::Resolved)
    }

    /// Commit the engine's own files under the issue folder to `main`.
    ///
    /// The merge queue refuses a dirty main checkout, while every step writes
    /// the issue folder; committing those writes keeps the queue usable and
    /// makes the run's record durable. Only the issue folder is committed, and
    /// only when `HEAD` is on `main`: any other uncommitted change still makes
    /// the queue refuse, which is the dirty-tree rule.
    ///
    /// An issue folder outside the repository cannot be committed from here:
    /// `git` only stages paths inside its own worktree. That is said on the
    /// engine log and written into `run.md` as a `**Record:**` line, because a
    /// person looking at a run whose record never reaches `main` needs the
    /// reason rather than a merge that silently declined to commit.
    pub(crate) fn commit_issue(&mut self, message: &str) -> Result<()> {
        match self.commit_issue_outcome(message)? {
            CommitOutcome::NotOnMain { root, branch } => {
                self.note_uncommitted_off_main(&root, &branch)
            }
            CommitOutcome::OutsideRepository { root } => self.note_uncommitted_issue(&root),
            CommitOutcome::Committed
            | CommitOutcome::AlreadyLanded
            | CommitOutcome::NothingToCommit => Ok(()),
        }
    }

    /// The path-limited commit itself, without the durable notes.
    ///
    /// A load-time retry needs the facts without a write: the engine is still
    /// reading the record and has no step state to render it from yet.
    pub(crate) fn commit_issue_outcome(&self, message: &str) -> Result<CommitOutcome> {
        let Some(repo) = self.repo.as_ref() else {
            return Ok(CommitOutcome::NothingToCommit);
        };
        // The CLI may be handed a relative issue path while the kit reports an
        // absolute repository root; canonicalizing both makes the prefix check
        // mean what it says without changing the paths the run reports.
        let root = repo
            .root
            .canonicalize()
            .unwrap_or_else(|_| repo.root.clone());
        let issue = self
            .issue
            .canonicalize()
            .unwrap_or_else(|_| self.issue.clone());
        let Ok(relative) = issue.strip_prefix(&root) else {
            return Ok(CommitOutcome::OutsideRepository { root });
        };
        if relative.as_os_str().is_empty() {
            return Ok(CommitOutcome::NothingToCommit);
        }

        let head = git(&root, &["symbolic-ref", "--short", "-q", "HEAD"])?;
        let branch = String::from_utf8_lossy(&head.stdout).trim().to_owned();
        if !head.status.success() || branch != "main" {
            // The engine commits the issue folder only on `main`. Saying so
            // durably is what keeps the two commit points from being skipped
            // silently when the checkout moved after the start preflight.
            return Ok(CommitOutcome::NotOnMain { root, branch });
        }

        let relative = relative.to_string_lossy();
        let status = git(&root, &["status", "--porcelain", "--", relative.as_ref()])?;
        require_git(&status, "read the issue folder's status", &root)?;
        if String::from_utf8_lossy(&status.stdout).trim().is_empty() {
            // A retried obligation whose commit already landed is cleared, not
            // committed again: HEAD carries this subject and nothing under the
            // issue folder differs from it.
            let subject = git(&root, &["log", "-1", "--format=%s"])?;
            if subject.status.success()
                && String::from_utf8_lossy(&subject.stdout).trim() == message
            {
                return Ok(CommitOutcome::AlreadyLanded);
            }
            return Ok(CommitOutcome::NothingToCommit);
        }

        let added = git(&root, &["add", "-A", "--", relative.as_ref()])?;
        require_git(&added, "stage the issue folder", &root)?;
        let committed = git(
            &root,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--no-verify",
                "--quiet",
                "-m",
                message,
                "--",
                relative.as_ref(),
            ],
        )?;
        require_git(&committed, "commit the issue folder", &root)?;
        Ok(CommitOutcome::Committed)
    }

    /// Record and attempt one of the engine's two commit obligations.
    ///
    /// `run.md` carries the pending marker before the commit is attempted, and
    /// the marker is cleared with a second write only after the commit is
    /// recorded (ADR-0032). A failure leaves the marker in place for the next
    /// load or resume to retry.
    pub(crate) fn commit_obligation(&mut self, pending: PendingCommit) -> Result<()> {
        self.pending_commit = Some(pending);
        self.write_run()?;
        let message = pending.message(&self.issue_name());
        self.commit_issue(&message)?;
        self.pending_commit = None;
        self.write_run()?;
        // The commit carried the marker; the cleared record joins it so the
        // finished run leaves no uncommitted `run.md` behind. The subject and
        // the path-limited scope are unchanged.
        self.amend_issue_commit(&message)
    }

    /// Fold the cleared marker for `run.md` into the commit `message` just made.
    ///
    /// The first commit carries `pending_commit: …`; the second write clears
    /// it. Amending only `run.md` keeps the finished run's working tree clean
    /// without a second commit or a changed subject. If `HEAD` is not the
    /// expected commit (an off-`main` checkout, an outside issue folder, or a
    /// no-op commit) this does nothing.
    pub(crate) fn amend_issue_commit(&self, message: &str) -> Result<()> {
        let Some(repo) = self.repo.as_ref() else {
            return Ok(());
        };
        let root = repo
            .root
            .canonicalize()
            .unwrap_or_else(|_| repo.root.clone());
        let issue = self
            .issue
            .canonicalize()
            .unwrap_or_else(|_| self.issue.clone());
        let Ok(relative) = issue.strip_prefix(&root) else {
            return Ok(());
        };
        if relative.as_os_str().is_empty() {
            return Ok(());
        }
        let head = git(&root, &["symbolic-ref", "--short", "-q", "HEAD"])?;
        let branch = String::from_utf8_lossy(&head.stdout).trim().to_owned();
        if !head.status.success() || branch != "main" {
            return Ok(());
        }
        let subject = git(&root, &["log", "-1", "--format=%s"])?;
        if !subject.status.success() || String::from_utf8_lossy(&subject.stdout).trim() != message {
            return Ok(());
        }
        let record = format!("{}/run.md", relative.to_string_lossy());
        let status = git(&root, &["status", "--porcelain", "--", record.as_str()])?;
        require_git(&status, "read the issue folder's status", &root)?;
        if String::from_utf8_lossy(&status.stdout).trim().is_empty() {
            return Ok(());
        }
        let added = git(&root, &["add", "-A", "--", record.as_str()])?;
        require_git(&added, "stage the cleared record", &root)?;
        let amended = git(
            &root,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--amend",
                "--no-edit",
                "--no-verify",
                "--quiet",
                "--only",
                "--",
                record.as_str(),
            ],
        )?;
        require_git(
            &amended,
            "fold the cleared record into the issue commit",
            &root,
        )
    }

    /// Say, once, that the issue folder is outside the repository.
    ///
    /// Both sentences are the same fact seen from the two sides the reader has:
    /// the log line names the commit that did not happen, and the record note
    /// stays in `run.md` for the run's whole life.
    pub(crate) fn note_uncommitted_issue(&mut self, root: &Path) -> Result<()> {
        let note = format!(
            "the issue folder `{}` is outside the repository `{}`, so its record cannot be \
             committed to `main`",
            self.issue.display(),
            root.display()
        );
        if self.record.contains(&note) {
            return Ok(());
        }
        self.record.push(note);
        let line = format!(
            "not committing the issue folder: `{}` is outside the repository `{}`",
            self.issue.display(),
            root.display()
        );
        self.log_line(&line);
        // Write the note with the same call that records it: a run that stops
        // before its next step boundary must still leave the reason on disk.
        self.write_run()
    }

    /// Record a merge whose named step asked a person a question.
    ///
    /// ADR-0025: the merge cannot hold its turn open for a person, so it leaves
    /// a repair naming the open question and blocks the run (D3). The question
    /// file stays `open`; after the answer is written, the next merge turn runs
    /// the named step with the answer before attempting the merge again, and
    /// [`Runner::attempt_harness`] consumes the answer when it is there.
    pub(crate) fn note_merge_question(
        &mut self,
        merge: &Step,
        task: Option<&Task>,
        attempt: u32,
        asked_by: &str,
        question: &Path,
    ) -> Result<()> {
        let failure = Failure {
            outcome: FailureOutcome::Blocked,
            summary: format!(
                "the merge's `{asked_by}` step asked a question instead of finishing: {}",
                question.display()
            ),
            detail: Some(format!(
                "The question is open in `{}`. Answer it and resume the run: the next merge \
                 attempt starts `{asked_by}` again with the answer.",
                question.display()
            )),
        };
        let repair = self.write_repair(merge, task, attempt, &failure)?;
        self.note = Some(format!(
            "the merge's `{asked_by}` step asked a question: {}",
            question.display()
        ));
        let line = format!(
            "{} attempt {attempt}: `{asked_by}` is waiting on {} (repair {})",
            step_label(merge, task),
            question.display(),
            repair.display()
        );
        self.log_line(&line);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
