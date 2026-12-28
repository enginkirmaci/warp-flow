//! Deleting an abandoned run for good.
//!
//! An abandoned run is a terminal record that still owns everything it wrote:
//! the issue folder, the task worktrees, and the task branches. Deleting only
//! the folder would leave worktrees and branches behind for a run that is no
//! longer on the board, so this module removes the record's own debris first
//! and the issue folder last. Only an `abandoned` record may be deleted; every
//! other state keeps its record.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::store::{Run, RunState};

/// The durable facts one abandoned run leaves to remove.
#[derive(Clone, Debug)]
pub struct RunDelete {
    repo: PathBuf,
    issue: PathBuf,
    id: String,
    state: RunState,
    tasks: Vec<TaskWork>,
}

#[derive(Clone, Debug)]
struct TaskWork {
    branch: Option<String>,
    worktree: Option<PathBuf>,
}

/// What the delete removed, for a caller that wants to report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deleted {
    pub worktrees: usize,
    pub branches: usize,
}

impl RunDelete {
    /// Read the delete's targets from the scanned run, never from a guess
    /// about where worktrees or branches might be.
    pub fn from_run(run: &Run) -> Self {
        Self {
            repo: run.key.repo.clone(),
            issue: run.dir.clone(),
            id: run.key.id.clone(),
            state: run.status,
            tasks: run
                .task_rows
                .iter()
                .map(|task| TaskWork {
                    branch: task.branch.clone(),
                    worktree: task.worktree.clone(),
                })
                .collect(),
        }
    }

    /// Remove the worktrees, the task branches and the issue folder.
    ///
    /// The issue folder is removed last: if a worktree or branch cannot be
    /// removed, the record stays so the person can see the error and retry
    /// instead of losing the run's trace while its debris remains.
    pub fn delete(self) -> Result<Deleted, String> {
        if self.state != RunState::Abandoned {
            return Err("Only an abandoned run can be deleted.".to_owned());
        }
        if self.issue.file_name() != Some(OsStr::new(self.id.as_str())) {
            return Err(format!(
                "Refusing to delete {}: it is not the run folder `{}`.",
                self.issue.display(),
                self.id
            ));
        }
        if let Ok(metadata) = fs::symlink_metadata(&self.issue)
            && (metadata.file_type().is_symlink() || !metadata.file_type().is_dir())
        {
            return Err(format!(
                "Refusing to delete {}: it is not a plain folder.",
                self.issue.display()
            ));
        }

        let has_git_work = self
            .tasks
            .iter()
            .any(|task| task.worktree.is_some() || task.branch.is_some());
        if has_git_work {
            let check = git(&self.repo)
                .args(["rev-parse", "--git-dir"])
                .output()
                .map_err(|error| {
                    format!("Could not run git in {}: {error}", self.repo.display())
                })?;
            if !check.status.success() {
                return Err(format!(
                    "{} is not a git repository: {}",
                    self.repo.display(),
                    stderr(&check)
                ));
            }
        }

        let mut deleted = Deleted::default();
        for task in &self.tasks {
            let Some(path) = task.worktree.as_ref() else {
                continue;
            };
            let path = if path.is_absolute() {
                path.clone()
            } else {
                self.repo.join(path)
            };
            if !path.exists() {
                continue;
            }
            if path == self.repo || path == self.issue {
                return Err(format!(
                    "Refusing to remove {}: it is the repository or the issue folder.",
                    path.display()
                ));
            }
            let output = git(&self.repo)
                .arg("worktree")
                .arg("remove")
                .arg("--force")
                .arg(&path)
                .output()
                .map_err(|error| {
                    format!("Could not run git in {}: {error}", self.repo.display())
                })?;
            if !output.status.success() {
                return Err(format!(
                    "Could not remove worktree {}: {}",
                    path.display(),
                    stderr(&output)
                ));
            }
            deleted.worktrees += 1;
        }
        if deleted.worktrees > 0 {
            // The worktree directories are gone; prune the stale administrative
            // records. A prune failure does not keep the run alive.
            let _ = git(&self.repo).args(["worktree", "prune"]).output();
        }

        let current_branch = git(&self.repo)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| stdout(&output))
            .filter(|branch| !branch.is_empty() && branch != "HEAD");
        for task in &self.tasks {
            let Some(branch) = task
                .branch
                .as_deref()
                .map(str::trim)
                .filter(|b| !b.is_empty())
            else {
                continue;
            };
            if matches!(branch, "main" | "master") || current_branch.as_deref() == Some(branch) {
                return Err(format!(
                    "Refusing to delete the protected branch `{branch}`."
                ));
            }
            let exists = git(&self.repo)
                .args([
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ])
                .status()
                .map_err(|error| {
                    format!("Could not run git in {}: {error}", self.repo.display())
                })?;
            if !exists.success() {
                continue;
            }
            let output = git(&self.repo)
                .arg("branch")
                .arg("-D")
                .arg("--")
                .arg(branch)
                .output()
                .map_err(|error| {
                    format!("Could not run git in {}: {error}", self.repo.display())
                })?;
            if !output.status.success() {
                return Err(format!(
                    "Could not delete branch `{branch}`: {}",
                    stderr(&output)
                ));
            }
            deleted.branches += 1;
        }

        match fs::remove_dir_all(&self.issue) {
            Ok(()) => Ok(deleted),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(deleted),
            Err(error) => Err(format!(
                "Could not remove the issue folder {}: {error}",
                self.issue.display()
            )),
        }
    }
}

fn git(repo: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo).env("GIT_TERMINAL_PROMPT", "0");
    warpui_kit_platform::process::hide_console(&mut command);
    command
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn stderr(output: &Output) -> String {
    let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if error.is_empty() {
        format!("git exited with {}", output.status)
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(1);

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "warpflow-run-delete-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    fn git(cwd: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs")
    }

    fn seed_repo(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repo folder");
        assert!(git(&repo, &["init", "-q"]).status.success());
        assert!(
            git(&repo, &["config", "user.email", "probe@example.com"])
                .status
                .success()
        );
        assert!(
            git(&repo, &["config", "user.name", "UI Probe"])
                .status
                .success()
        );
        fs::write(repo.join("README.md"), "probe\n").expect("README");
        assert!(git(&repo, &["add", "-A"]).status.success());
        assert!(git(&repo, &["commit", "-qm", "init"]).status.success());
        repo
    }

    fn target(repo: &Path, issue: &Path, state: RunState, tasks: Vec<TaskWork>) -> RunDelete {
        RunDelete {
            repo: repo.to_path_buf(),
            issue: issue.to_path_buf(),
            id: "demo".to_owned(),
            state,
            tasks,
        }
    }

    #[test]
    fn deleting_an_abandoned_run_removes_its_folder_worktree_and_branch() {
        let root = scratch("full");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: abandoned\n---\n").expect("run.md");
        let worktree = root.join("worktrees/01");
        fs::create_dir_all(worktree.parent().expect("worktrees folder")).expect("worktrees root");
        assert!(
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "agent/01-demo",
                    worktree.to_str().expect("utf-8 path"),
                ]
            )
            .status
            .success()
        );

        let deleted = target(
            &repo,
            &issue,
            RunState::Abandoned,
            vec![TaskWork {
                branch: Some("agent/01-demo".to_owned()),
                worktree: Some(worktree.clone()),
            }],
        )
        .delete()
        .expect("delete succeeds");

        assert_eq!(deleted.worktrees, 1);
        assert_eq!(deleted.branches, 1);
        assert!(!issue.exists(), "the issue folder is gone");
        assert!(!worktree.exists(), "the task worktree is gone");
        assert!(
            !git(&repo, &["show-ref", "--verify", "refs/heads/agent/01-demo"])
                .status
                .success(),
            "the task branch is gone"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_run_that_is_not_abandoned_is_refused_and_kept() {
        let root = scratch("guard");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: done\n---\n").expect("run.md");
        let error = target(&repo, &issue, RunState::Done, Vec::new())
            .delete()
            .expect_err("only abandoned runs are deleted");
        assert!(error.contains("abandoned"));
        assert!(issue.exists(), "the refused run's folder stays");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_branch_named_main_is_never_deleted() {
        let root = scratch("main");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        let error = target(
            &repo,
            &issue,
            RunState::Abandoned,
            vec![TaskWork {
                branch: Some("main".to_owned()),
                worktree: None,
            }],
        )
        .delete()
        .expect_err("main is protected");
        assert!(error.contains("protected"));
        assert!(issue.exists(), "the refused run's folder stays");
        let _ = fs::remove_dir_all(root);
    }
}
