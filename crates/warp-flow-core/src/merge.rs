//! The merge queue: rebase a task branch onto `main`, re-run the gates on the
//! rebased result, then merge `--no-ff`. Conflicts are repaired on the task
//! branch, never on `main`, and never with a force-push.
//!
//! Step 2 is a **rebase**, not a merge (decision 9): a task branch holds only
//! the task's own commits, so rebasing keeps `main` linear and makes the gates
//! measure exactly the tree that will land. When the rebase conflicts it is
//! aborted and [`MergeOutcome::Conflicted`] names the unmerged files; the task
//! branch is where the repair happens, not `main`.
//!
//! Every failure path restores the checkout it touched: a failed rebase is
//! aborted, a failed merge is aborted, and nothing here runs `reset --hard` or
//! a force-push. After the gates it measures both checkouts again, and after
//! `git merge` it verifies the commit: a no-op merge (or a rebase that dropped
//! duplicate patches) is never reported as landed.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::artifact::{Task, TaskPr};
use crate::gate::{Gate, GateOutcome};
use crate::worktree::{Repo, TaskWorktree};
use crate::{Error, Result};

/// Upper bound for one git invocation. Rebase and merge are local, but a large
/// repository or a slow disk should fail as an error rather than hang a run.
const GIT_TIMEOUT: Duration = Duration::from_secs(300);

/// How often a running git process is checked for exit.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The most git output the engine retains for one invocation.
///
/// The merge queue reads status, refs and conflict lists, never a large blob;
/// this bound is far above any of those. A command that prints more is an
/// error instead of silently parsing a truncated answer.
const GIT_CAPTURE_LIMIT: usize = 8 * 1024 * 1024;

/// One task's merge, as the queue hands it over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    /// The repository whose `main` checkout receives the merge.
    pub repo: Repo,
    /// The task worktree holding the branch to merge.
    pub worktree: TaskWorktree,
    /// The branch the task is rebased onto and merged into, normally `main`.
    pub main: String,
    /// The gates to run in the task worktree after the rebase.
    ///
    /// A relative [`Gate::cwd`] is resolved against the worktree root, so a
    /// gate step written with `cwd = "."` measures the rebased task.
    pub gates: Vec<Gate>,
    /// Whether to push the main branch to its configured upstream afterwards.
    pub push: bool,
    /// The run's issue folder, when it is inside the repository. Its
    /// uncommitted record (spec, task files, `run.md`, repairs, sessions) is
    /// staged into the task's squash commit instead of being committed on its
    /// own before the merge, so one task lands as one commit on `main` (K01).
    pub ledger: Option<PathBuf>,
}

/// What the merge queue did, or the first reason it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The branch was rebased, passed its gates and landed on `main` as one
    /// squash commit.
    Merged {
        /// The squash commit, as `git rev-parse HEAD` reports it.
        commit: String,
    },
    /// The rebase or the merge conflicted; the operation was aborted and the
    /// named paths are the unmerged ones.
    Conflicted {
        /// The conflicting paths, relative to the checkout's root.
        files: Vec<String>,
    },
    /// `main` already carries this branch's work: the squash commit landed
    /// before the run recorded it, so the queue reconciles the record instead
    /// of landing the same branch twice.
    AlreadyMerged {
        /// The squash commit already on `main`.
        commit: String,
    },
    /// A gate failed after the rebase; `tail` is the gate's output tail (or
    /// why it timed out).
    GateFailed {
        /// The gate's name.
        gate: String,
        /// The failing gate's output tail.
        tail: String,
    },
    /// The main checkout has uncommitted changes outside the engine's own
    /// `.scratch/` area, so the queue refuses to start.
    DirtyMain {
        /// The dirty paths, relative to the checkout's root.
        paths: Vec<String>,
    },
    /// The task worktree has uncommitted or untracked files after the gates
    /// ran: the merge lands the branch ref, not the tree the gates measured,
    /// so the queue refuses to merge it.
    DirtyWorktree {
        /// The dirty paths, relative to the worktree's root.
        paths: Vec<String>,
    },
    /// The main checkout is not on `main` (a detached `HEAD` or another
    /// branch), so merging into it would move a branch the run did not mean
    /// to touch.
    NotOnMain {
        /// The branch checked out, or `None` for a detached `HEAD`.
        branch: Option<String>,
    },
    /// The task branch has no commits that `main` lacks, so the queue has
    /// nothing to merge.
    ///
    /// The runner reads this as a failed attempt, never as a landed task: a
    /// task that resolves on an empty branch closes a run on work that does not
    /// exist.
    NothingToDo,
}

/// Land one task branch on `main` as one commit, in the order decision 9
/// prescribes, with the task squashed (K01, S2).
///
/// 1. refuse a dirty main checkout;
/// 2. rebase the task branch onto `main` in its worktree;
/// 3. run every gate in the worktree, stopping at the first failure;
/// 4. `git merge --squash` the verified branch into `main` and commit the
///    result once, together with the run's uncommitted issue folder when
///    [`MergeRequest::ledger`] names one;
/// 5. push, only when `request.push` is set.
///
/// The squash commit is an ordinary commit whose subject stays
/// `flow: merge task NN (<branch>)` and whose body records the task branch and
/// the tip the gates measured (`Flow-Branch:`, `Flow-Tip:` trailers), which is
/// how a later attempt recognises a squash that landed before it was recorded.
/// The task branch itself is not moved and stays until cleanup (ADR-0021).
///
/// The main checkout must be on the `main` branch; a detached `HEAD` or another
/// branch is refused with [`MergeOutcome::NotOnMain`], because merging into the
/// wrong checkout would move a branch the run did not mean to touch.
///
/// # Errors
///
/// Returns [`Error::Run`] when git cannot be started or does not report what it
/// did, when the task branch cannot be rebased for a reason other than a
/// conflict, when the squash succeeded without creating the expected commit, or
/// when a requested push fails. A failed push happens after the local commit, so
/// the squash commit exists even though the outcome is an error.
pub fn merge(request: MergeRequest) -> Result<MergeOutcome> {
    let revision = revision_for(&request);
    merge_with_revision(request, revision)
}

/// Land one task branch on `main` as one commit, judging the gate proof cache
/// against `revision` (the flow revision the run was started on).
///
/// [`merge`] reads the revision from the issue folder's pinned flow (or the
/// repository's legacy flow when no ledger is named); the runner passes its
/// in-memory workflow revision here so a proof from another revision can never
/// skip the gates.
pub fn merge_with_revision(request: MergeRequest, revision: Option<u32>) -> Result<MergeOutcome> {
    let MergeRequest {
        repo,
        worktree,
        main,
        gates,
        push,
        ledger,
    } = request;
    let ledger = ledger.and_then(|issue| ledger_pathspec(&repo.root, &issue));

    // 1. A merge queue never merges on top of someone else's uncommitted work.
    let status = git(&repo.root, &["status", "--porcelain", "-z"])?;
    if !status.ok {
        return Err(git_failure(
            "read the main checkout's status",
            &repo.root,
            &status,
        ));
    }
    let dirty = dirty_outside_engine(&status.stdout);
    if !dirty.is_empty() {
        return Ok(MergeOutcome::DirtyMain { paths: dirty });
    }

    let checkout = checked_out_branch(&repo.root)?;
    if checkout.as_deref() != Some(main.as_str()) {
        return Ok(MergeOutcome::NotOnMain { branch: checkout });
    }

    // The branch tip before any rebase is what landed squash commits name in
    // their `Flow-Tip` trailer; capture it before the rebase moves the branch.
    let pre_rebase_tip = rev_parse(&repo.root, &worktree.branch, "the task branch tip")?;

    // There is nothing to rebase or merge when main already contains every
    // commit on the branch.
    if ahead_count(&repo.root, &main, &worktree.branch)? == 0 {
        if let Some(commit) = landed_merge(&repo.root, &worktree.branch, &main, &pre_rebase_tip)? {
            // The merge landed before the run recorded it. A requested push is
            // still owed: with a ledger the caller folds its record into the
            // commit before pushing, so the push stays with the caller.
            if push && ledger.is_none() {
                push_main(
                    &repo.root,
                    &format!(
                        "task branch `{}` was already merged as {commit}",
                        worktree.branch
                    ),
                )?;
            }
            return Ok(MergeOutcome::AlreadyMerged { commit });
        }
        return Ok(MergeOutcome::NothingToDo);
    }

    // The worktree must be standing on the branch this queue records, not
    // merely a folder whose rebased HEAD happens to belong to some other
    // branch: `git rebase` below moves whatever is checked out, while the
    // final `git merge` lands `worktree.branch`. If a session or gate switched
    // branches, merging now would silently land the old tip and drop the work
    // it just measured.
    require_worktree_branch(&worktree, "start the rebase")?;

    // 2. Bring main into the task branch, in the task worktree.
    let rebase = git(&worktree.path, &["rebase", &main])?;
    if !rebase.ok {
        let files = conflicted_files(&worktree.path);
        let aborted = git(&worktree.path, &["rebase", "--abort"])?;
        let files = files?;
        if files.is_empty() {
            return Err(git_failure(
                format!("rebase {} onto {main}", worktree.branch),
                &worktree.path,
                &rebase,
            ));
        }
        if !aborted.ok {
            return Err(Error::Run(format!(
                "rebasing {} onto {main} conflicted, and `git rebase --abort` failed: {}",
                worktree.branch,
                aborted.message()
            )));
        }
        return Ok(MergeOutcome::Conflicted { files });
    }

    // A rebase can drop commits whose patches are already on `main` (a
    // duplicate or cherry-picked patch). The branch is then level with `main`
    // and the merge would land nothing: resolving the task here would close the
    // run on work this merge did not land.
    if ahead_count(&repo.root, &main, &worktree.branch)? == 0 {
        // The rebase dropped every commit because its patch is already on
        // `main`. When this branch's squash commit is the one that put it
        // there, an earlier attempt landed it before the run recorded it.
        if let Some(commit) = landed_merge(&repo.root, &worktree.branch, &main, &pre_rebase_tip)? {
            if push && ledger.is_none() {
                push_main(
                    &repo.root,
                    &format!(
                        "task branch `{}` was already merged as {commit}",
                        worktree.branch
                    ),
                )?;
            }
            return Ok(MergeOutcome::AlreadyMerged { commit });
        }
        return Ok(MergeOutcome::NothingToDo);
    }

    // 3. The gates measure the rebased branch, not the one coding finished on.
    //    When the rebased tree is the tree the task's own gates already passed,
    //    their result holds for it and they are not run again (K14). The tree
    //    is compared, not the commit: a rebase that changed nothing about the
    //    content keeps the tree, and any content change gives a new one.
    let rebased_tree = tree_of(&worktree.path)?;
    let requested_gates = gates;
    let cached = read_gate_proof(&repo, worktree.task)
        .filter(|proof| proof_matches(proof, revision, &rebased_tree, &requested_gates));
    if let Some(proof) = cached.as_ref() {
        // The cache hit is recorded with its tree-hash proof (K14).
        record_gate_cache_hit(&repo, worktree.task, &proof.tree);
    }
    let gates = if cached.is_some() {
        Vec::new()
    } else {
        requested_gates.clone()
    };
    let ran_gates = cached.is_none();
    for gate in &gates {
        let gate = in_worktree(gate.clone(), &worktree.path);
        match gate.run()? {
            GateOutcome::Passed { .. } => {}
            GateOutcome::Failed { tail, .. } => {
                return Ok(MergeOutcome::GateFailed {
                    gate: gate.name,
                    tail,
                });
            }
            GateOutcome::TimedOut { took } => {
                return Ok(MergeOutcome::GateFailed {
                    gate: gate.name,
                    tail: format!("timed out after {took:?}"),
                });
            }
        }
    }

    if ran_gates && !requested_gates.is_empty() {
        // Remember the tree and the exact gate set that passed on it, so a
        // later merge attempt can skip them only when the same complete set
        // (same commands, same flow revision) measures that same tree.
        let passed_tree = tree_of(&worktree.path)?;
        write_gate_proof(
            &repo,
            worktree.task,
            revision,
            &passed_tree,
            &requested_gates,
        )?;
    }

    // A gate may act, and the checkout it ran in is what will be merged. Check
    // again after the gates so a gate that left another branch checked out is
    // reported instead of silently merging a branch the gates never measured.
    require_worktree_branch(&worktree, "merge the verified branch")?;

    // The gates measured the worktree's tree, but the merge lands the branch
    // ref. A gate that edited or added files without committing them must not
    // have that work silently dropped by a merge of the branch.
    let dirty_worktree = dirty_entries_in(&worktree.path, "read the task worktree's status")?;
    if !dirty_worktree.is_empty() {
        return Ok(MergeOutcome::DirtyWorktree {
            paths: dirty_worktree,
        });
    }

    // The main checkout is where the merge commit lands. A gate or another
    // process that switched it off `main` or dirtied it outside the engine's
    // own record must stop the merge before any commit is made.
    let checkout = checked_out_branch(&repo.root)?;
    if checkout.as_deref() != Some(main.as_str()) {
        return Ok(MergeOutcome::NotOnMain { branch: checkout });
    }
    let main_status = git(&repo.root, &["status", "--porcelain", "-z"])?;
    if !main_status.ok {
        return Err(git_failure(
            "read the main checkout's status",
            &repo.root,
            &main_status,
        ));
    }
    let main_dirty = dirty_outside_engine(&main_status.stdout);
    if !main_dirty.is_empty() {
        return Ok(MergeOutcome::DirtyMain { paths: main_dirty });
    }

    // The merge commit must name the branch tip the gates measured, on top of
    // the main the queue checked. Capture both before `git merge` moves refs.
    let main_before = rev_parse(&repo.root, &main, "the main branch")?;
    let branch_tip = rev_parse(&repo.root, &worktree.branch, "the task branch tip")?;

    // 4. Squash the verified branch into the main checkout: one task, one
    //    commit on `main` (K01). The branch ref itself is left alone.
    let message = format!(
        "flow: merge task {:02} ({})",
        worktree.task, worktree.branch
    );
    let squashed = git(&repo.root, &["merge", "--squash", "--", &worktree.branch])?;
    if !squashed.ok {
        let files = conflicted_files(&repo.root)?;
        // A squash writes no MERGE_HEAD, so `merge --abort` may refuse; a
        // reset to HEAD clears the index and the conflicted files instead.
        let aborted = git(&repo.root, &["merge", "--abort"])?;
        if !aborted.ok {
            let reset = git(&repo.root, &["reset", "--merge"])?;
            if !reset.ok {
                return Err(Error::Run(format!(
                    "squashing {} into {main} failed, and the main checkout could not be restored: {}",
                    worktree.branch,
                    reset.message()
                )));
            }
        }
        if files.is_empty() {
            return Err(git_failure(
                format!("squash {} into {main}", worktree.branch),
                &repo.root,
                &squashed,
            ));
        }
        return Ok(MergeOutcome::Conflicted { files });
    }

    // The run's record joins the task's commit instead of a `flow: record`
    // commit of its own.
    if let Some(ledger) = ledger.as_deref() {
        let added = git(&repo.root, &["add", "-A", "--", ledger])?;
        if !added.ok {
            return Err(git_failure("stage the issue folder", &repo.root, &added));
        }
    }

    let staged = git(&repo.root, &["diff", "--cached", "--quiet", "HEAD"])?;
    if staged.ok {
        // Nothing to land. When this branch's squash commit is already on
        // `main`, an earlier attempt landed it before the run recorded it, and
        // the record is reconciled instead of calling the branch empty.
        if let Some(commit) = landed_merge(&repo.root, &worktree.branch, &main, &pre_rebase_tip)? {
            if push && ledger.is_none() {
                push_main(
                    &repo.root,
                    &format!(
                        "task branch `{}` was already merged as {commit}",
                        worktree.branch
                    ),
                )?;
            }
            return Ok(MergeOutcome::AlreadyMerged { commit });
        }
        // Nothing to land: the branch's content is already on `main`.
        return Ok(MergeOutcome::NothingToDo);
    }

    let body = format!(
        "{message}\n\nSquashed task branch `{}` at {branch_tip}.\n\nFlow-Branch: {}\nFlow-Tip: {branch_tip}\n",
        worktree.branch, worktree.branch
    );
    let committed = git(
        &repo.root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "--quiet",
            "-m",
            &body,
        ],
    )?;
    if !committed.ok {
        // Leave `main` as the queue found it: drop the squashed changes and
        // the staged record, which stays uncommitted in the issue folder.
        let _ = git(&repo.root, &["reset", "--merge"]);
        return Err(git_failure(
            format!("commit the squash of {}", worktree.branch),
            &repo.root,
            &committed,
        ));
    }

    // Verify the commit the queue is about to record: a new commit whose only
    // parent is the `main` the queue checked.
    let head = git(&repo.root, &["rev-parse", "HEAD"])?;
    if !head.ok {
        return Err(git_failure("read the squash commit", &repo.root, &head));
    }
    let commit = head.stdout.trim();
    if commit.is_empty() {
        return Err(Error::Run(format!(
            "git reported a successful commit but no HEAD in {}",
            repo.root.display()
        )));
    }
    if commit == main_before {
        return Ok(MergeOutcome::NothingToDo);
    }
    let parents = git(&repo.root, &["rev-list", "--parents", "-n", "1", commit])?;
    if !parents.ok {
        return Err(git_failure(
            "read the squash commit's parent",
            &repo.root,
            &parents,
        ));
    }
    let mut fields = parents.stdout.split_whitespace();
    let _commit = fields.next();
    let first = fields.next();
    if first != Some(main_before.as_str()) || fields.next().is_some() {
        return Err(Error::Run(format!(
            "git commit in {} exited successfully but HEAD {commit} is not a new squash commit of `{}` ({branch_tip}) onto `{main}` ({main_before}); refusing to record it as merged",
            repo.root.display(),
            worktree.branch,
        )));
    }
    let commit = commit.to_owned();

    // 5. Local first; a push is the only network step and the only one that
    //    can run after the merge commit exists.
    // With a ledger the runner still amends this commit to fold in the
    // resolved task, so it pushes afterwards (`push_landed`), not here.
    if push && ledger.is_none() {
        push_main(&repo.root, &format!("merged {commit} locally"))?;
    }

    Ok(MergeOutcome::Merged { commit })
}

/// The branch checked out in `dir`, or `None` for a detached `HEAD`.
pub(crate) fn checked_out_branch(dir: &Path) -> Result<Option<String>> {
    let run = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"])?;
    let branch = run.stdout.trim();
    if run.ok && !branch.is_empty() {
        Ok(Some(branch.to_owned()))
    } else {
        Ok(None)
    }
}

/// How many commits `branch` has that `main` does not.
fn ahead_count(dir: &Path, main: &str, branch: &str) -> Result<u64> {
    let ahead = git(dir, &["rev-list", "--count", &format!("{main}..{branch}")])?;
    if !ahead.ok {
        return Err(git_failure(
            format!("count the commits only {branch} has"),
            dir,
            &ahead,
        ));
    }
    ahead.stdout.trim().parse::<u64>().map_err(|_| {
        Error::Run(format!(
            "git reported an unreadable commit count for {main}..{branch} in {}: `{}`",
            dir.display(),
            ahead.stdout.trim()
        ))
    })
}

/// The commit id `rev` resolves to.
pub(crate) fn rev_parse(dir: &Path, rev: &str, what: &str) -> Result<String> {
    let run = git(
        dir,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?;
    if !run.ok {
        return Err(git_failure(format!("read {what} `{rev}`"), dir, &run));
    }
    let id = run.stdout.trim();
    if id.is_empty() {
        return Err(Error::Run(format!(
            "git reported no commit for {what} `{rev}` in {}",
            dir.display()
        )));
    }
    Ok(id.to_owned())
}

/// Push `main` to its configured upstream, naming what the push followed.
pub(crate) fn push_main(root: &Path, context: &str) -> Result<()> {
    let pushed = git(root, &["push"])?;
    if !pushed.ok {
        return Err(Error::Run(format!(
            "{context}, but `git push` failed: {}",
            pushed.message()
        )));
    }
    Ok(())
}

/// The dirty paths in `dir` — tracked, untracked and renamed, but not ignored —
/// as `git status --porcelain -z` reports them.
fn dirty_entries_in(dir: &Path, action: &str) -> Result<Vec<String>> {
    let status = git(dir, &["status", "--porcelain", "-z"])?;
    if !status.ok {
        return Err(git_failure(action, dir, &status));
    }
    Ok(crate::prepare::dirty_entries(&status.stdout)
        .into_iter()
        .map(|path| path.display().to_string())
        .collect())
}

/// Refuse a task worktree whose checkout is not on the recorded branch.
///
/// `git rebase` and the gates operate on the worktree's checked-out HEAD; the
/// merge lands [`TaskWorktree::branch`]. Those are the same branch only while
/// the worktree stands on it, so both moments are checked.
fn require_worktree_branch(worktree: &TaskWorktree, action: &str) -> Result<()> {
    let run = git(&worktree.path, &["symbolic-ref", "--short", "-q", "HEAD"])?;
    let current = run.stdout.trim();
    if run.ok && current == worktree.branch {
        return Ok(());
    }
    let actual = if current.is_empty() {
        "a detached HEAD".to_owned()
    } else {
        format!("`{current}`")
    };
    Err(Error::Run(format!(
        "the task worktree {} is on {actual}, not its recorded branch `{}`; \
         refusing to {action}",
        worktree.path.display(),
        worktree.branch,
    )))
}

/// Put a gate inside the worktree, resolving a relative working directory
/// against the worktree root.
fn in_worktree(mut gate: Gate, worktree: &Path) -> Gate {
    if gate.cwd.is_relative() {
        gate.cwd = worktree.join(&gate.cwd);
    }
    gate
}

/// The dirty paths that are not the engine's own record under `.scratch/`.
///
/// The engine writes `run.md`, questions and repairs throughout a run, and
/// commits that folder at its own points; a merge that refused those writes
/// would refuse the record it is about to extend. Everything outside the
/// engine's area still holds the queue to the dirty-tree rule.
fn dirty_outside_engine(status: &str) -> Vec<String> {
    crate::prepare::dirty_entries(status)
        .into_iter()
        .filter(|path| !crate::prepare::is_engine_path(path))
        .map(|path| path.display().to_string())
        .collect()
}

/// The merge commit on `main` that landed exactly the branch tip `tip`, if one
/// exists.
///
/// A squash commit is matched by both trailers: `Flow-Branch` names the branch
/// and `Flow-Tip` names the branch tip that was squashed. Branch names are
/// reusable (cleanup deletes the branch; a later issue can recreate the same
/// name at a new tip), so a matching branch name alone would call an empty
/// recreated branch already merged. Legacy `--no-ff` merge commits are matched
/// by their second parent being the tip.
fn landed_merge(dir: &Path, branch: &str, main: &str, tip: &str) -> Result<Option<String>> {
    if tip.is_empty() {
        return Ok(None);
    }
    // Squash commits (K01) name the branch and the tip they landed in trailers.
    let squashed = git(
        dir,
        &[
            "log",
            "--format=%H%x09%(trailers:key=Flow-Branch,valueonly,separator=%x2C)%x09%(trailers:key=Flow-Tip,valueonly,separator=%x2C)",
            main,
        ],
    )?;
    if !squashed.ok {
        return Err(git_failure(
            format!("list the squash commits on `{main}`"),
            dir,
            &squashed,
        ));
    }
    for line in squashed.stdout.lines() {
        let mut fields = line.split('\t');
        let (Some(commit), Some(branches), Some(tips)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let branch_matches = branches.split(',').any(|name| name.trim() == branch);
        let tip_matches = tips.split(',').any(|candidate| candidate.trim() == tip);
        if branch_matches && tip_matches {
            return Ok(Some(commit.to_owned()));
        }
    }
    // Merge commits of runs from before the squash.
    let merges = git(dir, &["rev-list", "--merges", "--parents", main])?;
    if !merges.ok {
        return Err(git_failure(
            format!("list the merges on `{main}`"),
            dir,
            &merges,
        ));
    }
    for line in merges.stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(commit) = parts.next() else {
            continue;
        };
        // The first parent is the mainline; the branch is the second (or a
        // later parent of an octopus, which this engine never makes).
        let _mainline = parts.next();
        if parts.any(|parent| parent == tip) {
            return Ok(Some(commit.to_owned()));
        }
    }
    Ok(None)
}

/// The verdict of checking a task's recorded merge against the repository and
/// the run record (ADR-0031).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeVerification {
    /// The task is resolved, the run record has its merge row, and the recorded
    /// merge commit exists on the base with the matching branch trailer.
    Verified {
        /// The verified merge commit's full id.
        commit: String,
    },
    /// The task does not count as settled; the reason names what failed.
    Unverified {
        /// Why the merge does not verify, for a repair naming the task.
        reason: String,
    },
}

impl MergeVerification {
    /// Whether the recorded merge verified.
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified { .. })
    }

    /// The reason a merge is unverified, if it is.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Verified { .. } => None,
            Self::Unverified { reason } => Some(reason),
        }
    }
}

/// Verify one task's recorded merge against the repository and the record.
///
/// Local mode is the only merge mode this build implements. A task counts as
/// settled only when:
///
/// - its `**Status:**` is `resolved`;
/// - `run.md`'s replay records a successful merge row for it
///   (`merge_row_recorded`), so a forged row alone or a bare `resolved` line
///   never completes a step;
/// - its `**Merged:**` names a commit that exists in `repo` and is an ancestor
///   of `base` (normally `main`);
/// - that commit's message carries `Flow-Branch: <recorded **Branch:**>`, as
///   the engine's own squash commit writes it.
///
/// `repo = None` is the conservative no-repository mode used by pure graph
/// unit tests: nothing in git can be checked, so no task is settled. A task
/// marked resolved without a verified merge therefore leaves its lane
/// outstanding instead of silently completing it.
///
/// This is the single extension point for PR merge mode (ADR-0035): a PR mode
/// accepts the recorded PR merge commit when it is an ancestor of `base` and
/// is backed by the task's recorded PR number and head, instead of requiring
/// the local `Flow-Branch` trailer.
pub fn verify_task_merge(
    repo: Option<&Repo>,
    base: &str,
    task: &Task,
    merge_row_recorded: bool,
) -> MergeVerification {
    let unverified = |reason: String| MergeVerification::Unverified { reason };
    if !task.status.is_resolved() {
        return unverified(format!(
            "task {:02} is not resolved (`{}`)",
            task.number, task.status
        ));
    }
    if !merge_row_recorded {
        return unverified(format!(
            "run.md records no successful merge row for task {:02}",
            task.number
        ));
    }
    let Some(merged) = task
        .merged
        .as_deref()
        .map(str::trim)
        .filter(|sha| !sha.is_empty())
    else {
        return unverified(format!(
            "task {:02} records no `**Merged:**` commit",
            task.number
        ));
    };
    // A PR-mode merge (ADR-0035) verifies through the task's recorded PR
    // number, URL and head and its merge commit on the base, instead of the
    // local squash commit's `Flow-Branch` trailer. The local path below is
    // unchanged.
    if let Some(pr) = &task.pr {
        let Some(repo) = repo else {
            return unverified(format!(
                "no repository is available to verify task {:02}'s PR #{} merge commit {merged}",
                task.number, pr.number
            ));
        };
        return match check_pr_merge(&repo.root, base, pr, merged, None) {
            Ok(commit) => MergeVerification::Verified { commit },
            Err(reason) => unverified(format!("task {:02}: {reason}", task.number)),
        };
    }
    let Some(branch) = task
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    else {
        return unverified(format!(
            "task {:02} records no `**Branch:**` for its merged commit",
            task.number
        ));
    };
    let Some(repo) = repo else {
        return unverified(format!(
            "no repository is available to verify task {:02}'s merge commit {merged}",
            task.number
        ));
    };

    let resolved = match git(
        &repo.root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{merged}^{{commit}}"),
        ],
    ) {
        Ok(run) if run.ok && !run.stdout.trim().is_empty() => run.stdout.trim().to_owned(),
        Ok(run) => {
            return unverified(format!(
                "task {:02}'s `**Merged:**` commit {merged} does not exist in {}: {}",
                task.number,
                repo.root.display(),
                run.message()
            ));
        }
        Err(error) => {
            return unverified(format!(
                "git could not check task {:02}'s `**Merged:**` commit {merged}: {error}",
                task.number
            ));
        }
    };

    match git(
        &repo.root,
        &["merge-base", "--is-ancestor", &resolved, base],
    ) {
        Ok(run) if run.ok => {}
        Ok(run) => {
            return unverified(format!(
                "task {:02}'s merge commit {resolved} is not an ancestor of `{base}`: {}",
                task.number,
                run.message()
            ));
        }
        Err(error) => {
            return unverified(format!(
                "git could not check whether task {:02}'s merge commit {resolved} is on \
                 `{base}`: {error}",
                task.number
            ));
        }
    }

    let trailers = match git(
        &repo.root,
        &[
            "log",
            "-1",
            "--format=%(trailers:key=Flow-Branch,valueonly,separator=%x2C)",
            &resolved,
        ],
    ) {
        Ok(run) if run.ok => run.stdout,
        Ok(run) => {
            return unverified(format!(
                "git could not read the `Flow-Branch` trailer of task {:02}'s merge commit \
                 {resolved}: {}",
                task.number,
                run.message()
            ));
        }
        Err(error) => {
            return unverified(format!(
                "git could not read the `Flow-Branch` trailer of task {:02}'s merge commit \
                 {resolved}: {error}",
                task.number
            ));
        }
    };
    let branch_matches = trailers
        .split(',')
        .map(str::trim)
        .any(|name| name == branch);
    if !branch_matches {
        return unverified(format!(
            "task {:02}'s merge commit {resolved} does not carry `Flow-Branch: {branch}`",
            task.number
        ));
    }

    MergeVerification::Verified { commit: resolved }
}

/// Verify a recorded PR-mode merge against the repository (ADR-0035).
///
/// A PR merge is accepted when (ADR-0031, ADR-0035):
///
/// - the task records a PR number, a URL naming that number, and a head commit
///   that exists in the repository;
/// - the merge commit exists in `root` and is an ancestor of `base` (`main`);
/// - with a reported head (`gh pr view`'s `headRefOid` at an explicit resume),
///   it matches the recorded head.
///
/// `reported_head` is `None` for the passive record verification, which has no
/// network: it checks the recorded PR facts and the commit ancestry in git and
/// leaves the live head match to the merge dispatch's `gh pr view`.
pub(crate) fn check_pr_merge(
    root: &Path,
    base: &str,
    pr: &TaskPr,
    merge_commit: &str,
    reported_head: Option<&str>,
) -> std::result::Result<String, String> {
    if pr.number == 0 {
        return Err("records PR number 0".to_owned());
    }
    if !pr.url_matches_number() {
        return Err(format!(
            "PR #{}'s URL `{}` does not name pull/{}",
            pr.number, pr.url, pr.number
        ));
    }
    let Some(head) = pr
        .head
        .as_deref()
        .map(str::trim)
        .filter(|head| !head.is_empty())
    else {
        return Err(format!("PR #{} records no head commit", pr.number));
    };
    if let Some(reported) = reported_head
        .map(str::trim)
        .filter(|reported| !reported.is_empty())
        && !reported.eq_ignore_ascii_case(head)
    {
        return Err(format!(
            "PR #{} reports head {reported}, but the task recorded head {head}",
            pr.number
        ));
    }
    let merged = match git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{}^{{commit}}", merge_commit.trim()),
        ],
    ) {
        Ok(run) if run.ok && !run.stdout.trim().is_empty() => run.stdout.trim().to_owned(),
        Ok(run) => {
            return Err(format!(
                "PR #{}'s merge commit {merge_commit} does not exist in {}: {}",
                pr.number,
                root.display(),
                run.message()
            ));
        }
        Err(error) => {
            return Err(format!(
                "git could not check PR #{}'s merge commit {merge_commit}: {error}",
                pr.number
            ));
        }
    };
    match git(root, &["merge-base", "--is-ancestor", &merged, base]) {
        Ok(run) if run.ok => {}
        Ok(run) => {
            return Err(format!(
                "PR #{}'s merge commit {merged} is not an ancestor of `{base}`: {}",
                pr.number,
                run.message()
            ));
        }
        Err(error) => {
            return Err(format!(
                "git could not check whether PR #{}'s merge commit {merged} is on `{base}`: \
                 {error}",
                pr.number
            ));
        }
    }
    match git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{head}^{{commit}}"),
        ],
    ) {
        Ok(run) if run.ok && !run.stdout.trim().is_empty() => {}
        Ok(run) => {
            return Err(format!(
                "PR #{}'s recorded head {head} does not exist in {}: {}",
                pr.number,
                root.display(),
                run.message()
            ));
        }
        Err(error) => {
            return Err(format!(
                "git could not check PR #{}'s recorded head {head}: {error}",
                pr.number
            ));
        }
    }
    Ok(merged)
}

/// Whether the checkout has a rebase in progress under its git directory.
pub(crate) fn rebase_in_progress(dir: &Path) -> bool {
    for name in ["rebase-merge", "rebase-apply"] {
        let Ok(run) = git(dir, &["rev-parse", "--git-path", name]) else {
            return false;
        };
        if !run.ok {
            continue;
        }
        let path = PathBuf::from(run.stdout.trim());
        let path = if path.is_absolute() {
            path
        } else {
            dir.join(path)
        };
        if path.exists() {
            return true;
        }
    }
    false
}

/// Abort a rebase the conflict step left behind, best-effort.
///
/// A resolver that fails mid-rebase must not leave the next merge attempt
/// measuring a checkout with unmerged paths; the skill tells the session to
/// abort, but the engine cannot depend on a session finishing its cleanup.
pub(crate) fn abort_rebase(dir: &Path) {
    if !rebase_in_progress(dir) {
        return;
    }
    let _ = git(dir, &["rebase", "--abort"]);
}

/// The paths git reports as unmerged, sorted and without duplicates.
fn conflicted_files(dir: &Path) -> Result<Vec<String>> {
    let run = git(dir, &["diff", "--name-only", "--diff-filter=U"])?;
    if !run.ok {
        return Err(git_failure("list the conflicted files", dir, &run));
    }
    let mut files: Vec<String> = run
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// One finished `git -C <dir> …` invocation.
pub(crate) struct GitRun {
    /// Whether git exited zero.
    pub(crate) ok: bool,
    /// git's standard output.
    pub(crate) stdout: String,
    /// git's standard error.
    pub(crate) stderr: String,
    /// Whether the timeout killed it.
    pub(crate) timed_out: bool,
}

impl GitRun {
    /// The line worth showing a user: git's own actionable stderr line, or the
    /// last thing it said when none of them looks like an error.
    pub(crate) fn message(&self) -> String {
        if self.timed_out {
            return "git timed out".to_owned();
        }
        let lines: Vec<&str> = self
            .stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        lines
            .iter()
            .find(|line| {
                line.starts_with("fatal:")
                    || line.starts_with("error:")
                    || line.starts_with("could not")
            })
            .or_else(|| lines.last())
            .map(|line| (*line).to_owned())
            .unwrap_or_else(|| "git failed".to_owned())
    }
}

/// Run `git -C <dir> <args>` without a terminal prompt, with a timeout.
///
/// The command runs in its own process group through [`crate::process::run`],
/// so a hook, credential helper, ssh or fsmonitor child that would otherwise
/// hold stdout/stderr open past the timeout is terminated with the group and
/// cannot keep the wait open.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<GitRun> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    crate::process::hide_console(&mut command);
    let mut options = crate::process::Options::new(
        GIT_TIMEOUT,
        crate::process::Capture::Separate {
            limit: GIT_CAPTURE_LIMIT,
        },
    );
    options.poll_interval = POLL_INTERVAL;
    let captured = crate::process::run(command, options).map_err(|failure| {
        Error::Run(format!("could not run git in {}: {failure}", dir.display()))
    })?;
    if captured.truncated {
        return Err(Error::Run(format!(
            "git output in {} exceeded the {GIT_CAPTURE_LIMIT}-byte capture bound",
            dir.display()
        )));
    }
    Ok(GitRun {
        ok: captured.status.is_some_and(|status| status.success()),
        stdout: String::from_utf8_lossy(&captured.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        timed_out: captured.timed_out,
    })
}

/// A failed git invocation as the engine's own error.
fn git_failure(action: impl fmt::Display, dir: &Path, run: &GitRun) -> Error {
    Error::Run(format!(
        "git could not {action} in {}: {}",
        dir.display(),
        run.message()
    ))
}

/// The issue folder as a pathspec relative to the repository root, or `None`
/// when it lies outside the repository (then it cannot be committed from here).
fn ledger_pathspec(root: &Path, issue: &Path) -> Option<String> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let issue = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
    let relative = issue.strip_prefix(&root).ok()?;
    if relative.as_os_str().is_empty() {
        return None;
    }
    Some(relative.to_string_lossy().into_owned())
}

/// The tree of `HEAD` in `dir`, as `git rev-parse HEAD^{tree}` reports it.
pub(crate) fn tree_of(dir: &Path) -> Result<String> {
    let run = git(dir, &["rev-parse", "--verify", "HEAD^{tree}"])?;
    if !run.ok {
        return Err(git_failure("read the tree of HEAD", dir, &run));
    }
    Ok(run.stdout.trim().to_owned())
}

/// Where the gate cache keeps task `task`'s gate proof (K14).
fn gate_tree_path(repo: &Repo, task: u32) -> Option<PathBuf> {
    let run = git(&repo.root, &["rev-parse", "--git-common-dir"]).ok()?;
    if !run.ok {
        return None;
    }
    let dir = PathBuf::from(run.stdout.trim());
    let dir = if dir.is_absolute() {
        dir
    } else {
        repo.root.join(dir)
    };
    Some(
        dir.join("warp-flow-cache")
            .join("gate-tree")
            .join(format!("task-{task:02}")),
    )
}

/// One gate's identity in a proof: its step id and a digest of the command,
/// working directory, timeout and environment that actually measured the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedGate {
    step: String,
    digest: String,
}

/// The proof a per-task gate set passed on one tree, for one flow revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GateProof {
    revision: Option<u32>,
    tree: String,
    gates: Vec<CachedGate>,
}

/// The stable identity digest of one gate. Every field that changes what the
/// gate measures belongs in it: a changed command or environment is a changed
/// gate, so an old proof must not vouch for it.
fn gate_digest(gate: &Gate) -> String {
    let mut hash = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    mix(gate.command.as_bytes());
    mix(&[0]);
    mix(gate.cwd.to_string_lossy().as_bytes());
    mix(&[0]);
    mix(gate.timeout.as_secs().to_string().as_bytes());
    mix(b".");
    mix(gate.timeout.subsec_nanos().to_string().as_bytes());
    for (key, value) in &gate.env {
        mix(&[0]);
        mix(key.as_bytes());
        mix(b"=");
        mix(value.as_bytes());
    }
    format!("{hash:016x}")
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The gate set's identity, sorted by step id so declaration order does not
/// change what "the same gate set" means.
fn gate_identities(gates: &[Gate]) -> Vec<CachedGate> {
    let mut identities: Vec<CachedGate> = gates
        .iter()
        .map(|gate| CachedGate {
            step: gate.name.clone(),
            digest: gate_digest(gate),
        })
        .collect();
    identities.sort_by(|left, right| {
        left.step
            .cmp(&right.step)
            .then_with(|| left.digest.cmp(&right.digest))
    });
    identities
}

/// Whether `proof` vouches for exactly these gates on this tree and revision.
fn proof_matches(proof: &GateProof, revision: Option<u32>, tree: &str, gates: &[Gate]) -> bool {
    proof.revision == revision && proof.tree == tree && proof.gates == gate_identities(gates)
}

/// Remember that `gate` passed on `tree` for task `task`, keyed by the flow
/// `revision`. A proof for another revision or tree is replaced rather than
/// extended, because its old gate set did not measure this one.
pub(crate) fn record_gate_passed(
    repo: &Repo,
    task: u32,
    tree: &str,
    revision: u32,
    gate: &Gate,
) -> Result<()> {
    let mut proof = read_gate_proof(repo, task)
        .filter(|proof| proof.revision == Some(revision) && proof.tree == tree)
        .unwrap_or(GateProof {
            revision: Some(revision),
            tree: tree.to_owned(),
            gates: Vec::new(),
        });
    let identity = CachedGate {
        step: gate.name.clone(),
        digest: gate_digest(gate),
    };
    proof
        .gates
        .retain(|existing| existing.step != identity.step);
    proof.gates.push(identity);
    proof.gates.sort_by(|left, right| {
        left.step
            .cmp(&right.step)
            .then_with(|| left.digest.cmp(&right.digest))
    });
    write_proof(repo, task, &proof)
}

/// Record a complete gate-set proof for task `task` on `tree`, publicly so
/// probes can seed the cache the queue reads.
pub fn write_gate_proof(
    repo: &Repo,
    task: u32,
    revision: Option<u32>,
    tree: &str,
    gates: &[Gate],
) -> Result<()> {
    let proof = GateProof {
        revision,
        tree: tree.to_owned(),
        gates: gate_identities(gates),
    };
    write_proof(repo, task, &proof)
}

fn write_proof(repo: &Repo, task: u32, proof: &GateProof) -> Result<()> {
    let Some(path) = gate_tree_path(repo, task) else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Run(format!("could not create {}: {error}", parent.display()))
        })?;
    }
    let text = serde_json::to_string_pretty(proof)
        .map_err(|error| Error::Run(format!("could not encode the gate proof: {error}")))?;
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|error| Error::Run(format!("could not write {}: {error}", path.display())))
}

/// Record a gate-cache hit for task `task` with the tree hash that proved it.
fn record_gate_cache_hit(repo: &Repo, task: u32, tree: &str) {
    let Some(path) = gate_tree_path(repo, task) else {
        return;
    };
    let proof = path.with_file_name(format!("task-{task:02}.hit"));
    let _ = std::fs::write(
        proof,
        format!(
            "gate cache hit: rebased tree {tree} equals the tree task {task:02}'s complete gate set passed on; per-task gates skipped\n"
        ),
    );
}

/// Forget task `task`'s cached gate proof, after one of its gates failed.
pub(crate) fn clear_gate_tree(repo: &Repo, task: u32) {
    if let Some(path) = gate_tree_path(repo, task) {
        let _ = std::fs::remove_file(path);
    }
}

/// Forget every task's gate proof, at the run's cleanup.
pub(crate) fn clear_gate_cache(repo: &Repo) {
    let Ok(run) = git(&repo.root, &["rev-parse", "--git-common-dir"]) else {
        return;
    };
    if !run.ok {
        return;
    }
    let dir = PathBuf::from(run.stdout.trim());
    let dir = if dir.is_absolute() {
        dir
    } else {
        repo.root.join(dir)
    };
    let _ = std::fs::remove_dir_all(dir.join("warp-flow-cache").join("gate-tree"));
}

/// The gate proof recorded for task `task`, if it parses. A record written by
/// an older engine (a bare tree hash) has no gate identity and is ignored.
fn read_gate_proof(repo: &Repo, task: u32) -> Option<GateProof> {
    let path = gate_tree_path(repo, task)?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<GateProof>(&text).ok()
}

/// The flow revision a merge request's ledger names, if it can be read.
fn revision_for(request: &MergeRequest) -> Option<u32> {
    let path = match &request.ledger {
        Some(issue) => crate::layout::pinned_workflow(issue),
        None => crate::layout::workflow_file(&request.repo.root),
    };
    crate::graph::Workflow::read(&path)
        .ok()
        .map(|workflow| workflow.revision)
}

/// The commit `HEAD` names in `dir`.
pub(crate) fn head_commit(dir: &Path) -> Result<String> {
    rev_parse(dir, "HEAD", "the main tip")
}

/// Whether `commit`'s tree already carries task `task`'s file marked resolved.
/// Used by the pending-push recovery to tell a folded squash from one that
/// still needs the record folded in.
pub(crate) fn commit_has_resolved_task(
    root: &Path,
    commit: &str,
    task: &crate::Task,
    issue: &Path,
) -> bool {
    let Some(relative) = ledger_pathspec(root, issue) else {
        return false;
    };
    let Some(relative_task) = task
        .path
        .strip_prefix(issue)
        .ok()
        .and_then(|path| path.to_str())
        .map(|path| format!("{relative}/{}", path.replace('\\', "/")))
    else {
        return false;
    };
    let Ok(run) = git(root, &["show", &format!("{commit}:{relative_task}")]) else {
        return false;
    };
    run.ok
        && run
            .stdout
            .lines()
            .any(|line| line.trim() == "**Status:** resolved")
}

/// Fold the run's record written after the squash (the resolved task, the
/// `merged` row) into that squash commit, so the task stays one commit on
/// `main` (K01). Only `commit` is amended, and only while it is still `main`'s
/// tip and carries this task's `Flow-Branch` trailer; only the issue folder is
/// added. Returns the commit id afterwards (unchanged when nothing was folded).
pub fn fold_ledger_into(repo: &Repo, commit: &str, task: u32, issue: &Path) -> Result<String> {
    let Some(ledger) = ledger_pathspec(&repo.root, issue) else {
        return Ok(commit.to_owned());
    };
    let head = rev_parse(&repo.root, "HEAD", "the main tip")?;
    if head != commit {
        return Ok(commit.to_owned());
    }
    let branch = git(
        &repo.root,
        &[
            "log",
            "-1",
            "--format=%(trailers:key=Flow-Branch,valueonly)",
            commit,
        ],
    )?;
    let prefix = format!("agent/{task:02}-");
    if !branch.stdout.trim().starts_with(&prefix) {
        return Ok(commit.to_owned());
    }
    let status = git(&repo.root, &["status", "--porcelain", "--", &ledger])?;
    if status.stdout.trim().is_empty() {
        return Ok(commit.to_owned());
    }
    let added = git(&repo.root, &["add", "-A", "--", &ledger])?;
    if !added.ok {
        return Err(git_failure("stage the issue folder", &repo.root, &added));
    }
    // Re-verify the tip after staging: an external commit that landed between
    // the first check and the amend must not be amended over.
    if rev_parse(&repo.root, "HEAD", "the main tip")? != commit {
        let _ = git(&repo.root, &["reset", "--quiet", "--", &ledger]);
        return Ok(commit.to_owned());
    }
    // Path-limited amend: only the issue folder's staged record joins the
    // squash commit, never some other index change staged beside it.
    let amended = git(
        &repo.root,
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
            &ledger,
        ],
    )?;
    if !amended.ok {
        return Err(git_failure(
            "fold the issue folder into the squash commit",
            &repo.root,
            &amended,
        ));
    }
    rev_parse(&repo.root, "HEAD", "the amended squash commit")
}

#[cfg(test)]
mod tests {
    use super::dirty_outside_engine;

    #[test]
    fn a_rename_into_the_engine_area_still_reports_its_source() {
        // Git's NUL format puts the destination first and the source second.
        // A tracked file moved into `.scratch/` deleted a path outside the
        // engine's area, so the merge queue must see that source as dirty.
        let status = "R  .scratch/demo/moved.md\0outside.txt\0";
        assert_eq!(dirty_outside_engine(status), vec!["outside.txt".to_owned()]);
    }

    #[test]
    fn a_copy_into_the_engine_area_leaves_its_source_clean() {
        // A copy leaves the source intact; only the destination is new
        // (and it lives in the engine's own area).
        let status = "C  .scratch/demo/copied.md\0outside.txt\0";
        assert!(dirty_outside_engine(status).is_empty());
    }
}
