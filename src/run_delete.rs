//! Deleting an abandoned or never-started run for good.
//!
//! An abandoned run is a terminal record that still owns everything it wrote:
//! the issue folder, the task worktrees, and the task branches. Deleting only
//! the folder would leave worktrees and branches behind for a run that is no
//! longer on the board, so this module removes the record's own debris first
//! and the issue folder last. A never-started folder (`run.md` absent) has no
//! engine record yet and may be removed directly. Every other state keeps its
//! record.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::store::{Run, RunState};

/// The durable facts one deletable run leaves to remove.
#[derive(Clone, Debug)]
pub struct RunDelete {
    repo: PathBuf,
    issue: PathBuf,
    id: String,
    has_run: bool,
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
            has_run: run.has_run,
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

        // `self.state` came from an earlier scan: re-check at action time
        // before touching any worktree, branch or folder, so a run resumed by
        // the CLI or another window is never deleted under a live engine.
        let repo_root = warp_flow_core::worktree::Repo::open(&self.repo)
            .ok()
            .map(|opened| opened.root);
        if let Some(owner) = warp_flow_core::lock::run_driver(repo_root.as_deref(), &self.issue) {
            return Err(format!(
                "Refusing to delete {}: a live run lock is held by {owner}; wait until it stops.",
                self.issue.display()
            ));
        }
        // Decide from the record on disk at action time, never from the
        // snapshot's `has_run`/`state` alone: the open screen can reach
        // `abandoned` a scan before `snapshot` catches up, and an unstarted
        // folder that gained a `run.md` must pass the abandoned gate.
        if self.issue.join("run.md").is_file() {
            let run_doc = warp_flow_core::Document::read(self.issue.join("run.md")).map_err(|error| {
                format!(
                    "Refusing to delete {}: could not read run.md to confirm it is still abandoned ({error}).",
                    self.issue.display()
                )
            })?;
            let fresh_status = run_doc.front.get("status").map(str::trim);
            if fresh_status != Some("abandoned") {
                return Err(format!(
                    "Refusing to delete {}: run.md status is `{}`, not `abandoned`; only an abandoned or never-started run can be deleted.",
                    self.issue.display(),
                    fresh_status.unwrap_or("missing")
                ));
            }
        } else if self.has_run
            || matches!(
                self.state,
                RunState::Done
                    | RunState::Merged
                    | RunState::Abandoned
                    | RunState::Wontfix
                    | RunState::Running
            )
        {
            return Err(format!(
                "Refusing to delete {}: run.md is missing from a started run record.",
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
        let mut command = Command::new("git");
        command
            .args(args)
            .current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0");
        warpui_kit_platform::process::hide_console(&mut command);
        command.output().expect("git runs")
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
            has_run: state == RunState::Abandoned || state == RunState::Done,
            state,
            tasks,
        }
    }

    #[test]
    fn deleting_an_unstarted_folder_removes_it_without_run_md() {
        let root = scratch("unstarted");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("spec.md"), "---\ntitle: Demo\n---\n").expect("spec.md");
        fs::write(issue.join("workflow.toml"), "version = 1\n").expect("flow pin");

        let mut unstarted = target(&repo, &issue, RunState::ReadyForAgent, Vec::new());
        unstarted.has_run = false;
        unstarted.delete().expect("unstarted folder deletes");
        assert!(!issue.exists(), "the unstarted issue folder is gone");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_unstarted_delete_refuses_when_run_md_appeared_since_the_scan() {
        let root = scratch("unstarted-race");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: running\n---\n").expect("run.md");

        let mut stale = target(&repo, &issue, RunState::ReadyForAgent, Vec::new());
        stale.has_run = false;
        let error = stale.delete().expect_err("a started run is not deleted");
        assert!(error.contains("run.md"), "{error}");
        assert!(issue.exists(), "the started run's folder stays");
        let _ = fs::remove_dir_all(root);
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
    fn a_stale_unstarted_flag_still_deletes_a_record_already_abandoned_on_disk() {
        let root = scratch("stale-flag");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: abandoned\n---\n").expect("run.md");

        let mut stale = target(&repo, &issue, RunState::ReadyForAgent, Vec::new());
        stale.has_run = false;
        stale
            .delete()
            .expect("fresh disk run.md wins over stale has_run");
        assert!(!issue.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_branch_named_main_is_never_deleted() {
        let root = scratch("main");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: abandoned\n---\n").expect("run.md");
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

    #[test]
    fn a_stale_abandoned_snapshot_is_refused_when_run_md_moved_on() {
        let root = scratch("stale-status");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: running\n---\n").expect("run.md");

        let error = target(&repo, &issue, RunState::Abandoned, Vec::new())
            .delete()
            .expect_err("a resumed run is not deleted from a stale snapshot");
        assert!(error.contains("abandoned"), "{error}");
        assert!(issue.exists(), "the refused run's folder stays");

        fs::remove_file(issue.join("run.md")).expect("remove run.md");
        let error = target(&repo, &issue, RunState::Abandoned, Vec::new())
            .delete()
            .expect_err("a missing run.md is not deleted");
        assert!(error.contains("run.md"), "{error}");
        assert!(issue.exists(), "the folder without run.md stays");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_live_run_lock_blocks_deletion_until_released() {
        use std::io::Write as _;

        let root = scratch("live-lock");
        let repo = seed_repo(&root);
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        fs::write(issue.join("run.md"), "---\nstatus: abandoned\n---\n").expect("run.md");

        let lock_path = warp_flow_core::lock::lock_path(Some(&repo), &issue);
        let mut lock_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&lock_path)
            .expect("open lock file");
        lock_file
            .write_all(b"pid 4242 \xc2\xb7 probe driver\n")
            .expect("write lock owner");
        lock_file.sync_all().expect("sync lock file");
        lock_file.try_lock().expect("hold the run lock");

        let error = target(&repo, &issue, RunState::Abandoned, Vec::new())
            .delete()
            .expect_err("a live lock refuses deletion");
        assert!(error.contains("probe driver"), "{error}");
        assert!(issue.exists(), "nothing was removed while locked");

        drop(lock_file);
        target(&repo, &issue, RunState::Abandoned, Vec::new())
            .delete()
            .expect("deletion succeeds once the lock is released");
        assert!(!issue.exists());
        let _ = fs::remove_dir_all(root);
    }
}
