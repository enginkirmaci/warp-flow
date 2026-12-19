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
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::gate::{Gate, GateOutcome};
use crate::worktree::{Repo, TaskWorktree};
use crate::{Error, Result};

/// Upper bound for one git invocation. Rebase and merge are local, but a large
/// repository or a slow disk should fail as an error rather than hang a run.
const GIT_TIMEOUT: Duration = Duration::from_secs(300);

/// How often a running git process is checked for exit.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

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
}

/// What the merge queue did, or the first reason it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The branch was rebased, passed its gates and merged into `main`.
    Merged {
        /// The merge commit, as `git rev-parse HEAD` reports it.
        commit: String,
    },
    /// The rebase or the merge conflicted; the operation was aborted and the
    /// named paths are the unmerged ones.
    Conflicted {
        /// The conflicting paths, relative to the checkout's root.
        files: Vec<String>,
    },
    /// `main` already carries the merge of this branch: the merge landed
    /// before the run recorded it, so the queue reconciles the record instead
    /// of merging the same branch twice.
    AlreadyMerged {
        /// The merge commit already on `main`.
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

/// Merge one task branch into `main`, in the order decision 9 prescribes.
///
/// 1. refuse a dirty main checkout;
/// 2. rebase the task branch onto `main` in its worktree;
/// 3. run every gate in the worktree, stopping at the first failure;
/// 4. merge `--no-ff` into `main` in the main checkout;
/// 5. push, only when `request.push` is set.
///
/// The main checkout must be on the `main` branch; a detached `HEAD` or another
/// branch is refused with [`MergeOutcome::NotOnMain`], because merging into the
/// wrong checkout would move a branch the run did not mean to touch.
///
/// # Errors
///
/// Returns [`Error::Run`] when git cannot be started or does not report what it
/// did, when the task branch cannot be rebased for a reason other than a
/// conflict, when a merge succeeded without creating the expected commit, or
/// when a requested push fails. A failed push happens after the local merge, so
/// the merge commit exists even though the outcome is an error.
pub fn merge(request: MergeRequest) -> Result<MergeOutcome> {
    let MergeRequest {
        repo,
        worktree,
        main,
        gates,
        push,
    } = request;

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

    // There is nothing to rebase or merge when main already contains every
    // commit on the branch.
    if ahead_count(&repo.root, &main, &worktree.branch)? == 0 {
        if let Some(commit) = landed_merge(&repo.root, &worktree.branch, &main)? {
            // The merge landed before the run recorded it. A requested push is
            // still owed: the fresh path would push after the merge commit, so
            // reconciliation attempts it too and reports a failure the same way.
            if push {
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
        return Ok(MergeOutcome::NothingToDo);
    }

    // 3. The gates measure the rebased branch, not the one coding finished on.
    for gate in gates {
        let gate = in_worktree(gate, &worktree.path);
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

    // 4. Merge the verified branch into the main checkout, without a
    //    fast-forward so the task keeps its own merge point.
    let message = format!(
        "flow: merge task {:02} ({})",
        worktree.task, worktree.branch
    );
    let merged = git(
        &repo.root,
        &["merge", "--no-ff", "-m", &message, "--", &worktree.branch],
    )?;
    if !merged.ok {
        let files = conflicted_files(&repo.root);
        let aborted = git(&repo.root, &["merge", "--abort"])?;
        let files = files?;
        if files.is_empty() {
            return Err(git_failure(
                format!("merge {} into {main}", worktree.branch),
                &repo.root,
                &merged,
            ));
        }
        if !aborted.ok {
            return Err(Error::Run(format!(
                "merging {} into {main} conflicted, and `git merge --abort` failed: {}",
                worktree.branch,
                aborted.message()
            )));
        }
        return Ok(MergeOutcome::Conflicted { files });
    }

    // `git merge` exits zero for "Already up to date" too, so a successful exit
    // is not proof that a merge commit exists. Verify the commit the queue is
    // about to record: a new commit whose first parent is the pre-merge `main`
    // and whose second parent is the branch tip the gates measured.
    let head = git(&repo.root, &["rev-parse", "HEAD"])?;
    if !head.ok {
        return Err(git_failure("read the merge commit", &repo.root, &head));
    }
    let commit = head.stdout.trim();
    if commit.is_empty() {
        return Err(Error::Run(format!(
            "git reported a successful merge but no HEAD in {}",
            repo.root.display()
        )));
    }
    if commit == main_before {
        return Ok(MergeOutcome::NothingToDo);
    }
    let parents = git(&repo.root, &["rev-list", "--parents", "-n", "1", commit])?;
    if !parents.ok {
        return Err(git_failure(
            "read the merge commit's parents",
            &repo.root,
            &parents,
        ));
    }
    let mut fields = parents.stdout.split_whitespace();
    let _commit = fields.next();
    let first = fields.next();
    let second = fields.next();
    if first != Some(main_before.as_str()) || second != Some(branch_tip.as_str()) {
        return Err(Error::Run(format!(
            "git merge in {} exited successfully but HEAD {commit} is not a new merge commit of \
             `{}` ({branch_tip}) onto `{main}` ({main_before}); refusing to record it as merged",
            repo.root.display(),
            worktree.branch,
        )));
    }
    let commit = commit.to_owned();

    // 5. Local first; a push is the only network step and the only one that
    //    can run after the merge commit exists.
    if push {
        push_main(&repo.root, &format!("merged {commit} locally"))?;
    }

    Ok(MergeOutcome::Merged { commit })
}

/// The branch checked out in `dir`, or `None` for a detached `HEAD`.
fn checked_out_branch(dir: &Path) -> Result<Option<String>> {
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
fn rev_parse(dir: &Path, rev: &str, what: &str) -> Result<String> {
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
fn push_main(root: &Path, context: &str) -> Result<()> {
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

/// The merge commit on `main` whose second parent is `branch`'s tip, if one
/// exists.
///
/// This is what tells a branch that already landed from one that never carried
/// a commit: both are ancestors of `main`, but only a landed task has a merge
/// commit naming its tip. The check makes the window between `git merge` and
/// the `merged` row idempotent.
fn landed_merge(dir: &Path, branch: &str, main: &str) -> Result<Option<String>> {
    let tip = git(dir, &["rev-parse", "--verify", branch])?;
    if !tip.ok {
        return Err(git_failure(
            format!("read the tip of `{branch}`"),
            dir,
            &tip,
        ));
    }
    let tip = tip.stdout.trim();
    if tip.is_empty() {
        return Ok(None);
    }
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
struct GitRun {
    /// Whether git exited zero.
    ok: bool,
    /// git's standard output.
    stdout: String,
    /// git's standard error.
    stderr: String,
    /// Whether the timeout killed it.
    timed_out: bool,
}

impl GitRun {
    /// The line worth showing a user: git's own actionable stderr line, or the
    /// last thing it said when none of them looks like an error.
    fn message(&self) -> String {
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
fn git(dir: &Path, args: &[&str]) -> Result<GitRun> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| Error::Run(format!("could not run git in {}: {error}", dir.display())))?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Run(format!(
            "git produced no output pipes in {}",
            dir.display()
        )));
    };
    // Drain both pipes on their own threads: a child that fills one while the
    // parent waits for it to exit would otherwise deadlock.
    let stdout = std::thread::spawn(move || read_all(stdout));
    let stderr = std::thread::spawn(move || read_all(stderr));

    let deadline = Instant::now() + GIT_TIMEOUT;
    let mut ok = false;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ok = status.success();
                break;
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(POLL_INTERVAL);
            }
            Ok(None) => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    Ok(GitRun {
        ok,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        timed_out,
    })
}

/// Read a child's pipe to the end, for a reader thread.
fn read_all(mut pipe: impl Read + Send + 'static) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = pipe.read_to_end(&mut buffer);
    buffer
}

/// A failed git invocation as the engine's own error.
fn git_failure(action: impl fmt::Display, dir: &Path, run: &GitRun) -> Error {
    Error::Run(format!(
        "git could not {action} in {}: {}",
        dir.display(),
        run.message()
    ))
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
