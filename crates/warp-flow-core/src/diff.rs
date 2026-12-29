//! One task's branch, as the diff screen reads it.
//!
//! A task's branch is the one [`crate::worktree`] created for it, read from the
//! task file's `**Branch:**` line. Until the engine has created that worktree
//! there is nothing to read, and the diff is the not-yet-there state; the diff
//! never guesses a branch from the task number, because a branch another issue
//! folder left behind is not this task's work.
//!
//! Everything is read-only: this module runs `git diff`, `git rev-list` and
//! reads refs/worktrees. It never checks out, commits, fetches or writes a
//! file.
//!
//! The patch is what the task itself adds over its true base, colourless and
//! without an external diff helper. The base is chosen in this order: the first
//! parent of the task's recorded merge commit when the merge is known (diffed
//! two-dot `<merged>^1` -> `<merged>` so the landed tree delta never depends on
//! the task branch ref or on later merges); else `git merge-base main <branch>`
//! while the branch exists; the recorded `**Base:**` commit only when neither
//! can be derived. A
//! recorded base can be behind the branch's fork point — the engine records it
//! when the worktree is first made and `flow: record` commits on `main` move on
//! before the branch actually forks — so using it blindly counted the run's
//! `.scratch/` bookkeeping as the task's changed files.
//!
//! `.scratch/` paths are run bookkeeping, not source: they are returned in
//! [`TaskDiff::artifacts`] in git's order and never in [`TaskDiff::files`] or
//! [`TaskDiff::patch`]. The patch is capped at [`PATCH_CAP`] and cut on a line
//! boundary with a `(patch truncated)` note, so an enormous change cannot be
//! loaded as a string without bound. A binary file appears only as git's own
//! `Binary files … differ` line, never as its bytes.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use warpui_kit_worktree as kit;

use crate::artifact::Task;
use crate::worktree::Repo;
use crate::{Error, Result};

/// The branch a task's work lands on, as `run`/`merge` name it.
pub const BASE_BRANCH: &str = "main";

/// How much of the patch is kept, in bytes. A larger change still reports its
/// commit count and its complete file list; only the textual patch is cut.
const PATCH_CAP: usize = 400 * 1024;

/// The line the kit's parser reads as "this patch was cut here".
const PATCH_TRUNCATED: &str = "… (patch truncated)";

/// Upper bound for one git invocation. A diff is local, but a huge tree on a
/// slow disk should fail as an error rather than hang a frame's background task.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// How often a running git process is checked for exit.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// One task's branch and the change it carries over its base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDiff {
    /// The task number the branch belongs to.
    pub task: u32,
    /// The branch, `agent/<NN>-<slug>` by the worktree rules. When the task has
    /// no branch yet this is the name its worktree would create.
    pub branch: String,
    /// Whether the branch exists in the repository. `false` is a state, not an
    /// error: the code step may not have created it.
    pub exists: bool,
    /// Whether a diff could be read for this task: from the recorded base to
    /// the recorded merge commit, or to the branch, or through the legacy
    /// `main...branch` range. A branch can be gone (after cleanup) while its
    /// diff is still available from the merge commit.
    pub diff_available: bool,
    /// Where the branch is checked out, when it still is.
    pub worktree: Option<PathBuf>,
    /// The base the diff is measured against, as a label: `main`, or
    /// `main @ <short sha>` when the base is a commit: the merge commit's first
    /// parent, the merge-base with `main`, the recorded `**Base:**`, or the
    /// legacy recovery's merge parent.
    pub base: String,
    /// Commits the branch carries over the base.
    pub commits: usize,
    /// The files the branch changes, with line counts and status. Paths under
    /// `.scratch/` are not here: they are run bookkeeping, listed in
    /// [`TaskDiff::artifacts`].
    pub files: Vec<FileChange>,
    /// The patch of the source changes: `git diff base...tip` (or `base..tip`
    /// for a landed commit's tree delta) with `.scratch/` path-specs excluded,
    /// colourless and capped.
    pub patch: String,
    /// The changed paths that are run bookkeeping rather than source: the
    /// paths in the diff that start with `.scratch/`, in git's order. They are
    /// never in [`TaskDiff::files`] or [`TaskDiff::patch`].
    pub artifacts: Vec<String>,
    /// Why no diff could be shown, in one sentence, when `diff_available` is
    /// false for a task that did have a branch or merge record. `None` when
    /// there is nothing to explain (the task has not started yet).
    pub note: Option<String>,
}

/// One file in a [`TaskDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// The path the file has on the branch (or had, for a deletion).
    pub path: String,
    /// The pre-change path for a rename or copy.
    pub old_path: Option<String>,
    /// Lines added.
    pub added: usize,
    /// Lines removed.
    pub removed: usize,
    /// Whether git treats the file as binary; its bytes are never in the
    /// patch, only its path.
    pub binary: bool,
    /// What happened to the file.
    pub status: FileStatus,
}

/// The change git's `--name-status` reports for one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    /// The branch adds the file.
    Added,
    /// The branch changes the file.
    Modified,
    /// The branch removes the file.
    Deleted,
    /// The branch renames the file.
    Renamed,
    /// The branch copies the file.
    Copied,
    /// The file's mode changed.
    TypeChanged,
    /// The merge state is unresolved.
    Unmerged,
    /// A status this module does not know.
    Unknown,
}

impl FileStatus {
    /// The letter `git diff --name-status` uses.
    pub fn letter(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::TypeChanged => "T",
            Self::Unmerged => "U",
            Self::Unknown => "?",
        }
    }

    /// The status as one word, for a row's accessible name.
    pub fn word(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::Renamed => "renamed",
            Self::Copied => "copied",
            Self::TypeChanged => "type changed",
            Self::Unmerged => "unmerged",
            Self::Unknown => "changed",
        }
    }
}

/// Read task `task`'s branch and the change it carries over `main`.
///
/// # Errors
///
/// Returns [`Error::Run`] when git cannot be started, when the repository's
/// branches or worktrees cannot be listed, when `main` is missing, or when a
/// `git diff`/`git rev-list` invocation fails. A task with no branch is
/// `TaskDiff { exists: false, .. }`, not an error.
pub fn task_diff(repo: &Repo, task: &Task) -> Result<TaskDiff> {
    let root = &repo.root;
    let wanted = wanted_branch(task);
    // No recorded branch means the engine has not created this task's worktree
    // yet. A branch that happens to carry the name a title would give is
    // another issue folder's work (a task number is a position in one plan,
    // not an identity), so the not-yet-there state is the answer.
    let Some(recorded) = task.branch.as_deref() else {
        return Ok(TaskDiff {
            task: task.number,
            branch: wanted,
            exists: false,
            diff_available: false,
            worktree: None,
            base: BASE_BRANCH.to_owned(),
            commits: 0,
            files: Vec::new(),
            patch: String::new(),
            artifacts: Vec::new(),
            note: None,
        });
    };
    if !crate::artifact::valid_task_branch(task.number, recorded) {
        return Err(Error::Run(format!(
            "diff: task {:02} records `{recorded}`, which is not a branch this task may own; \
             expected `agent/{:02}-<slug>`",
            task.number, task.number
        )));
    }
    let worktrees = kit::list(root).map_err(|error| {
        Error::Run(format!(
            "diff: could not list the worktrees in {}: {error}",
            root.display()
        ))
    })?;
    let branches = branches(root)?;
    let branch = resolve_branch(&worktrees, &branches, recorded);
    let branch_exists = branch.is_some();
    let branch_name = recorded.to_owned();
    let worktree = branch.as_ref().and_then(|branch| {
        worktrees
            .iter()
            .find(|entry| {
                !entry.main && !entry.prunable && entry.branch.as_deref() == Some(branch.as_str())
            })
            .map(|entry| entry.path.clone())
    });

    let recorded_base = task
        .base
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let recorded_merged = task
        .merged
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut base_ref: Option<String> = None;
    let mut tip_ref: Option<String> = None;
    let mut note: Option<String> = None;
    let mut landed_tip: Option<Option<String>> = None;

    // A recorded merge commit is the most reliable source: its tree delta over
    // its first parent is exactly what landed on `main` for this task. It is
    // computed the same way whether the task branch still exists or was deleted
    // by cleanup, and never folds in other tasks merged afterwards (unlike a
    // `Base...tip` range over a moved `main` or a squash commit's branch tip).
    if let Some(merged) = recorded_merged
        && commit_exists(root, merged)?
        && let Some((first, second)) = merged_parents(root, merged)?
    {
        base_ref = Some(first);
        tip_ref = Some(merged.to_owned());
        landed_tip = Some(second);
    }
    // Otherwise, while the branch exists: a branch that is already merged
    // into `main` is recovered from the merge commit that landed it (its first
    // parent is the fork point; a plain merge-base after the merge would pick
    // the branch's own tip instead). An unmerged branch bases on the merge-base
    // with `main` — the fork point, whichever `main` commits landed since — and
    // keeps the legacy `main...branch` label while `main` never moved past it.
    if tip_ref.is_none() && branch_exists {
        let tip = rev_parse(root, &branch_name)?;
        if let Some((base, _merge)) = legacy_merge(root, BASE_BRANCH, &tip)? {
            base_ref = Some(base);
            tip_ref = Some(branch_name.clone());
        } else if is_ancestor(root, &tip, BASE_BRANCH)? {
            note = Some(format!(
                "Task {:02}'s branch is already merged into {BASE_BRANCH} and the run \
                 recorded no base or merge commit; its diff cannot be reconstructed.",
                task.number
            ));
        } else if let Some(base) = merge_base(root, BASE_BRANCH, &tip)? {
            let main_tip = rev_parse(root, BASE_BRANCH)?;
            // A fork point at `main`'s current tip is the legacy
            // `main...branch` range: keep the recorded base's label when the
            // run wrote one (it names the same commit), else plain `main`.
            base_ref = Some(match recorded_base {
                Some(recorded) if base == main_tip && recorded == main_tip => recorded.to_owned(),
                _ if base == main_tip => BASE_BRANCH.to_owned(),
                _ => base,
            });
            tip_ref = Some(branch_name.clone());
        }
    }
    // The recorded `**Base:**` is the last resort, for a record no merge
    // commit and no merge-base can explain (an older run, or a branch merged
    // locally). Its recorded commit must still be in the repository.
    if tip_ref.is_none()
        && let Some(base) = recorded_base
    {
        if !commit_exists(root, base)? {
            note = Some(format!(
                "Task {:02}'s recorded base commit `{}` is not in this repository.",
                task.number,
                short_sha(base)
            ));
        } else if branch_exists {
            base_ref = Some(base.to_owned());
            tip_ref = Some(branch_name.clone());
        } else if let Some(merged) = recorded_merged
            && commit_exists(root, merged)?
            && let Some(tip) = merged_task_tip(root, merged)?
        {
            // Root-commit fallback (a recorded merge with no first parent):
            // measure against the recorded base.
            base_ref = Some(base.to_owned());
            tip_ref = Some(tip);
        } else {
            note = Some(format!(
                "Task {:02}'s branch and merge commit are no longer in this repository; its \
                 diff cannot be shown.",
                task.number
            ));
        }
    }
    if tip_ref.is_none() && recorded_base.is_none() && !branch_exists && recorded_merged.is_none() {
        note = Some(format!(
            "Task {:02}'s branch is gone and no base or merge commit was recorded; its diff \
             cannot be shown.",
            task.number
        ));
    }
    if tip_ref.is_none()
        && !branch_exists
        && let Some(merged) = recorded_merged
        && recorded_base.is_none()
    {
        if commit_exists(root, merged)? {
            note = Some(format!(
                "Task {:02}'s recorded merge commit `{}` has no parent to measure against; its \
                 diff cannot be reconstructed.",
                task.number,
                short_sha(merged)
            ));
        } else {
            note = Some(format!(
                "Task {:02}'s recorded merge commit `{}` is not in this repository.",
                task.number,
                short_sha(merged)
            ));
        }
    }

    let (Some(base_ref), Some(tip_ref)) = (base_ref, tip_ref) else {
        return Ok(TaskDiff {
            task: task.number,
            branch: branch_name,
            exists: branch_exists,
            diff_available: false,
            worktree,
            base: BASE_BRANCH.to_owned(),
            commits: 0,
            files: Vec::new(),
            patch: String::new(),
            artifacts: Vec::new(),
            note,
        });
    };
    let (range, commits) = if let Some(second_parent) = landed_tip {
        let commits = match second_parent {
            Some(second) => commit_count(root, &base_ref, &second)?,
            // A single-parent squash commit lands one commit on `main`.
            None => 1,
        };
        (format!("{base_ref}..{tip_ref}"), commits)
    } else {
        (
            format!("{base_ref}...{tip_ref}"),
            commit_count(root, &base_ref, &tip_ref)?,
        )
    };
    let (files, artifacts) = split_artifacts(file_changes(root, &range)?);
    let patch = patch(root, &range)?;
    Ok(TaskDiff {
        task: task.number,
        branch: branch_name,
        exists: branch_exists,
        diff_available: true,
        worktree,
        base: base_label(&base_ref),
        commits,
        files,
        patch,
        artifacts,
        note,
    })
}

/// The short form of a commit SHA, for the base label.
fn short_sha(sha: &str) -> &str {
    let bytes = sha.as_bytes();
    let mut end = bytes.len().min(7);
    while end > 0 && !sha.is_char_boundary(end) {
        end -= 1;
    }
    &sha[..end]
}

/// The label the diff screens show for the base: `main` for the legacy branch
/// range, or `main @ <short sha>` when a commit is the measured base.
fn base_label(base: &str) -> String {
    if base == BASE_BRANCH {
        BASE_BRANCH.to_owned()
    } else {
        format!("{BASE_BRANCH} @ {}", short_sha(base))
    }
}

/// The branch name the worktree rules create for `task`.
fn wanted_branch(task: &Task) -> String {
    task.branch
        .clone()
        .unwrap_or_else(|| crate::worktree::branch_name(task))
}

/// The task's branch: the worktree's own branch when one is attached, else a
/// branch ref with the recorded name.
///
/// The name is exact. A branch that only shares the task's number belongs to
/// another issue folder's plan, so it is not this task's work.
fn resolve_branch(
    worktrees: &[kit::Worktree],
    branches: &[String],
    wanted: &str,
) -> Option<String> {
    let attached = worktrees
        .iter()
        .filter(|entry| !entry.main)
        .filter_map(|entry| entry.branch.as_deref());
    attached
        .clone()
        .find(|branch| *branch == wanted)
        .map(str::to_owned)
        .or_else(|| {
            branches
                .iter()
                .find(|branch| branch.as_str() == wanted)
                .cloned()
        })
}

/// Every local branch, `refs/heads/` short names.
fn branches(root: &Path) -> Result<Vec<String>> {
    let run = git(
        root,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )?;
    if !run.ok {
        return Err(git_failure("list the branches", root, &run));
    }
    Ok(run
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Whether `rev` resolves to a commit in the repository.
fn commit_exists(root: &Path, rev: &str) -> Result<bool> {
    let run = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )?;
    Ok(run.ok)
}

/// Resolve `rev` to its full commit SHA.
fn rev_parse(root: &Path, rev: &str) -> Result<String> {
    let run = git(
        root,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?;
    if !run.ok {
        return Err(git_failure(
            format!("resolve `{rev}` to a commit"),
            root,
            &run,
        ));
    }
    let sha = run.stdout.trim();
    if sha.is_empty() {
        return Err(Error::Run(format!(
            "diff: git reported no commit for `{rev}` in {}",
            root.display()
        )));
    }
    Ok(sha.to_owned())
}

/// The first parent and (for a merge commit) the second parent of `commit`,
/// or `None` when `commit` is missing or is a root commit with no parent.
fn merged_parents(root: &Path, commit: &str) -> Result<Option<(String, Option<String>)>> {
    let run = git(root, &["rev-list", "--parents", "-n", "1", commit])?;
    if !run.ok {
        return Ok(None);
    }
    let fields: Vec<&str> = run.stdout.split_whitespace().collect();
    if fields.len() < 2 {
        return Ok(None);
    }
    Ok(Some((
        fields[1].to_owned(),
        fields.get(2).map(|parent| (*parent).to_owned()),
    )))
}

/// The task's own tip inside a landed commit: the second parent of a merge
/// commit, or the commit itself when the branch landed without a merge commit.
fn merged_task_tip(root: &Path, commit: &str) -> Result<Option<String>> {
    let run = git(root, &["rev-list", "--parents", "-n", "1", commit])?;
    if !run.ok {
        return Ok(None);
    }
    let fields: Vec<&str> = run.stdout.split_whitespace().collect();
    match fields.len() {
        0 => Ok(None),
        1 | 2 => Ok(Some(fields[0].to_owned())),
        _ => Ok(fields.get(2).copied().map(str::to_owned)),
    }
}

/// Whether `tip` is reachable from `base` (already merged into it).
fn is_ancestor(root: &Path, tip: &str, base: &str) -> Result<bool> {
    let run = git(root, &["merge-base", "--is-ancestor", tip, base])?;
    Ok(run.ok)
}

/// The best common ancestor of `left` and `right`, as a full SHA, or `None`
/// when they share no history (git exits non-zero).
///
/// A `left` that does not resolve (no `main`) is an error, not a miss: the
/// diff screen must say git could not read the base branch rather than
/// silently fall back to the recorded commit.
fn merge_base(root: &Path, left: &str, right: &str) -> Result<Option<String>> {
    let run = git(root, &["merge-base", left, right])?;
    if !run.ok {
        if !commit_exists(root, left)? || !commit_exists(root, right)? {
            return Err(git_failure(
                format!("find the merge-base of {left} and {right}"),
                root,
                &run,
            ));
        }
        return Ok(None);
    }
    let sha = run.stdout.trim();
    if sha.is_empty() {
        return Ok(None);
    }
    Ok(Some(sha.to_owned()))
}

/// The prefix of run bookkeeping paths: `.scratch/<feature-slug>/…` is the
/// engine's record of the run, not the task's source change.
const ARTIFACTS_PREFIX: &str = ".scratch/";

/// Whether `path` is run bookkeeping under `.scratch/` rather than source.
fn is_artifact(path: &str) -> bool {
    path.starts_with(ARTIFACTS_PREFIX)
}

/// Split the diff's file changes into source files and run artifacts, keeping
/// git's order in both. A `.scratch/` path is an artifact, never a source
/// change.
fn split_artifacts(changes: Vec<FileChange>) -> (Vec<FileChange>, Vec<String>) {
    let mut files = Vec::new();
    let mut artifacts = Vec::new();
    for change in changes {
        if is_artifact(&change.path) {
            artifacts.push(change.path);
        } else {
            files.push(change);
        }
    }
    (files, artifacts)
}

/// The merge commit that landed `tip` into `base`, as `(first parent, merge)`.
///
/// Legacy runs recorded no base or merge commit. While the branch ref still
/// exists, the merge commit that names it as a parent is still on the base
/// branch: its first parent is the base the task forked from and its second
/// parent is the task's tip, so the task's changes can be recovered.
fn legacy_merge(root: &Path, base: &str, tip: &str) -> Result<Option<(String, String)>> {
    if !is_ancestor(root, tip, base)? {
        return Ok(None);
    }
    let range = format!("{tip}..{base}");
    let run = git(
        root,
        &[
            "log",
            "--merges",
            "--ancestry-path",
            "--format=%H%x09%P",
            &range,
        ],
    )?;
    if !run.ok {
        return Ok(None);
    }
    for line in run.stdout.lines() {
        let Some((merge, parents)) = line.split_once('\t') else {
            continue;
        };
        let mut parents = parents.split_whitespace();
        let Some(first) = parents.next() else {
            continue;
        };
        if parents.any(|parent| parent == tip) {
            return Ok(Some((first.to_owned(), merge.to_owned())));
        }
    }
    Ok(None)
}

/// How many commits `tip` carries over `base`.
fn commit_count(root: &Path, base: &str, tip: &str) -> Result<usize> {
    let range = format!("{base}..{tip}");
    let run = git(root, &["rev-list", "--count", &range])?;
    if !run.ok {
        return Err(git_failure(
            format!("count the commits {tip} carries over {base}"),
            root,
            &run,
        ));
    }
    let count = run.stdout.trim();
    count.parse::<usize>().map_err(|_| {
        Error::Run(format!(
            "diff: git reported a commit count that is not a number ({count:?})"
        ))
    })
}

/// The changed files with their line counts and statuses.
fn file_changes(root: &Path, range: &str) -> Result<Vec<FileChange>> {
    let statuses = git(
        root,
        &[
            "diff",
            "--name-status",
            "-z",
            "--no-color",
            "--no-ext-diff",
            range,
        ],
    )?;
    if !statuses.ok {
        return Err(git_failure(
            format!("list the files {range} changes"),
            root,
            &statuses,
        ));
    }
    let stats = git(
        root,
        &[
            "diff",
            "--numstat",
            "-z",
            "--no-color",
            "--no-ext-diff",
            range,
        ],
    )?;
    if !stats.ok {
        return Err(git_failure(
            format!("count the lines {range} changes"),
            root,
            &stats,
        ));
    }
    let statuses = parse_name_status(&statuses.stdout)?;
    let stats = parse_numstat(&stats.stdout)?;
    if statuses.len() != stats.len() {
        return Err(Error::Run(format!(
            "diff: git reported {} changed files but {} line counts for {range}",
            statuses.len(),
            stats.len()
        )));
    }
    Ok(statuses
        .into_iter()
        .zip(stats)
        .map(|(entry, (added, removed, binary))| FileChange {
            path: entry.path,
            old_path: entry.old_path,
            added,
            removed,
            binary,
            status: entry.status,
        })
        .collect())
}

/// The unified patch of the source changes, capped and cut on a line boundary.
/// `:(exclude).scratch/` keeps run bookkeeping out of the patch: the artifact
/// paths are listed separately by [`TaskDiff::artifacts`].
fn patch(root: &Path, range: &str) -> Result<String> {
    let run = git_capped(
        root,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            range,
            "--",
            &format!(":(exclude){ARTIFACTS_PREFIX}"),
        ],
        PATCH_CAP,
    )?;
    if !run.ok {
        return Err(git_failure(
            format!("read the patch for {range}"),
            root,
            &run,
        ));
    }
    Ok(truncate_patch(run.stdout, run.truncated))
}

/// Cut `patch` on a line boundary and name the cut, so the kit can mark the
/// last file truncated instead of showing a row that was never in git's output.
fn truncate_patch(mut patch: String, truncated: bool) -> String {
    if !truncated {
        return patch;
    }
    if let Some(last_newline) = patch.rfind('\n') {
        patch.truncate(last_newline + 1);
    } else if !patch.is_empty() {
        patch.push('\n');
    }
    patch.push_str(PATCH_TRUNCATED);
    patch.push('\n');
    patch
}

/// One `--name-status -z` entry.
struct NameStatus {
    status: FileStatus,
    old_path: Option<String>,
    path: String,
}

/// Parse `git diff --name-status -z`: `M\0path\0` for a plain change,
/// `R100\0old\0new\0` for a rename or copy.
fn parse_name_status(text: &str) -> Result<Vec<NameStatus>> {
    let mut fields = text.split('\0');
    let mut entries = Vec::new();
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let status = status_from_letter(status);
        if matches!(status, FileStatus::Renamed | FileStatus::Copied) {
            let old_path = fields.next().ok_or_else(|| {
                Error::Run("diff: git's name-status output ended early".to_owned())
            })?;
            let path = fields.next().ok_or_else(|| {
                Error::Run("diff: git's name-status output ended early".to_owned())
            })?;
            entries.push(NameStatus {
                status,
                old_path: Some(old_path.to_owned()),
                path: path.to_owned(),
            });
            continue;
        }
        let path = fields
            .next()
            .ok_or_else(|| Error::Run("diff: git's name-status output ended early".to_owned()))?;
        entries.push(NameStatus {
            status,
            old_path: None,
            path: path.to_owned(),
        });
    }
    Ok(entries)
}

/// The status a `--name-status` letter stands for; `R100` and `C75` are read
/// by their first character.
fn status_from_letter(status: &str) -> FileStatus {
    match status.as_bytes().first() {
        Some(b'A') => FileStatus::Added,
        Some(b'M') => FileStatus::Modified,
        Some(b'D') => FileStatus::Deleted,
        Some(b'R') => FileStatus::Renamed,
        Some(b'C') => FileStatus::Copied,
        Some(b'T') => FileStatus::TypeChanged,
        Some(b'U') => FileStatus::Unmerged,
        _ => FileStatus::Unknown,
    }
}

/// Parse `git diff --numstat -z` into `(added, removed, binary)` per file.
///
/// A plain entry is `12\t3\tpath\0`; a rename or copy leaves the path empty and
/// follows it with the two paths (`12\t3\t\0old\0new\0`), so those two fields
/// are consumed here to keep one record per file.
fn parse_numstat(text: &str) -> Result<Vec<(usize, usize, bool)>> {
    let mut fields = text.split('\0');
    let mut entries = Vec::new();
    while let Some(entry) = fields.next() {
        if entry.is_empty() {
            continue;
        }
        let mut parts = entry.splitn(3, '\t');
        let added = parts.next().unwrap_or_default();
        let removed = parts.next().unwrap_or_default();
        let path = parts.next().unwrap_or_default();
        if path.is_empty() {
            // The rename/copy form carries the old and new path in the next
            // two NUL-separated fields.
            fields.next();
            fields.next();
        }
        let binary = added == "-" || removed == "-";
        entries.push((
            added.parse::<usize>().unwrap_or(0),
            removed.parse::<usize>().unwrap_or(0),
            binary,
        ));
    }
    Ok(entries)
}

/// One finished `git -C <dir> …` invocation.
struct GitRun {
    /// Whether git exited zero.
    ok: bool,
    /// git's standard output, capped when one was asked for.
    stdout: String,
    /// Whether stdout was cut at the cap.
    truncated: bool,
    /// git's standard error.
    stderr: String,
    /// Whether the timeout killed it.
    timed_out: bool,
}

impl GitRun {
    /// The one line worth showing a user: git's actionable stderr line, or the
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
    git_in(dir, args, None)
}

/// Like [`git`], but stop storing stdout after `cap` bytes.
fn git_capped(dir: &Path, args: &[&str], cap: usize) -> Result<GitRun> {
    git_in(dir, args, Some(cap))
}

/// The engine's git runner: null stdin, both pipes drained on their own
/// threads, `CREATE_NO_WINDOW` on Windows, and a timeout.
fn git_in(dir: &Path, args: &[&str], cap: Option<usize>) -> Result<GitRun> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .arg("-c")
        .arg("core.quotePath=false")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::hide_console(&mut command);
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
    let stdout = std::thread::spawn(move || read_pipe(stdout, cap));
    let stderr = std::thread::spawn(move || read_pipe(stderr, None));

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
    let (stdout, truncated) = stdout.join().unwrap_or_default();
    let (stderr, _) = stderr.join().unwrap_or_default();
    Ok(GitRun {
        ok,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        truncated,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        timed_out,
    })
}

/// Read a child's pipe to the end, storing at most `cap` bytes.
fn read_pipe(mut pipe: impl Read + Send + 'static, cap: Option<usize>) -> (Vec<u8>, bool) {
    let mut stored = Vec::new();
    let mut total = 0usize;
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total += read;
                match cap {
                    Some(cap) => {
                        let room = cap.saturating_sub(stored.len());
                        stored.extend_from_slice(&buffer[..read.min(room)]);
                    }
                    None => stored.extend_from_slice(&buffer[..read]),
                }
            }
            Err(_) => break,
        }
    }
    (stored, cap.is_some_and(|cap| total > cap))
}

/// A failed git invocation as the engine's own error.
fn git_failure(action: impl fmt::Display, dir: &Path, run: &GitRun) -> Error {
    Error::Run(format!(
        "diff: git could not {action} in {}: {}",
        dir.display(),
        run.message()
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    use super::*;
    use crate::artifact::Status;
    use crate::test_support::TempDir;
    use crate::worktree::TaskWorktree;

    #[test]
    fn a_branch_lists_the_files_and_patch_it_adds() {
        let dir = TempDir::new();
        let root = repository(&dir);
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");

        let repo = Repo::open(&root).expect("repo opens");
        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert_eq!(diff.task, 1);
        assert_eq!(diff.branch, "agent/01-demo-task");
        assert_eq!(diff.base, "main");
        assert!(diff.exists, "the branch exists");
        assert_eq!(diff.commits, 1);
        assert_eq!(diff.worktree, None, "the branch is not checked out");
        assert_eq!(diff.files.len(), 1);
        let file = &diff.files[0];
        assert_eq!(file.path, "src/lib.rs");
        assert_eq!(file.old_path, None);
        assert_eq!(file.status, FileStatus::Added);
        assert_eq!(file.added, 1);
        assert_eq!(file.removed, 0);
        assert!(!file.binary);
        assert!(
            diff.patch.contains("diff --git a/src/lib.rs b/src/lib.rs"),
            "{}",
            diff.patch
        );
        assert!(diff.patch.contains("+fn main() {}"), "{}", diff.patch);
    }

    #[test]
    fn a_recorded_base_and_merge_commit_diff_after_the_branch_is_deleted() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let base = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");
        run_git(
            &root,
            &[
                "merge",
                "--no-ff",
                "--quiet",
                "-m",
                "flow: merge task 01",
                "agent/01-demo-task",
            ],
        );
        let merged = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        run_git(&root, &["branch", "-d", "agent/01-demo-task"]);

        let mut task = recorded(task(1, "Demo task"));
        task.base = Some(base.clone());
        task.merged = Some(merged);
        let repo = Repo::open(&root).expect("repo opens");
        let diff = task_diff(&repo, &task).expect("diff");

        assert!(!diff.exists, "the branch ref was deleted");
        assert!(diff.diff_available, "the recorded merge commit is enough");
        assert_eq!(diff.worktree, None);
        assert_eq!(diff.commits, 1);
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "src/lib.rs");
        assert!(diff.patch.contains("+fn main() {}"), "{}", diff.patch);
        assert!(
            diff.base.starts_with(&format!("main @ {}", &base[..7])),
            "the base names the recorded commit: {}",
            diff.base
        );
    }

    #[test]
    fn a_legacy_merged_branch_recovers_its_merge_commit_and_base() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let base = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");
        run_git(
            &root,
            &[
                "merge",
                "--no-ff",
                "--quiet",
                "-m",
                "flow: merge task 01",
                "agent/01-demo-task",
            ],
        );
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert!(diff.exists, "the branch ref still exists");
        assert!(
            diff.diff_available,
            "the merge commit recovers the legacy branch's diff"
        );
        assert_eq!(diff.commits, 1);
        assert_eq!(diff.files.len(), 1);
        assert!(diff.patch.contains("+fn main() {}"), "{}", diff.patch);
        assert!(
            diff.base.starts_with(&format!("main @ {}", &base[..7])),
            "the recovered base is the merge's first parent: {}",
            diff.base
        );
    }

    #[test]
    fn a_deleted_legacy_branch_without_references_explains_the_gap() {
        let dir = TempDir::new();
        let root = repository(&dir);
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");
        run_git(&root, &["branch", "-D", "agent/01-demo-task"]);
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert!(!diff.exists);
        assert!(!diff.diff_available, "there is nothing to diff");
        assert!(diff.files.is_empty());
        assert!(diff.patch.is_empty());
        let note = diff.note.as_deref().expect("the gap is named");
        assert!(
            note.contains("no base or merge commit"),
            "the note says what was not recorded: {note}"
        );
    }

    #[test]
    fn a_recorded_base_diffs_the_branch_before_it_is_merged() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let base = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");
        let mut task = recorded(task(1, "Demo task"));
        task.base = Some(base.clone());
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &task).expect("diff");

        assert!(diff.exists);
        assert!(diff.diff_available);
        assert_eq!(diff.commits, 1);
        assert_eq!(diff.files.len(), 1);
        assert!(
            diff.base.starts_with(&format!("main @ {}", &base[..7])),
            "the base names the recorded commit: {}",
            diff.base
        );
    }

    #[test]
    fn a_task_without_a_branch_is_not_an_error() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &task(2, "Later task")).expect("no branch is a state");

        assert!(!diff.exists);
        assert_eq!(diff.branch, "agent/02-later-task");
        assert_eq!(diff.base, "main");
        assert_eq!(diff.commits, 0);
        assert!(diff.files.is_empty());
        assert!(diff.patch.is_empty());
        assert_eq!(diff.worktree, None);
    }

    #[test]
    fn another_issue_folders_branch_with_the_same_number_is_not_shown() {
        // The task number is a position in one issue folder, not an identity:
        // a leftover `agent/01-…` belongs to another plan and must not be read
        // as this task's work.
        let dir = TempDir::new();
        let root = repository(&dir);
        branch_with_commit(&root, "agent/01-another-task", "old.txt", "old\n");
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &task(1, "Demo task")).expect("diff");

        assert!(!diff.exists, "the leftover branch is not this task's");
        assert_eq!(diff.branch, "agent/01-demo-task");
        assert!(diff.files.is_empty());
    }

    #[test]
    fn another_issue_folders_branch_with_the_same_title_is_not_shown() {
        // A branch named from the title is still not this task's until the
        // task file records it: another issue folder's task 01 can carry the
        // same title and the same guessed branch name.
        let dir = TempDir::new();
        let root = repository(&dir);
        branch_with_commit(&root, "agent/01-demo-task", "work.txt", "work\n");
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &task(1, "Demo task")).expect("diff");

        assert!(
            !diff.exists,
            "an unrecorded task does not adopt a same-title branch"
        );
        assert_eq!(diff.branch, "agent/01-demo-task");
        assert!(diff.files.is_empty());
    }

    #[test]
    fn a_recorded_branch_is_read_even_when_the_title_changed() {
        let dir = TempDir::new();
        let root = repository(&dir);
        branch_with_commit(&root, "agent/01-old-title", "src/lib.rs", "fn main() {}\n");
        let repo = Repo::open(&root).expect("repo opens");
        let mut task = task(1, "New title");
        task.branch = Some("agent/01-old-title".to_owned());

        let diff = task_diff(&repo, &task).expect("diff");

        assert!(diff.exists);
        assert_eq!(diff.branch, "agent/01-old-title");
        assert_eq!(diff.commits, 1);
    }

    #[test]
    fn a_branch_checked_out_in_a_worktree_reports_its_path() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let repo = Repo::open(&root).expect("repo opens");
        let mut task = task(1, "Demo task");
        let worktree = TaskWorktree::create(&repo, &task).expect("the worktree is created");
        task.branch = Some(worktree.branch.clone());
        fs::write(worktree.path.join("feature.txt"), "landed\n").expect("feature file");
        run_git(&worktree.path, &["add", "feature.txt"]);
        run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

        let diff = task_diff(&repo, &task).expect("diff");

        assert!(diff.exists);
        assert_eq!(diff.branch, worktree.branch);
        assert_eq!(diff.worktree.as_ref(), Some(&worktree.path));
        assert_eq!(diff.commits, 1);
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "feature.txt");
        assert_eq!(diff.files[0].status, FileStatus::Added);
    }

    #[test]
    fn a_branch_at_the_base_adds_nothing() {
        let dir = TempDir::new();
        let root = repository(&dir);
        run_git(&root, &["branch", "agent/01-demo-task"]);
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert!(diff.exists);
        assert_eq!(diff.commits, 0);
        assert!(diff.files.is_empty());
        assert!(diff.patch.is_empty());
    }

    #[test]
    fn a_binary_file_is_named_and_not_dumped() {
        let dir = TempDir::new();
        let root = repository(&dir);
        run_git(&root, &["checkout", "-b", "agent/01-demo-task"]);
        fs::write(root.join("logo.bin"), [0u8, 1, 2, 3, 0, 4, 5, 6]).expect("binary file");
        run_git(&root, &["add", "-A"]);
        run_git(&root, &["commit", "--quiet", "-m", "binary"]);
        run_git(&root, &["checkout", "main"]);
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert_eq!(diff.files.len(), 1);
        assert!(diff.files[0].binary, "the file is binary");
        assert_eq!(diff.files[0].added, 0);
        assert_eq!(diff.files[0].removed, 0);
        assert!(
            diff.patch.contains("Binary files"),
            "the patch names the binary file: {}",
            diff.patch
        );
        assert!(!diff.patch.contains('\0'), "no binary bytes in the patch");
    }

    #[test]
    fn a_huge_patch_is_cut_with_a_note_but_the_counts_stay_complete() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let big: String = (0..20_000)
            .map(|index| format!("line {index} with some padding text\n"))
            .collect();
        branch_with_commit(&root, "agent/01-demo-task", "big.txt", &big);
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert!(
            diff.patch.ends_with("… (patch truncated)\n"),
            "the cut is named: {:?}",
            &diff.patch[diff.patch.len().saturating_sub(80)..]
        );
        assert!(
            diff.patch.len() <= PATCH_CAP + PATCH_TRUNCATED.len() + 2,
            "the patch stayed capped at {} bytes",
            diff.patch.len()
        );
        assert!(diff.patch.contains("+line 0 "), "the start is there");
        assert_eq!(
            diff.files[0].added, 20_000,
            "the file list counts the whole file, not the cut patch"
        );
    }

    #[test]
    fn a_missing_base_is_one_readable_error() {
        let dir = TempDir::new();
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repository directory");
        run_git(&root, &["init", "--initial-branch=trunk", "--quiet"]);
        identity(&root);
        fs::write(root.join("readme.md"), "probe\n").expect("readme");
        run_git(&root, &["add", "readme.md"]);
        run_git(&root, &["commit", "--quiet", "-m", "first"]);
        run_git(&root, &["checkout", "-b", "agent/01-demo-task"]);
        fs::write(root.join("feature.txt"), "work\n").expect("feature file");
        run_git(&root, &["add", "-A"]);
        run_git(&root, &["commit", "--quiet", "-m", "work"]);
        run_git(&root, &["checkout", "trunk"]);
        let repo = Repo::open(&root).expect("repo opens");

        let error = task_diff(&repo, &recorded(task(1, "Demo task"))).expect_err("main is missing");

        let message = error.to_string();
        assert!(message.contains("main"), "{message}");
        assert!(!message.contains('\n'), "one line: {message}");
    }

    #[test]
    fn a_recorded_base_behind_the_fork_does_not_show_run_bookkeeping_as_source() {
        // The verified case: `main` moves with a `flow: record` commit after
        // the task's `**Base:**` was recorded, the task branch forks from the
        // moved `main`, adds source, merges and is deleted. The recorded base
        // spans the record commit's `.scratch/` bookkeeping; the merge's first
        // parent is the real fork point.
        let dir = TempDir::new();
        let root = repository(&dir);
        // The recorded base: main before the issue folder's record commits.
        let old_base = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        let issue_dir = root.join(".scratch/demo");
        fs::create_dir_all(&issue_dir).expect("issue folder");
        fs::write(issue_dir.join("run.md"), "seed\n").expect("run record");
        run_git(&root, &["add", "-A"]);
        run_git(
            &root,
            &["commit", "--quiet", "-m", "flow: record demo (seed)"],
        );

        // A second `flow: record` commit lands on main before the branch
        // forks: its `.scratch/` bookkeeping is not the task's work.
        fs::create_dir_all(issue_dir.join("steps")).expect("steps folder");
        fs::write(issue_dir.join("steps/code-task-01.md"), "bookkeeping\n").expect("recorded step");
        run_git(&root, &["add", "-A"]);
        run_git(&root, &["commit", "--quiet", "-m", "flow: record demo"]);
        let fork = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        // The task branch forks from the moved main, adds its source file and
        // an issue-folder record of its own (the engine commits `.scratch/`
        // over the task branch too).
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");
        run_git(&root, &["checkout", "agent/01-demo-task"]);
        fs::write(issue_dir.join("steps/test-task-01.md"), "fn fake() {}\n")
            .expect("the branch's own record");
        run_git(&root, &["add", "-A"]);
        run_git(&root, &["commit", "--quiet", "-m", "flow: record demo"]);
        run_git(&root, &["checkout", "main"]);
        run_git(
            &root,
            &[
                "merge",
                "--no-ff",
                "--quiet",
                "-m",
                "flow: merge task 01",
                "agent/01-demo-task",
            ],
        );
        let merged = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        run_git(&root, &["branch", "-d", "agent/01-demo-task"]);

        let mut task = recorded(task(1, "Demo task"));
        task.base = Some(old_base);
        task.merged = Some(merged);
        let repo = Repo::open(&root).expect("repo opens");
        let diff = task_diff(&repo, &task).expect("diff");

        assert_eq!(
            diff.files.len(),
            1,
            "only the source file: {:?}",
            diff.files
        );
        assert_eq!(diff.files[0].path, "src/lib.rs");
        assert_eq!(
            diff.artifacts,
            vec![".scratch/demo/steps/test-task-01.md".to_owned()],
            "the branch's own .scratch/ bookkeeping is returned separately"
        );
        assert!(
            !diff.patch.contains(".scratch/"),
            "the patch carries no bookkeeping banner: {}",
            diff.patch
        );
        assert!(diff.patch.contains("+fn main() {}"), "{}", diff.patch);
        assert!(
            diff.base.starts_with(&format!("main @ {}", &fork[..7])),
            "the base is the merge's first parent: {}",
            diff.base
        );
        assert_eq!(
            diff.commits, 2,
            "the task's own commits only, not the record commit"
        );
    }

    #[test]
    fn an_unmerged_branch_bases_on_the_merge_base_when_main_advanced_after_the_fork() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let old_base = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        branch_with_commit(&root, "agent/01-demo-task", "src/lib.rs", "fn main() {}\n");
        let fork = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        // main advances after the branch forked: a source file and a
        // `flow: record` commit's `.scratch/` bookkeeping.
        fs::create_dir_all(root.join("src")).expect("src folder");
        fs::create_dir_all(root.join(".scratch/demo")).expect("issue folder");
        fs::write(root.join("src/other.rs"), "other\n").expect("main's file");
        fs::write(root.join(".scratch/demo/run.md"), "bookkeeping\n").expect("record");
        run_git(&root, &["add", "-A"]);
        run_git(&root, &["commit", "--quiet", "-m", "flow: record demo"]);

        let mut task = recorded(task(1, "Demo task"));
        task.base = Some(old_base);
        let repo = Repo::open(&root).expect("repo opens");
        let diff = task_diff(&repo, &task).expect("diff");

        assert!(diff.exists, "the branch ref exists");
        assert_eq!(
            diff.files.len(),
            1,
            "only the task's file: {:?}",
            diff.files
        );
        assert_eq!(diff.files[0].path, "src/lib.rs");
        assert!(diff.artifacts.is_empty(), "{:?}", diff.artifacts);
        assert!(
            !diff.patch.contains(".scratch/"),
            "the patch has no bookkeeping: {}",
            diff.patch
        );
        assert!(diff.patch.contains("+fn main() {}"), "{}", diff.patch);
        assert!(
            diff.base.starts_with(&format!("main @ {}", &fork[..7])),
            "the base is the merge-base fork point: {}",
            diff.base
        );
        assert_eq!(diff.commits, 1, "only the task's own commit");
    }

    #[test]
    fn a_squash_merged_task_diff_is_identical_after_branch_cleanup_and_later_merges() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let base = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        branch_with_commit(&root, "agent/01-alpha", "src/alpha.rs", "alpha\n");
        let tip1 = run_git(&root, &["rev-parse", "agent/01-alpha"])
            .trim()
            .to_owned();
        run_git(&root, &["merge", "--squash", "--quiet", "agent/01-alpha"]);
        run_git(
            &root,
            &[
                "commit",
                "--quiet",
                "-m",
                &format!("flow: merge task 01\n\nFlow-Branch: agent/01-alpha\nFlow-Tip: {tip1}"),
            ],
        );
        let merged1 = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        branch_with_commit(&root, "agent/02-beta", "src/beta.rs", "beta\n");
        run_git(&root, &["merge", "--squash", "--quiet", "agent/02-beta"]);
        run_git(&root, &["commit", "--quiet", "-m", "flow: merge task 02"]);
        let merged2 = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        let mut task1 = recorded(task(1, "Alpha"));
        task1.base = Some(base.clone());
        task1.merged = Some(merged1);
        task1.status = Status::Resolved;
        let mut task2 = recorded(task(2, "Beta"));
        task2.base = Some(base.clone());
        task2.merged = Some(merged2);
        task2.status = Status::Resolved;

        let repo = Repo::open(&root).expect("repo opens");
        let before1 = task_diff(&repo, &task1).expect("diff before cleanup");
        let before2 = task_diff(&repo, &task2).expect("diff before cleanup");

        run_git(&root, &["branch", "-D", "agent/01-alpha"]);
        run_git(&root, &["branch", "-D", "agent/02-beta"]);
        // Prune unreachable branch tips so the test proves nothing reads
        // `Flow-Tip` objects left behind after the refs go.
        run_git(&root, &["reflog", "expire", "--expire=now", "--all"]);
        run_git(&root, &["gc", "--prune=now", "--quiet"]);

        let after1 = task_diff(&repo, &task1).expect("diff after cleanup");
        let after2 = task_diff(&repo, &task2).expect("diff after cleanup");

        assert!(before1.diff_available && after1.diff_available);
        assert!(after2.diff_available);
        assert!(!after1.exists && !after2.exists);
        assert_eq!(after1.files, before1.files, "task 01 files unchanged");
        assert_eq!(after1.patch, before1.patch, "task 01 patch unchanged");
        assert_eq!(after2.files, before2.files, "task 02 files unchanged");
        assert_eq!(after2.patch, before2.patch, "task 02 patch unchanged");
        assert_eq!(after1.files.len(), 1);
        assert_eq!(after1.files[0].path, "src/alpha.rs");
        assert_eq!(after2.files.len(), 1);
        assert_eq!(after2.files[0].path, "src/beta.rs");
        assert_eq!(after1.commits, 1);
        assert_eq!(after2.commits, 1);
    }

    #[test]
    fn a_non_ascii_filename_is_unquoted_in_the_patch() {
        let dir = TempDir::new();
        let root = repository(&dir);
        branch_with_commit(
            &root,
            "agent/01-demo-task",
            "src/türkçe.rs",
            "pub fn x() {}\n",
        );
        let repo = Repo::open(&root).expect("repo opens");

        let diff = task_diff(&repo, &recorded(task(1, "Demo task"))).expect("diff");

        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "src/türkçe.rs");
        assert!(
            diff.patch
                .contains("diff --git a/src/türkçe.rs b/src/türkçe.rs"),
            "core.quotePath=false keeps UTF-8 literal in headers: {}",
            diff.patch
        );
        assert!(
            diff.patch.contains("+++ b/src/türkçe.rs"),
            "+++ path is literal UTF-8: {}",
            diff.patch
        );
    }

    /// A throwaway repository with `main`, one commit and a local identity.
    fn repository(dir: &TempDir) -> PathBuf {
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repository directory");
        run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
        identity(&root);
        fs::write(root.join("readme.md"), "probe\n").expect("readme");
        run_git(&root, &["add", "readme.md"]);
        run_git(&root, &["commit", "--quiet", "-m", "first"]);
        root
    }

    /// A local identity, so a commit never depends on the developer's config.
    fn identity(root: &Path) {
        run_git(root, &["config", "user.email", "engine@example.com"]);
        run_git(root, &["config", "user.name", "Engine Probe"]);
        run_git(root, &["config", "commit.gpgsign", "false"]);
    }

    /// Commit `text` at `path` on a new branch, then return to `main`.
    fn branch_with_commit(root: &Path, branch: &str, path: &str, text: &str) {
        run_git(root, &["checkout", "-b", branch]);
        let file = root.join(path);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).expect("changed file's folder");
        }
        fs::write(&file, text).expect("changed file");
        run_git(root, &["add", "-A"]);
        run_git(root, &["commit", "--quiet", "-m", "work"]);
        run_git(root, &["checkout", "main"]);
    }

    /// One task with a stable number and title; only those feed the branch rule.
    fn task(number: u32, title: &str) -> Task {
        Task {
            number,
            title: title.to_owned(),
            path: PathBuf::from(format!("issues/{number:02}-task.md")),
            status: Status::ReadyForAgent,
            category: "feature".to_owned(),
            blocked_by: Vec::new(),
            branch: None,
            base: None,
            merged: None,
            pr: None,
            skipped: None,
            files: Vec::new(),
        }
    }

    /// A task whose branch the engine has recorded, the only kind whose diff
    /// resolves a branch. The name follows the worktree rules for its title.
    fn recorded(mut task: Task) -> Task {
        task.branch = Some(crate::worktree::branch_name(&task));
        task
    }

    /// Run one git command and return its stdout, failing the test on error.
    fn run_git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}
