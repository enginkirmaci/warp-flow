//! Garbage collection for engine-owned debris left by runs.
//!
//! A run owns the worktrees and branches it records on task files
//! (`.scratch/<slug>/issues/<NN>-*.md`'s `**Branch:**` line) and the
//! per-task gate proof cache under `<git-common-dir>/warp-flow-cache/gate-tree`.
//! Cleanup normally removes merged task debris at the end of a flow, but an
//! abandoned, held, failed or older run can leave it behind. This module
//! inspects the real records and lists what is there, whether it is safe to
//! remove and why.
//!
//! The rules are deliberately conservative:
//!
//! - Only recorded task branches (`agent/<NN>-<slug>` written on a task file)
//!   and the worktree folder at the branch's kit path are engine debris. A
//!   branch is never guessed from a task title and an unrecorded branch is
//!   never touched.
//! - A merged task (its file is `resolved` or records a `**Merged:**` commit)
//!   is a default-safe candidate when its run is neither actively driving nor
//!   holding its result. Held-result runs keep their merged debris until the
//!   result is approved (ADR-0021), so those items are listed but not
//!   selected by default.
//! - An unresolved/unmerged task may carry work that never landed. Its items
//!   are listed with `merged = false` and can only be removed when explicitly
//!   selected.
//! - A run that is running (its `run.md` says `running:` or a live driver
//!   holds the repository lock) keeps every item unselectable.
//! - Nothing is force-pushed; only local recorded branches are deleted with
//!   `git branch -D`, only worktrees under `<repo>/.worktrees/` are removed,
//!   and the main checkout and the issue folder are never targets.
//! - `dry_run` is strictly read-only: it writes no cache, log or file.
//! - A real clean appends what it removed to `<repo>/.scratch/gc-log.md`, the
//!   engine-owned gc record path.
//!
//! Worktree entries git already marks `prunable` (their folder is gone) are
//! safe repo-level maintenance; a folder under `<repo>/.worktrees/` that no
//! git entry and no task record names is listed but left alone for a person.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use serde::Serialize;
use warpui_kit_worktree as kit;

use crate::artifact::{Document, Issue, valid_task_branch};
use crate::lock;
use crate::worktree::{Repo, branch_exists, path_for_branch};
use crate::{Error, Result};

/// What a debris item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GcKind {
    /// A task worktree recorded on a task file (registered or a stale folder
    /// at the branch's kit path).
    TaskWorktree,
    /// A local task branch recorded on a task file.
    TaskBranch,
    /// A git worktree entry whose folder is already gone, prunable by git.
    PrunableWorktree,
    /// A folder under `.worktrees/` that neither git nor any task records.
    StaleWorktreeDir,
    /// One engine-owned gate proof/cache file under the shared git dir.
    GateCache,
}

impl GcKind {
    /// A stable word for a selector or a log line.
    pub fn key(self) -> &'static str {
        match self {
            Self::TaskWorktree => "task-worktree",
            Self::TaskBranch => "task-branch",
            Self::PrunableWorktree => "prunable-worktree",
            Self::StaleWorktreeDir => "stale-worktree-dir",
            Self::GateCache => "gate-cache",
        }
    }

    /// A human label for the item.
    pub fn label(self) -> &'static str {
        match self {
            Self::TaskWorktree => "task worktree",
            Self::TaskBranch => "task branch",
            Self::PrunableWorktree => "prunable worktree entry",
            Self::StaleWorktreeDir => "unrecorded worktree folder",
            Self::GateCache => "gate cache entry",
        }
    }
}

/// One piece of debris found in a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GcItem {
    /// Stable id for selection and reporting within this repository.
    pub id: String,
    /// What kind of debris this is.
    pub kind: GcKind,
    /// The repository root every path is relative to.
    pub repo: PathBuf,
    /// The issue folder name this item belongs to, when a task record names it.
    pub issue: Option<String>,
    /// The task number, when a task record names it.
    pub task: Option<u32>,
    /// The worktree or cache path, when the item is a path.
    pub path: Option<PathBuf>,
    /// The task branch, when the item names one.
    pub branch: Option<String>,
    /// For task items: whether the task is recorded merged/resolved.
    pub merged: Option<bool>,
    /// Whether a default clean selects this item.
    pub safe: bool,
    /// Whether an explicit selection may remove this item.
    pub selectable: bool,
    /// Why the item is safe or unsafe to remove, in plain words.
    pub reason: String,
}

impl GcItem {
    /// A human line naming the item for a list or a confirmation.
    pub fn describe(&self) -> String {
        let mut label = self.kind.label().to_owned();
        if let Some(issue) = &self.issue {
            label.push_str(&format!(" in `{issue}`"));
        }
        if let Some(task) = self.task {
            label.push_str(&format!(" task {task:02}"));
        }
        if let Some(branch) = &self.branch {
            label.push_str(&format!(" branch `{branch}`"));
        }
        if let Some(path) = &self.path {
            label.push_str(&format!(" at {}", path.display()));
        }
        label
    }
}

/// What [`collect`] found in a repository or issue scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GcReport {
    /// The repository root.
    pub repo: PathBuf,
    /// The single issue folder when the scan was scoped to one, else `None`.
    pub scope: Option<PathBuf>,
    /// Every debris item, deterministic order.
    pub items: Vec<GcItem>,
    /// Read problems that did not stop the scan (a malformed task folder, an
    /// unreadable run record, and so on).
    pub notes: Vec<String>,
}

impl GcReport {
    /// The items a clean with no explicit selection would remove.
    pub fn default_selection(&self) -> Vec<&GcItem> {
        self.items
            .iter()
            .filter(|item| item.safe && item.selectable)
            .collect()
    }
}

/// What one removal did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GcRemoved {
    /// The item id that was removed (or pruned).
    pub id: String,
    /// The kind of item.
    pub kind: GcKind,
    /// Issue folder, for task items.
    pub issue: Option<String>,
    /// Task number, for task items.
    pub task: Option<u32>,
    /// Path removed, when the item had one.
    pub path: Option<PathBuf>,
    /// Branch deleted, when the item had one.
    pub branch: Option<String>,
    /// What was done, in a short phrase.
    pub action: String,
}

impl GcRemoved {
    /// One markdown log line.
    pub fn line(&self) -> String {
        let mut line = format!("{} ", self.action);
        if let Some(issue) = &self.issue {
            line.push_str(&format!("issue `{issue}` "));
        }
        if let Some(task) = self.task {
            line.push_str(&format!("task {task:02} "));
        }
        if let Some(branch) = &self.branch {
            line.push_str(&format!("branch `{branch}` "));
        }
        if let Some(path) = &self.path {
            line.push_str(&format!("at {}", path.display()));
        }
        line.trim_end().to_owned()
    }
}

/// What [`clean`] would do or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GcOutcome {
    /// The repository root.
    pub repo: PathBuf,
    /// The single issue folder when the operation was scoped to one.
    pub scope: Option<PathBuf>,
    /// Whether this was a read-only dry run.
    pub dry_run: bool,
    /// The selected items (what a dry run would remove, or what a real clean
    /// attempted).
    pub planned: Vec<GcRemoved>,
    /// What was actually removed; empty on a dry run.
    pub removed: Vec<GcRemoved>,
    /// Failures, one sentence each; a failure never stops later items.
    pub failures: Vec<String>,
    /// The gc log the removal was recorded in, when one was written.
    pub log_path: Option<PathBuf>,
}

/// Where the gc log lives: `<repo>/.scratch/gc-log.md`.
pub fn log_path(repo_root: impl AsRef<Path>) -> PathBuf {
    repo_root.as_ref().join(".scratch").join("gc-log.md")
}

/// The repository and optional single issue folder a target names.
struct Scope {
    repo: Repo,
    issue: Option<PathBuf>,
}

/// Resolve a repo root or an issue folder under `.scratch/` to a scope.
fn resolve_scope(target: impl AsRef<Path>) -> Result<Scope> {
    let target = target.as_ref();
    let repo = Repo::open(target)?;
    let mut issue = None;
    if target.is_dir() {
        let canonical_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let scratch = repo.root.join(".scratch");
        let canonical_scratch = fs::canonicalize(&scratch).unwrap_or(scratch);
        if canonical_target.parent() == Some(canonical_scratch.as_path()) {
            issue = Some(canonical_target);
        }
    }
    Ok(Scope { repo, issue })
}

fn kit_error(action: &str, error: impl std::fmt::Display) -> Error {
    Error::Run(format!("could not {action}: {error}"))
}

fn git_failure_reason(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("git failed")
        .to_owned()
}

fn run_git(root: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    crate::process::hide_console(&mut command);
    command
        .output()
        .map_err(|error| Error::Run(format!("could not run git in {}: {error}", root.display())))
}

/// The shared git dir (`--git-common-dir`), resolved against the root.
fn git_common_dir(root: &Path) -> Result<PathBuf> {
    let output = run_git(root, &["rev-parse", "--git-common-dir"])?;
    if !output.status.success() {
        return Err(Error::Run(format!(
            "git could not find the git directory in {}: {}",
            root.display(),
            git_failure_reason(&output)
        )));
    }
    let dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    Ok(if dir.is_absolute() {
        dir
    } else {
        root.join(dir)
    })
}

/// The directory that holds the per-task gate proof cache files.
fn gate_cache_dir(repo: &Repo) -> Result<PathBuf> {
    Ok(git_common_dir(&repo.root)?
        .join("warp-flow-cache")
        .join("gate-tree"))
}

/// A `.scratch/` child is an issue folder when it holds one of the protocol's
/// files or its task directory.
fn is_issue_folder(dir: &Path) -> bool {
    dir.join("run.md").is_file()
        || dir.join("spec.md").is_file()
        || dir.join("issues").is_dir()
        || dir.join("questions").is_dir()
        || dir.join("repairs").is_dir()
        || crate::layout::pinned_workflow(dir).is_file()
}

/// The issue folders under `<repo>/.scratch/`, sorted by name.
fn issue_dirs(repo_root: &Path, only: Option<&Path>) -> Result<Vec<PathBuf>> {
    if let Some(only) = only {
        if !only.is_dir() {
            return Err(Error::Run(format!(
                "the issue folder {} does not exist",
                only.display()
            )));
        }
        return Ok(vec![only.to_path_buf()]);
    }
    let scratch = repo_root.join(".scratch");
    let read = match fs::read_dir(&scratch) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(&scratch, error)),
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for item in read {
        let item = item.map_err(|error| Error::io(&scratch, error))?;
        let path = item.path();
        if path.is_dir() && is_issue_folder(&path) {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Read the run record fields gc needs: whether it is active, held, and its
/// status word.
struct RunFacts {
    active: bool,
    held: bool,
}

fn run_facts(repo_root: &Path, issue: &Path, notes: &mut Vec<String>) -> RunFacts {
    let run_path = issue.join("run.md");
    let document = match Document::read(&run_path) {
        Ok(document) => Some(document),
        Err(error) if error.to_string().contains("io error") => {
            // A missing run.md is ordinary for an older or hand-made issue
            // folder; only report a read that failed for another reason.
            if run_path.exists() {
                notes.push(format!(
                    "{}: could not read the run record: {error}",
                    issue.display()
                ));
            }
            None
        }
        Err(error) => {
            notes.push(format!(
                "{}: could not read the run record: {error}",
                issue.display()
            ));
            None
        }
    };
    let status = document
        .as_ref()
        .and_then(|document| document.front.get("status"))
        .map(str::trim)
        .unwrap_or("");
    let held = document
        .as_ref()
        .and_then(|document| document.front.get("held_result"))
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
    let active = status == "running" || lock::run_driver(Some(repo_root), issue).is_some();
    RunFacts { active, held }
}

/// Whether `path` is strictly inside `<repo>/.worktrees/`.
fn under_worktrees(repo_root: &Path, path: &Path) -> bool {
    let root = repo_root.join(kit::WORKTREES_DIR);
    let root = fs::canonicalize(&root).unwrap_or(root);
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path.starts_with(&root) && path != root
}

fn tail_reason(extra: &str) -> String {
    if extra.is_empty() {
        String::new()
    } else {
        format!("; {extra}")
    }
}

/// The refusal when a worktree path is not one the engine may remove.
fn worktree_path_blocker(repo_root: &Path, path: &Path) -> Option<String> {
    let worktrees = repo_root.join(kit::WORKTREES_DIR);
    let Ok(relative) = path.strip_prefix(&repo_root) else {
        return Some(format!(
            "{} is outside the repository and is not this engine's debris",
            path.display()
        ));
    };
    if !relative.starts_with(kit::WORKTREES_DIR) || relative == Path::new(kit::WORKTREES_DIR) {
        return Some(format!(
            "{} is not under the repository's {}/ folder; leave it alone",
            path.display(),
            kit::WORKTREES_DIR
        ));
    }
    let _ = worktrees;
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Some(format!(
            "{} is a symlink, not a worktree folder; leave it alone",
            path.display()
        ));
    }
    None
}

/// Inspect a repository or one issue folder for engine-owned debris.
///
/// This is read-only: it runs no mutating git command and writes no file.
///
/// # Errors
///
/// [`Error::Run`] when the target is not a git repository or git cannot list
/// the worktrees; [`Error::Io`] when a scanned folder cannot be read.
pub fn collect(target: impl AsRef<Path>) -> Result<GcReport> {
    let scope = resolve_scope(target)?;
    collect_scoped(&scope.repo, scope.issue.as_deref())
}

fn collect_scoped(repo: &Repo, issue_scope: Option<&Path>) -> Result<GcReport> {
    let repo_root = &repo.root;
    let worktrees = kit::list(repo_root).map_err(|error| kit_error("list the worktrees", error))?;
    let issues = issue_dirs(repo_root, issue_scope)?;
    let mut notes = Vec::new();
    let mut items = Vec::new();
    // Paths that belong to a recorded task worktree: the repo-level stale
    // folder scan must not report them a second time.
    let mut recorded_worktree_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut prunable_listed: BTreeSet<PathBuf> = BTreeSet::new();

    for issue in &issues {
        let issue_name = issue
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| issue.display().to_string());
        let facts = run_facts(repo_root, issue, &mut notes);
        let issue_file = match Issue::open(issue) {
            Ok(issue_file) => issue_file,
            Err(error) => {
                notes.push(format!(
                    "{}: could not read its tasks: {error}",
                    issue.display()
                ));
                continue;
            }
        };
        for task in issue_file.tasks() {
            let Some(branch) = task.branch.as_deref() else {
                continue;
            };
            if !valid_task_branch(task.number, branch) {
                notes.push(format!(
                    "{} task {:02}: recorded branch `{branch}` is not an engine task branch; left alone",
                    issue.display(),
                    task.number
                ));
                continue;
            }
            let branch_present = match branch_exists(repo, branch) {
                Ok(present) => present,
                Err(error) => {
                    notes.push(format!(
                        "{} task {:02}: could not check branch `{branch}`: {error}",
                        issue.display(),
                        task.number
                    ));
                    false
                }
            };
            let merged = task.merged.is_some() || task.status.is_resolved();

            // The worktree: a live git entry on the recorded branch, or a
            // stale folder at the branch's own kit path.
            let registered = worktrees
                .iter()
                .find(|entry| !entry.main && entry.branch.as_deref() == Some(branch));
            let expected = path_for_branch(repo_root, branch);
            if let Some(entry) = registered
                && entry.prunable
            {
                // Git already knows the folder is gone. In a repo-wide scan
                // the repo-level prune item handles the admin record; in an
                // issue scope list that one stale entry for this recorded
                // branch so cleaning the issue can prune it before deleting
                // the branch.
                if issue_scope.is_some() && prunable_listed.insert(entry.path.clone()) {
                    let selectable = !entry.locked;
                    items.push(GcItem {
                        id: format!("prune:{}", entry.path.display()),
                        kind: GcKind::PrunableWorktree,
                        repo: repo_root.clone(),
                        issue: Some(issue_name.clone()),
                        task: Some(task.number),
                        path: Some(entry.path.clone()),
                        branch: entry.branch.clone(),
                        merged: Some(merged),
                        safe: selectable && merged && !facts.active && !facts.held,
                        selectable: selectable && !facts.active,
                        reason: if entry.locked {
                            "the worktree entry is locked; unlock it before pruning".to_owned()
                        } else if facts.active {
                            "its run is running; stop the run before cleaning its task debris"
                                .to_owned()
                        } else {
                            "the worktree folder is gone and git still lists the entry as prunable; \
                             git worktree prune drops every prunable entry"
                                .to_owned()
                        },
                    });
                }
            } else if let Some(entry) = registered {
                recorded_worktree_paths.insert(entry.path.clone());
                let outside = worktree_path_blocker(repo_root, &entry.path);
                let selectable = !facts.active && outside.is_none();
                let safe = selectable && !facts.held && merged;
                let reason = task_reason(
                    task,
                    merged,
                    &facts,
                    outside.as_deref().or_else(|| {
                        if under_worktrees(repo_root, &entry.path) {
                            None
                        } else {
                            Some("the worktree is not under the repository's .worktrees folder")
                        }
                    }),
                );
                items.push(GcItem {
                    id: format!("worktree:{issue_name}:{:02}", task.number),
                    kind: GcKind::TaskWorktree,
                    repo: repo_root.clone(),
                    issue: Some(issue_name.clone()),
                    task: Some(task.number),
                    path: Some(entry.path.clone()),
                    branch: Some(branch.to_owned()),
                    merged: Some(merged),
                    safe,
                    selectable,
                    reason,
                });
            } else if expected.exists() {
                recorded_worktree_paths.insert(expected.clone());
                let outside = worktree_path_blocker(repo_root, &expected);
                let selectable = !facts.active && outside.is_none();
                let safe = selectable && !facts.held && merged;
                let reason = task_reason(
                    task,
                    merged,
                    &facts,
                    outside.as_deref().or(Some(
                        "the folder is not registered by git; removing it discards the stale copy",
                    )),
                );
                items.push(GcItem {
                    id: format!("worktree:{issue_name}:{:02}", task.number),
                    kind: GcKind::TaskWorktree,
                    repo: repo_root.clone(),
                    issue: Some(issue_name.clone()),
                    task: Some(task.number),
                    path: Some(expected),
                    branch: Some(branch.to_owned()),
                    merged: Some(merged),
                    safe,
                    selectable,
                    reason,
                });
            }

            if branch_present {
                // A branch checked out in the main checkout or outside the
                // task worktrees is not the engine's to delete.
                let checkout_blocker = worktrees
                    .iter()
                    .filter(|entry| entry.branch.as_deref() == Some(branch))
                    .find_map(|entry| {
                        if entry.main {
                            Some(format!(
                                "branch `{branch}` is checked out in the main checkout"
                            ))
                        } else if !under_worktrees(repo_root, &entry.path) {
                            Some(format!(
                                "branch `{branch}` is checked out at {}, outside this repository's task worktrees",
                                entry.path.display()
                            ))
                        } else {
                            None
                        }
                    });
                let attached_in_task_worktree = worktrees.iter().any(|entry| {
                    !entry.main
                        && !entry.prunable
                        && entry.branch.as_deref() == Some(branch)
                        && under_worktrees(repo_root, &entry.path)
                });
                let selectable = !facts.active && checkout_blocker.is_none();
                let safe = selectable && !facts.held && merged;
                let mut reason = task_reason(task, merged, &facts, checkout_blocker.as_deref());
                if attached_in_task_worktree && selectable && !reason.contains("select") {
                    reason.push_str("; select its task worktree too before deleting the branch");
                }
                items.push(GcItem {
                    id: format!("branch:{issue_name}:{:02}", task.number),
                    kind: GcKind::TaskBranch,
                    repo: repo_root.clone(),
                    issue: Some(issue_name.clone()),
                    task: Some(task.number),
                    path: None,
                    branch: Some(branch.to_owned()),
                    merged: Some(merged),
                    safe,
                    selectable,
                    reason,
                });
            }
        }
    }

    if issue_scope.is_none() {
        // Prunable worktree entries: git knows the folder is gone.
        for entry in worktrees
            .iter()
            .filter(|entry| !entry.main && entry.prunable)
        {
            let selectable = !entry.locked;
            items.push(GcItem {
                id: format!("prune:{}", entry.path.display()),
                kind: GcKind::PrunableWorktree,
                repo: repo_root.clone(),
                issue: None,
                task: None,
                path: Some(entry.path.clone()),
                branch: entry.branch.clone(),
                merged: None,
                safe: selectable,
                selectable,
                reason: if entry.locked {
                    "the worktree entry is locked; unlock it before pruning".to_owned()
                } else {
                    "the worktree folder is gone and git still lists the entry as prunable"
                        .to_owned()
                },
            });
        }

        // Unrecorded folders under `.worktrees/`: leave them for a person.
        let worktrees_dir = repo_root.join(kit::WORKTREES_DIR);
        let mut unrecorded = Vec::new();
        if let Ok(read) = fs::read_dir(&worktrees_dir) {
            for entry in read.flatten() {
                let path = entry.path();
                let known = worktrees.iter().any(|worktree| worktree.path == path)
                    || recorded_worktree_paths.contains(&path);
                if !known {
                    unrecorded.push(path);
                }
            }
        }
        unrecorded.sort();
        for path in unrecorded {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            items.push(GcItem {
                id: format!("dir:{name}"),
                kind: GcKind::StaleWorktreeDir,
                repo: repo_root.clone(),
                issue: None,
                task: None,
                path: Some(path),
                branch: None,
                merged: None,
                safe: false,
                selectable: false,
                reason: "the folder is not registered by git and no task file records it; \
                         inspect it before removing it yourself"
                    .to_owned(),
            });
        }

        // Engine-owned gate proof cache files.
        if let Ok(cache_dir) = gate_cache_dir(repo) {
            let mut files: Vec<PathBuf> = match fs::read_dir(&cache_dir) {
                Ok(read) => read.flatten().map(|entry| entry.path()).collect(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => {
                    notes.push(format!(
                        "{}: could not read the gate cache: {error}",
                        cache_dir.display()
                    ));
                    Vec::new()
                }
            };
            files.sort();
            for path in files {
                let Some(name) = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                else {
                    continue;
                };
                if path.is_dir() {
                    continue;
                }
                items.push(GcItem {
                    id: format!("cache:{name}"),
                    kind: GcKind::GateCache,
                    repo: repo_root.clone(),
                    issue: None,
                    task: None,
                    path: Some(path),
                    branch: None,
                    merged: None,
                    safe: true,
                    selectable: true,
                    reason: "an engine-owned gate proof cache file; without it the next merge \
                             reruns the gates instead of trusting a stale proof"
                        .to_owned(),
                });
            }
        }
    }

    Ok(GcReport {
        repo: repo_root.clone(),
        scope: issue_scope.map(Path::to_path_buf),
        items,
        notes,
    })
}

/// The plain reason for a task item, according to its recorded state.
fn task_reason(task: &crate::Task, merged: bool, facts: &RunFacts, extra: Option<&str>) -> String {
    let mut reason = if facts.active {
        "its run is running; stop the run before cleaning its task debris".to_owned()
    } else if facts.held && merged {
        "the run result is held; cleanup waits for the result to be approved, so this merged \
         debris is removed only when selected explicitly"
            .to_owned()
    } else if facts.held {
        format!(
            "the run result is held and task {:02} is {} (not merged); select it explicitly to \
             remove possible unmerged work",
            task.number, task.status
        )
    } else if merged {
        format!(
            "task {:02} is {} and records its merge; the engine's cleanup removes its worktree \
             (forced) and deletes its recorded branch",
            task.number, task.status
        )
    } else {
        format!(
            "task {:02} is {} (not merged); its branch may carry unmerged work, so select it \
             explicitly to remove it",
            task.number, task.status
        )
    };
    if let Some(extra) = extra {
        reason.push_str(&tail_reason(extra));
    }
    reason
}

/// Select items from a report for a dry run or clean.
fn choose(report: &GcReport, selection: Option<&[String]>) -> Result<Vec<GcItem>> {
    match selection {
        None => Ok(report.default_selection().into_iter().cloned().collect()),
        Some(ids) => {
            let mut chosen = Vec::new();
            let mut seen = BTreeSet::new();
            for id in ids {
                if !seen.insert(id.as_str()) {
                    continue;
                }
                let Some(item) = report.items.iter().find(|item| &item.id == id) else {
                    return Err(Error::Run(format!(
                        "no debris item `{id}` in the current scan; rescan before cleaning"
                    )));
                };
                if !item.selectable {
                    return Err(Error::Run(format!(
                        "debris item `{id}` cannot be cleaned: {}",
                        item.reason
                    )));
                }
                chosen.push(item.clone());
            }
            // `git worktree prune` removes every prunable entry, so a
            // selection that includes one prunable entry must include all of
            // them; never prune an entry the caller did not select.
            let prunable_ids: Vec<&String> = report
                .items
                .iter()
                .filter(|item| item.kind == GcKind::PrunableWorktree)
                .map(|item| &item.id)
                .collect();
            if chosen
                .iter()
                .any(|item| item.kind == GcKind::PrunableWorktree)
            {
                let missing: Vec<&str> = prunable_ids
                    .iter()
                    .map(|id| id.as_str())
                    .filter(|id| !chosen.iter().any(|item| item.id == *id))
                    .collect();
                if !missing.is_empty() {
                    return Err(Error::Run(format!(
                        "git worktree prune removes every prunable entry; select all {} prunable \
                         entries or none (missing: {})",
                        prunable_ids.len(),
                        missing.join(", ")
                    )));
                }
            }
            // A branch whose task worktree is still attached can only be
            // deleted after its worktree goes; require both to be selected
            // rather than silently removing an unselected item.
            for item in &chosen {
                if item.kind != GcKind::TaskBranch {
                    continue;
                }
                let Some(branch) = &item.branch else {
                    continue;
                };
                let attached = report.items.iter().any(|other| {
                    other.kind == GcKind::TaskWorktree
                        && other.issue == item.issue
                        && other.task == item.task
                        && other.branch.as_deref() == Some(branch.as_str())
                        && other.selectable
                });
                if attached
                    && !chosen.iter().any(|other| {
                        other.kind == GcKind::TaskWorktree
                            && other.issue == item.issue
                            && other.task == item.task
                    })
                {
                    return Err(Error::Run(format!(
                        "cannot delete task branch `{branch}` while its worktree still exists; \
                         select its task worktree item too"
                    )));
                }
            }
            Ok(chosen)
        }
    }
}

/// Clean selected engine-owned debris, or report what a clean would remove
/// when `dry_run` is true.
///
/// `selection` names item ids from [`collect`]; `None` selects every item
/// marked safe. A dry run performs no mutation and writes no log. A real clean
/// removes worktrees before branches, prunes stale entries, removes selected
/// gate cache files, and appends what it removed to
/// [`log_path`] (`<repo>/.scratch/gc-log.md`).
///
/// # Errors
///
/// Refuses an unknown or unselectable id, a branch selected without its
/// attached worktree, or a target that cannot be scanned. Individual removal
/// failures are reported in [`GcOutcome::failures`] instead of stopping later
/// items.
pub fn clean(
    target: impl AsRef<Path>,
    selection: Option<&[String]>,
    dry_run: bool,
) -> Result<GcOutcome> {
    let scope = resolve_scope(target)?;
    let report = collect_scoped(&scope.repo, scope.issue.as_deref())?;
    let chosen = choose(&report, selection)?;
    let planned: Vec<GcRemoved> = chosen
        .iter()
        .map(|item| GcRemoved {
            id: item.id.clone(),
            kind: item.kind,
            issue: item.issue.clone(),
            task: item.task,
            path: item.path.clone(),
            branch: item.branch.clone(),
            action: "remove".to_owned(),
        })
        .collect();
    if dry_run {
        return Ok(GcOutcome {
            repo: scope.repo.root.clone(),
            scope: scope.issue.clone(),
            dry_run: true,
            planned,
            removed: Vec::new(),
            failures: Vec::new(),
            log_path: None,
        });
    }

    let mut removed = Vec::new();
    let mut failures = Vec::new();
    let selected: BTreeSet<&str> = chosen.iter().map(|item| item.id.as_str()).collect();

    // Pass 1: worktrees and stale folders.
    for item in &chosen {
        if item.kind != GcKind::TaskWorktree {
            continue;
        }
        let Some(path) = &item.path else {
            continue;
        };
        if let Some(blocker) = worktree_path_blocker(&scope.repo.root, path) {
            failures.push(format!("{}: {blocker}", item.id));
            continue;
        }
        let registered = match kit::list(&scope.repo.root) {
            Ok(entries) => entries
                .into_iter()
                .find(|entry| !entry.main && entry.path == *path),
            Err(error) => {
                failures.push(format!("{}: could not list worktrees: {error}", item.id));
                continue;
            }
        };
        let result = match registered {
            Some(entry) if !entry.prunable => kit::remove(&scope.repo.root, path, true)
                .map_err(|error| format!("could not remove worktree: {error}")),
            Some(_) => Ok(()),
            None if path.exists() => fs::remove_dir_all(path)
                .map_err(|error| format!("could not remove stale worktree folder: {error}")),
            None => Ok(()),
        };
        match result {
            Ok(()) => removed.push(GcRemoved {
                id: item.id.clone(),
                kind: item.kind,
                issue: item.issue.clone(),
                task: item.task,
                path: item.path.clone(),
                branch: item.branch.clone(),
                action: "removed task worktree".to_owned(),
            }),
            Err(error) => failures.push(format!("{}: {error}", item.id)),
        }
    }

    // Pass 2: prune stale worktree admin entries when any prune item was
    // selected. `git worktree prune` removes every prunable entry, so record
    // each entry that actually went.
    let prune_selected = chosen
        .iter()
        .any(|item| item.kind == GcKind::PrunableWorktree);
    if prune_selected {
        let before = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::PrunableWorktree)
            .cloned()
            .collect::<Vec<_>>();
        match kit::prune(&scope.repo.root) {
            Ok(_) => {
                let after = match kit::list(&scope.repo.root) {
                    Ok(entries) => entries,
                    Err(_) => Vec::new(),
                };
                let remaining: BTreeSet<PathBuf> =
                    after.iter().map(|entry| entry.path.clone()).collect();
                for item in before {
                    let gone = item
                        .path
                        .as_ref()
                        .is_some_and(|path| !remaining.contains(path));
                    if gone || selected.contains(item.id.as_str()) {
                        removed.push(GcRemoved {
                            id: item.id.clone(),
                            kind: item.kind,
                            issue: None,
                            task: None,
                            path: item.path.clone(),
                            branch: item.branch.clone(),
                            action: "pruned stale worktree entry".to_owned(),
                        });
                    }
                }
            }
            Err(error) => failures.push(format!("prune: {error}")),
        }
    }

    // Pass 3: recorded task branches, after their worktrees are gone.
    for item in &chosen {
        if item.kind != GcKind::TaskBranch {
            continue;
        }
        let Some(branch) = &item.branch else {
            continue;
        };
        let Some(task) = item.task else {
            continue;
        };
        if !valid_task_branch(task, branch) || branch == "main" || branch == "master" {
            failures.push(format!(
                "{}: branch `{branch}` is not an engine task branch; left alone",
                item.id
            ));
            continue;
        }
        let still_attached = match kit::list(&scope.repo.root) {
            Ok(entries) => entries.into_iter().any(|entry| {
                !entry.prunable
                    && entry.branch.as_deref() == Some(branch.as_str())
                    && (entry.main || under_worktrees(&scope.repo.root, &entry.path))
            }),
            Err(error) => {
                failures.push(format!("{}: could not list worktrees: {error}", item.id));
                continue;
            }
        };
        if still_attached {
            failures.push(format!(
                "{}: branch `{branch}` is still checked out in a worktree; remove that worktree first",
                item.id
            ));
            continue;
        }
        let output = match run_git(&scope.repo.root, &["branch", "-D", "--", branch]) {
            Ok(output) => output,
            Err(error) => {
                failures.push(format!("{}: {error}", item.id));
                continue;
            }
        };
        if !output.status.success() {
            failures.push(format!(
                "{}: git could not delete branch `{branch}`: {}",
                item.id,
                git_failure_reason(&output)
            ));
            continue;
        }
        removed.push(GcRemoved {
            id: item.id.clone(),
            kind: item.kind,
            issue: item.issue.clone(),
            task: item.task,
            path: None,
            branch: Some(branch.clone()),
            action: "deleted task branch".to_owned(),
        });
    }

    // Pass 4: gate cache files.
    for item in &chosen {
        if item.kind != GcKind::GateCache {
            continue;
        }
        let Some(path) = &item.path else {
            continue;
        };
        let allowed = gate_cache_dir(&scope.repo)
            .ok()
            .is_some_and(|dir| path.parent() == Some(dir.as_path()));
        if !allowed {
            failures.push(format!(
                "{}: {} is not inside the gate cache folder; left alone",
                item.id,
                path.display()
            ));
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => removed.push(GcRemoved {
                id: item.id.clone(),
                kind: item.kind,
                issue: None,
                task: None,
                path: Some(path.clone()),
                branch: None,
                action: "removed gate cache entry".to_owned(),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => failures.push(format!(
                "{}: could not remove gate cache file {}: {error}",
                item.id,
                path.display()
            )),
        }
    }
    // Remove the now-empty gate cache directory when it is empty.
    if let Ok(dir) = gate_cache_dir(&scope.repo)
        && fs::read_dir(&dir).is_ok_and(|mut read| read.next().is_none())
    {
        let _ = fs::remove_dir(&dir);
    }

    let mut log_path_out = None;
    if !removed.is_empty() || !failures.is_empty() {
        match append_log(
            &scope.repo.root,
            scope.issue.as_deref(),
            &removed,
            &failures,
        ) {
            Ok(path) => log_path_out = Some(path),
            Err(error) => failures.push(format!("could not write the gc log: {error}")),
        }
    }

    Ok(GcOutcome {
        repo: scope.repo.root.clone(),
        scope: scope.issue.clone(),
        dry_run: false,
        planned,
        removed,
        failures,
        log_path: log_path_out,
    })
}

/// Append one clean operation to `<repo>/.scratch/gc-log.md`.
fn append_log(
    repo_root: &Path,
    scope: Option<&Path>,
    removed: &[GcRemoved],
    failures: &[String],
) -> Result<PathBuf> {
    let path = log_path(repo_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
    }
    let existed = path.exists();
    let mut text = String::new();
    if !existed {
        text.push_str("# warp-flow gc log\n\n");
    }
    let where_ = match scope {
        Some(issue) => format!("issue `{}`", issue.display()),
        None => format!("repository `{}`", repo_root.display()),
    };
    text.push_str(&format!(
        "## gc {} — {where_}\n\n",
        crate::run::timestamp(SystemTime::now())
    ));
    for item in removed {
        text.push_str(&format!("- {}\n", item.line()));
    }
    for failure in failures {
        text.push_str(&format!("- failed: {failure}\n"));
    }
    text.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| Error::io(&path, error))?;
    file.write_all(text.as_bytes())
        .map_err(|error| Error::io(&path, error))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::process::Stdio;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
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

    fn seed_repo(root: &Path) -> Repo {
        fs::create_dir_all(root).expect("repo folder");
        git(root, &["init", "--initial-branch=main", "--quiet"]);
        git(root, &["config", "user.email", "probe@example.com"]);
        git(root, &["config", "user.name", "GC Probe"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        fs::write(root.join("README.md"), "probe\n").expect("readme");
        git(root, &["add", "-A"]);
        git(root, &["commit", "--quiet", "-m", "init"]);
        Repo::open(root).expect("repo opens")
    }

    fn task_text(number: u32, title: &str, status: &str, branch: &str) -> String {
        format!(
            "# {number:02}: {title}\n\n**Status:** {status}\n**Category:** enhancement\n\
             **Blocked by:** None\n**Branch:** {branch}\n\n## What to build\n\nDo it.\n"
        )
    }

    fn write_issue(root: &Path, issue: &str, tasks: &[(u32, &str, &str, &str)]) {
        let dir = root.join(".scratch").join(issue).join("issues");
        fs::create_dir_all(&dir).expect("issues folder");
        for (number, title, status, branch) in tasks {
            fs::write(
                dir.join(format!("{number:02}-task.md")),
                task_text(*number, title, status, branch),
            )
            .expect("task file");
        }
    }

    fn worktree(root: &Path, branch: &str) -> PathBuf {
        kit::create(root, branch)
            .unwrap_or_else(|error| panic!("create {branch}: {error}"))
            .path
    }

    fn branch_exists_now(root: &Path, branch: &str) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .status()
            .expect("git runs")
            .success()
    }

    #[test]
    fn collect_lists_recorded_merged_and_unmerged_debris_and_is_read_only() {
        let dir = TempDir::new();
        let root = dir.path();
        let repo = seed_repo(root);
        let merged_tree = worktree(root, "agent/01-first");
        let open_tree = worktree(root, "agent/02-second");
        // Commit work on the unmerged task branch.
        fs::write(open_tree.join("work.txt"), "unmerged\n").expect("file");
        git(&open_tree, &["add", "-A"]);
        git(&open_tree, &["commit", "--quiet", "-m", "work"]);
        write_issue(
            root,
            "alpha",
            &[
                (1, "First", "resolved", "agent/01-first"),
                (2, "Second", "ready-for-agent", "agent/02-second"),
            ],
        );
        fs::create_dir_all(root.join(".scratch/alpha")).expect("issue");
        fs::create_dir_all(root.join(".git/warp-flow-cache/gate-tree")).expect("cache");
        fs::write(root.join(".git/warp-flow-cache/gate-tree/task-01"), "proof").expect("proof");
        let cache_before =
            fs::read(root.join(".git/warp-flow-cache/gate-tree/task-01")).expect("cache");

        let report = collect(root).expect("collect");
        assert_eq!(report.repo, repo.root);
        assert!(report.scope.is_none());
        let worktree_items: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::TaskWorktree)
            .collect();
        assert_eq!(worktree_items.len(), 2, "{:?}", report.items);
        let first = worktree_items
            .iter()
            .find(|item| item.task == Some(1))
            .expect("task 1 worktree");
        assert_eq!(first.id, "worktree:alpha:01");
        assert_eq!(first.issue.as_deref(), Some("alpha"));
        assert_eq!(first.merged, Some(true));
        assert!(first.safe && first.selectable, "{first:?}");
        assert_eq!(first.branch.as_deref(), Some("agent/01-first"));
        assert_eq!(first.path.as_deref(), Some(merged_tree.as_path()));
        let second = worktree_items
            .iter()
            .find(|item| item.task == Some(2))
            .expect("task 2 worktree");
        assert_eq!(second.id, "worktree:alpha:02");
        assert_eq!(second.merged, Some(false));
        assert!(!second.safe, "unmerged work is not selected by default");
        assert!(second.selectable, "but it can be selected explicitly");
        assert!(second.reason.contains("not merged"), "{}", second.reason);

        let branch_items: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::TaskBranch)
            .collect();
        assert_eq!(branch_items.len(), 2);
        let first_branch = branch_items
            .iter()
            .find(|item| item.task == Some(1))
            .expect("task 1 branch");
        assert!(first_branch.safe && first_branch.selectable);
        let second_branch = branch_items
            .iter()
            .find(|item| item.task == Some(2))
            .expect("task 2 branch");
        assert!(!second_branch.safe && second_branch.selectable);

        let cache_items: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::GateCache)
            .collect();
        assert_eq!(cache_items.len(), 1);
        assert_eq!(cache_items[0].id, "cache:task-01");
        assert!(cache_items[0].safe && cache_items[0].selectable);

        // A dry run mutates nothing: no worktree, branch, cache, log or issue
        // record changes.
        let plan = clean(root, None, true).expect("dry run");
        assert!(plan.dry_run);
        assert!(plan.removed.is_empty());
        assert!(plan.log_path.is_none());
        assert_eq!(
            plan.planned.len(),
            3,
            "task 1 worktree+branch and gate cache"
        );
        assert!(merged_tree.exists());
        assert!(open_tree.exists());
        assert!(branch_exists_now(root, "agent/02-second"));
        assert_eq!(
            fs::read(root.join(".git/warp-flow-cache/gate-tree/task-01")).expect("cache"),
            cache_before
        );
        assert!(!log_path(root).exists(), "a dry run writes no log");
    }

    #[test]
    fn clean_removes_only_safe_debris_by_default_and_logs_what_it_removed() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let merged_tree = worktree(root, "agent/01-first");
        let open_tree = worktree(root, "agent/02-second");
        write_issue(
            root,
            "alpha",
            &[
                (1, "First", "resolved", "agent/01-first"),
                (2, "Second", "ready-for-agent", "agent/02-second"),
            ],
        );
        fs::create_dir_all(root.join(".git/warp-flow-cache/gate-tree")).expect("cache");
        fs::write(root.join(".git/warp-flow-cache/gate-tree/task-02"), "proof").expect("proof");
        // A user branch that no task records must never be touched.
        git(root, &["branch", "feature/user-work"]);

        let outcome = clean(root, None, false).expect("clean");
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!outcome.dry_run);
        let removed_ids: Vec<&str> = outcome
            .removed
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert!(
            removed_ids.contains(&"worktree:alpha:01"),
            "{removed_ids:?}"
        );
        assert!(removed_ids.contains(&"branch:alpha:01"), "{removed_ids:?}");
        assert!(removed_ids.contains(&"cache:task-02"), "{removed_ids:?}");
        assert!(!merged_tree.exists(), "the merged worktree is removed");
        assert!(!branch_exists_now(root, "agent/01-first"));
        assert!(
            open_tree.exists(),
            "the unmerged worktree is kept by default"
        );
        assert!(branch_exists_now(root, "agent/02-second"));
        assert!(branch_exists_now(root, "feature/user-work"));
        assert!(!root.join(".git/warp-flow-cache/gate-tree/task-02").exists());

        let log = fs::read_to_string(log_path(root)).expect("gc log");
        assert!(log.contains("removed task worktree"), "{log}");
        assert!(log.contains("agent/01-first"), "{log}");
        assert!(log.contains("removed gate cache entry"), "{log}");
        assert!(!log.contains("agent/02-second"), "{log}");
        assert_eq!(outcome.log_path.as_deref(), Some(log_path(root).as_path()));

        // The unmerged item can be removed when selected explicitly.
        let report = collect(root).expect("collect");
        let ids: Vec<String> = report
            .items
            .iter()
            .filter(|item| item.task == Some(2))
            .map(|item| item.id.clone())
            .collect();
        assert_eq!(ids.len(), 2, "{:?}", report.items);
        let outcome = clean(root, Some(&ids), false).expect("explicit clean");
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!open_tree.exists());
        assert!(!branch_exists_now(root, "agent/02-second"));
        assert!(branch_exists_now(root, "feature/user-work"));
        let log = fs::read_to_string(log_path(root)).expect("gc log");
        assert!(log.contains("agent/02-second"), "{log}");
    }

    #[test]
    fn a_held_result_keeps_merged_debris_unless_selected_explicitly() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let tree = worktree(root, "agent/01-first");
        write_issue(root, "held", &[(1, "First", "resolved", "agent/01-first")]);
        fs::write(
            root.join(".scratch/held/run.md"),
            "---\nstatus: blocked\nheld_result: true\n---\n",
        )
        .expect("run.md");

        let report = collect(root).expect("collect");
        let worktree_item = report
            .items
            .iter()
            .find(|item| item.kind == GcKind::TaskWorktree)
            .expect("worktree item");
        assert!(
            !worktree_item.safe,
            "held debris is not selected by default"
        );
        assert!(
            worktree_item.selectable,
            "but explicit selection can remove it"
        );
        assert!(
            worktree_item.reason.contains("held"),
            "{}",
            worktree_item.reason
        );

        let outcome = clean(root, None, false).expect("default clean");
        assert!(outcome.removed.is_empty(), "{:?}", outcome.removed);
        assert!(tree.exists());
        assert!(branch_exists_now(root, "agent/01-first"));

        let ids: Vec<String> = report
            .items
            .iter()
            .filter(|item| item.task == Some(1))
            .map(|item| item.id.clone())
            .collect();
        let outcome = clean(root, Some(&ids), false).expect("explicit clean");
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!tree.exists());
        assert!(!branch_exists_now(root, "agent/01-first"));
    }

    #[test]
    fn a_running_run_makes_its_task_items_unselectable() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let tree = worktree(root, "agent/01-first");
        write_issue(
            root,
            "running",
            &[(1, "First", "resolved", "agent/01-first")],
        );
        fs::write(
            root.join(".scratch/running/run.md"),
            "---\nstatus: running\n---\n",
        )
        .expect("run.md");

        let report = collect(root).expect("collect");
        let items: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.task == Some(1))
            .collect();
        assert_eq!(items.len(), 2);
        for item in &items {
            assert!(!item.safe && !item.selectable, "{item:?}");
            assert!(item.reason.contains("running"), "{}", item.reason);
        }
        let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
        let error = clean(root, Some(&ids), false).expect_err("selected running item refused");
        assert!(error.to_string().contains("running"), "{error}");
        let outcome = clean(root, None, false).expect("default clean");
        assert!(outcome.removed.is_empty());
        assert!(tree.exists());
        assert!(branch_exists_now(root, "agent/01-first"));
    }

    #[test]
    fn selecting_a_branch_while_its_worktree_remains_is_refused_before_mutation() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let tree = worktree(root, "agent/01-first");
        write_issue(root, "alpha", &[(1, "First", "resolved", "agent/01-first")]);
        let report = collect(root).expect("collect");
        let branch_id = report
            .items
            .iter()
            .find(|item| item.kind == GcKind::TaskBranch)
            .expect("branch item")
            .id
            .clone();
        let error = clean(root, Some(&[branch_id]), false)
            .expect_err("branch alone while worktree exists is refused");
        assert!(error.to_string().contains("worktree"), "{error}");
        assert!(tree.exists());
        assert!(branch_exists_now(root, "agent/01-first"));
    }

    #[test]
    fn prunable_worktrees_and_unrecorded_folders_are_told_apart() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let gone_tree = worktree(root, "agent/01-gone");
        // Delete the folder behind git's back: git now lists a prunable entry.
        fs::remove_dir_all(&gone_tree).expect("delete folder");
        let loose = root.join(".worktrees/loose-folder");
        fs::create_dir_all(&loose).expect("loose folder");
        fs::write(loose.join("notes.txt"), "not the engine's to remove").expect("loose file");

        let report = collect(root).expect("collect");
        let prunable: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::PrunableWorktree)
            .collect();
        assert_eq!(prunable.len(), 1, "{:?}", report.items);
        assert!(prunable[0].safe && prunable[0].selectable);
        assert_eq!(prunable[0].branch.as_deref(), Some("agent/01-gone"));
        let stale: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::StaleWorktreeDir)
            .collect();
        assert_eq!(stale.len(), 1, "{:?}", report.items);
        assert!(!stale[0].safe && !stale[0].selectable);
        assert_eq!(stale[0].id, "dir:loose-folder");

        let outcome = clean(root, None, false).expect("clean");
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(
            outcome
                .removed
                .iter()
                .any(|item| item.kind == GcKind::PrunableWorktree)
        );
        let listed = kit::list(root).expect("list");
        assert!(
            listed
                .iter()
                .all(|entry| entry.branch.as_deref() != Some("agent/01-gone")),
            "the prunable admin entry is gone"
        );
        assert!(
            loose.join("notes.txt").exists(),
            "the loose folder is untouched"
        );

        let error = clean(root, Some(&["dir:loose-folder".to_owned()]), false)
            .expect_err("an unrecorded folder cannot be selected");
        assert!(error.to_string().contains("cannot be cleaned"), "{error}");
        assert!(loose.join("notes.txt").exists());
    }

    #[test]
    fn a_recorded_branch_with_a_prunable_worktree_can_be_deleted_and_partial_prune_is_refused() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let gone = worktree(root, "agent/01-first");
        let second = worktree(root, "agent/02-second");
        fs::remove_dir_all(&gone).expect("delete first folder");
        fs::remove_dir_all(&second).expect("delete second folder");
        write_issue(
            root,
            "alpha",
            &[
                (1, "First", "resolved", "agent/01-first"),
                (2, "Second", "resolved", "agent/02-second"),
            ],
        );
        let report = collect(root).expect("collect");
        let prunable: Vec<&GcItem> = report
            .items
            .iter()
            .filter(|item| item.kind == GcKind::PrunableWorktree)
            .collect();
        assert_eq!(prunable.len(), 2, "{:?}", report.items);
        let one = vec![prunable[0].id.clone()];
        let error = clean(root, Some(&one), false).expect_err("partial prune selection is refused");
        assert!(error.to_string().contains("select all 2"), "{error}");
        assert_eq!(
            kit::list(root)
                .expect("list")
                .iter()
                .filter(|entry| entry.prunable)
                .count(),
            2,
            "nothing is pruned when the selection is refused"
        );

        // Default clean selects both prunable entries and both branches; the
        // prunable registration never blocks deleting the recorded branch.
        let outcome = clean(root, None, false).expect("default clean");
        assert!(
            outcome.failures.is_empty(),
            "prunable entries must not look checked out: {:?}",
            outcome.failures
        );
        assert!(!branch_exists_now(root, "agent/01-first"));
        assert!(!branch_exists_now(root, "agent/02-second"));
        assert!(
            kit::list(root)
                .expect("list")
                .iter()
                .all(|entry| entry.main || !entry.prunable),
            "the prunable entries were pruned"
        );
    }

    #[test]
    fn an_issue_scope_lists_and_cleans_its_own_prunable_task_worktree() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        let gone = worktree(root, "agent/01-first");
        fs::remove_dir_all(&gone).expect("delete folder");
        write_issue(root, "alpha", &[(1, "First", "resolved", "agent/01-first")]);
        let alpha = root.join(".scratch/alpha");
        let report = collect(&alpha).expect("collect issue");
        assert!(
            report
                .items
                .iter()
                .any(|item| item.kind == GcKind::PrunableWorktree
                    && item.issue.as_deref() == Some("alpha")
                    && item.safe),
            "{:?}",
            report.items
        );
        let outcome = clean(&alpha, None, false).expect("clean issue");
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!branch_exists_now(root, "agent/01-first"));
        assert!(
            kit::list(root)
                .expect("list")
                .iter()
                .all(|entry| entry.main || !entry.prunable)
        );
    }

    #[test]
    fn an_issue_scope_lists_only_that_issue_and_never_repo_level_cache() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        worktree(root, "agent/01-first");
        worktree(root, "agent/01-other");
        write_issue(root, "alpha", &[(1, "First", "resolved", "agent/01-first")]);
        write_issue(root, "beta", &[(1, "Other", "resolved", "agent/01-other")]);
        fs::create_dir_all(root.join(".git/warp-flow-cache/gate-tree")).expect("cache");
        fs::write(root.join(".git/warp-flow-cache/gate-tree/task-01"), "proof").expect("proof");

        let issue = root.join(".scratch/alpha");
        let report = collect(&issue).expect("collect issue");
        assert_eq!(report.scope.as_deref(), Some(issue.as_path()));
        assert!(
            report
                .items
                .iter()
                .all(|item| item.issue.as_deref() == Some("alpha")),
            "{:?}",
            report.items
        );
        assert!(
            report
                .items
                .iter()
                .all(|item| item.kind != GcKind::GateCache)
        );
        let outcome = clean(&issue, None, false).expect("clean issue");
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!root.join(".worktrees").join("agent-01-first").exists());
        assert!(
            root.join(".worktrees").join("agent-01-other").exists(),
            "beta is untouched"
        );
        assert!(
            root.join(".git/warp-flow-cache/gate-tree/task-01").exists(),
            "cache is repo-level"
        );
        assert!(branch_exists_now(root, "agent/01-other"));
    }

    #[test]
    fn an_invalid_recorded_branch_is_noted_and_never_guessed() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_repo(root);
        write_issue(root, "alpha", &[(1, "First", "resolved", "main")]);
        git(root, &["branch", "agent/01-first"]);
        let report = collect(root).expect("collect");
        assert!(report.items.is_empty(), "{:?}", report.items);
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("not a branch for task 01")),
            "{:?}",
            report.notes
        );
        let outcome = clean(root, None, false).expect("clean");
        assert!(outcome.removed.is_empty());
        assert!(branch_exists_now(root, "agent/01-first"));
    }
}
