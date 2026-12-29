//! The opt-in PR merge path (ADR-0035).
//!
//! A `mode = "pr"` merge step never merges: it pushes the task's recorded
//! branch to `origin`, opens or reuses the branch's pull request with `gh`,
//! records the PR on the task and in `run.md`, and stops for a person to merge
//! it. An explicit resume or retry asks `gh pr view` what happened: an open PR
//! stays waiting without spending an attempt, a merged PR is verified and
//! recorded, and a closed PR blocks with a repair naming it.
//!
//! Every `gh`/`git` command here runs only during a real merge dispatch or an
//! explicit resume: catalog reads, preflight, rendering and status never enter
//! this module. Commands are bounded and non-interactive
//! (`GH_PROMPT_DISABLED=1`, `GIT_TERMINAL_PROMPT=0`), nothing is force-pushed,
//! and this engine never calls `gh pr merge`, approves a PR or enables
//! auto-merge.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::*;
use crate::artifact::TaskPr;
use crate::merge;
use crate::worktree::{Repo, TaskWorktree};

/// Upper bound for one `gh` invocation. Network calls are bounded so a hung
/// `gh` blocks the run with a repair instead of holding the scheduler forever.
const PR_TIMEOUT: Duration = Duration::from_secs(120);

/// How often a running `gh` process is checked for exit.
const PR_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The most output retained for one `gh` invocation.
const PR_CAPTURE_LIMIT: usize = 1024 * 1024;

/// A failed PR command: the summary names the command and its error, the
/// detail carries its stderr for the repair record.
#[derive(Debug, Clone)]
pub(crate) struct PrFailure {
    /// One-line reason naming the command.
    pub(crate) summary: String,
    /// The command's stderr (or the spawn error), for the repair body.
    pub(crate) detail: String,
}

impl PrFailure {
    fn new(summary: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            detail: detail.into(),
        }
    }
}

/// One finished `gh` invocation.
struct GhRun {
    ok: bool,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

impl GhRun {
    /// The line worth showing a person: `gh`'s own error line, or the last
    /// non-empty line of stderr.
    fn message(&self) -> String {
        if self.timed_out {
            return "gh timed out".to_owned();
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
                line.starts_with("error:")
                    || line.starts_with("fatal:")
                    || line.starts_with("gh:")
                    || line.starts_with("HTTP ")
            })
            .or_else(|| lines.last())
            .map(|line| (*line).to_owned())
            .unwrap_or_else(|| "gh failed".to_owned())
    }
}

/// Run `gh <args>` in `dir` with no prompt and a bounded timeout.
fn gh(dir: &Path, args: &[&str]) -> std::result::Result<GhRun, PrFailure> {
    let command = format!("gh {}", args.join(" "));
    let mut process = Command::new("gh");
    process
        .args(args)
        .current_dir(dir)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    crate::process::hide_console(&mut process);
    let mut options = crate::process::Options::new(
        PR_TIMEOUT,
        crate::process::Capture::Separate {
            limit: PR_CAPTURE_LIMIT,
        },
    );
    options.poll_interval = PR_POLL_INTERVAL;
    let captured = crate::process::run(process, options).map_err(|failure| {
        PrFailure::new(
            format!("could not run `{command}`: {failure}"),
            format!(
                "could not start `{command}` in {}: {failure}",
                dir.display()
            ),
        )
    })?;
    if captured.truncated {
        return Err(PrFailure::new(
            format!("`{command}` produced more than {PR_CAPTURE_LIMIT} bytes of output"),
            format!("`{command}` output exceeded the capture bound"),
        ));
    }
    Ok(GhRun {
        ok: captured.status.is_some_and(|status| status.success()),
        stdout: String::from_utf8_lossy(&captured.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        timed_out: captured.timed_out,
    })
}

/// Run one bounded git command in `dir` and turn a failure into a PR failure.
fn git_checked(dir: &Path, args: &[&str]) -> std::result::Result<merge::GitRun, PrFailure> {
    let command = format!("git {}", args.join(" "));
    let run = merge::git(dir, args).map_err(|error| {
        PrFailure::new(
            format!("could not run `{command}`: {error}"),
            format!("could not run `{command}` in {}: {error}", dir.display()),
        )
    })?;
    if !run.ok {
        return Err(PrFailure::new(
            format!("`{command}` failed: {}", run.message()),
            if run.stderr.trim().is_empty() {
                format!("`{command}` failed in {}: {}", dir.display(), run.message())
            } else {
                run.stderr.clone()
            },
        ));
    }
    Ok(run)
}

/// The commit a task branch points at, or a PR failure naming the command.
fn branch_tip(worktree: &TaskWorktree) -> std::result::Result<String, PrFailure> {
    merge::rev_parse(&worktree.path, &worktree.branch, "the task branch tip").map_err(|error| {
        PrFailure::new(
            format!(
                "could not read the task branch `{}`: {error}",
                worktree.branch
            ),
            format!("git rev-parse {}: {error}", worktree.branch),
        )
    })
}

/// Push the task's recorded branch to `origin`, never with force.
///
/// Returns the branch tip that was pushed. A branch whose remote-tracking ref
/// already names the same tip is not pushed again, so a retry after a failed
/// `gh` call does not repeat the push.
pub(crate) fn push_task_branch(
    repo: &Repo,
    worktree: &TaskWorktree,
    head: &str,
) -> std::result::Result<(), PrFailure> {
    let remote_ref = format!("refs/remotes/origin/{}", worktree.branch);
    if let Ok(tracked) = merge::git(
        &repo.root,
        &["rev-parse", "--verify", "--quiet", &remote_ref],
    ) && tracked.ok
        && tracked.stdout.trim() == head
    {
        return Ok(());
    }
    let args = ["push", "origin", worktree.branch.as_str()];
    let run = merge::git(&repo.root, &args).map_err(|error| {
        PrFailure::new(
            format!(
                "could not run `git push origin {}`: {error}",
                worktree.branch
            ),
            format!(
                "could not run `git push origin {}` in {}: {error}",
                worktree.branch,
                repo.root.display()
            ),
        )
    })?;
    if !run.ok {
        let command = format!("git push origin {}", worktree.branch);
        return Err(PrFailure::new(
            format!("`{command}` failed: {}", run.message()),
            if run.stderr.trim().is_empty() {
                format!("`{command}` failed: {}", run.message())
            } else {
                run.stderr.clone()
            },
        ));
    }
    Ok(())
}

/// Bring a recorded PR's branch and head record up to the local branch tip
/// before re-checking the PR.
///
/// A review round or a local fix can add commits after the PR opened. Resuming
/// the wait must push those commits so the open PR (and a later merge) carries
/// them, and update `pr.head` so `check_pr_merge` verifies against the head
/// GitHub actually merges. Never force-pushes; returns `Ok(true)` when `pr.head`
/// was updated (after ensuring the tip is pushed), `Ok(false)` when it already
/// matched the local branch tip.
pub(crate) fn sync_pr_branch_head(
    repo: &Repo,
    worktree: &TaskWorktree,
    pr: &mut TaskPr,
) -> std::result::Result<bool, PrFailure> {
    let head = branch_tip(worktree)?;
    if pr.head.as_deref() == Some(head.as_str()) {
        return Ok(false);
    }
    push_task_branch(repo, worktree, &head)?;
    pr.head = Some(head);
    Ok(true)
}

/// The PR number in a `gh pr create` URL or task PR line.
fn number_from_url(url: &str) -> Option<u32> {
    let tail = url.trim_end_matches('/').rsplit('/').next()?;
    tail.parse::<u32>().ok().filter(|number| *number > 0)
}

/// Find the open pull request for `branch`, if one exists.
pub(crate) fn find_open_pr(
    repo: &Repo,
    branch: &str,
) -> std::result::Result<Option<TaskPr>, PrFailure> {
    let args = [
        "pr",
        "list",
        "--head",
        branch,
        "--state",
        "open",
        "--json",
        "number,url,headRefOid",
    ];
    let command = format!("gh {}", args.join(" "));
    let run = gh(&repo.root, &args)?;
    if !run.ok {
        return Err(PrFailure::new(
            format!("`{command}` failed: {}", run.message()),
            if run.stderr.trim().is_empty() {
                format!("`{command}` failed: {}", run.message())
            } else {
                run.stderr.clone()
            },
        ));
    }
    let stdout = run.stdout.trim();
    if stdout.is_empty() {
        return Ok(None);
    }
    let value: serde_json::Value = serde_json::from_str(stdout).map_err(|error| {
        PrFailure::new(
            format!("`{command}` returned unreadable output: {error}"),
            format!("`{command}` stdout: {stdout}"),
        )
    })?;
    let Some(items) = value.as_array() else {
        return Err(PrFailure::new(
            format!("`{command}` returned a non-array answer"),
            format!("`{command}` stdout: {stdout}"),
        ));
    };
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let number = item
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| *number > 0);
    let url = item
        .get("url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty());
    let (Some(number), Some(url)) = (number, url) else {
        return Err(PrFailure::new(
            format!("`{command}` returned a PR without a number or URL"),
            format!("`{command}` stdout: {stdout}"),
        ));
    };
    let head = item
        .get("headRefOid")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|head| !head.is_empty())
        .map(str::to_owned);
    Ok(Some(TaskPr {
        number,
        url: url.to_owned(),
        head,
    }))
}

/// Open the pull request for `branch`, or return the one that already exists.
///
/// `gh pr create --head <branch> --base <base>` is only called when no open PR
/// for the head branch was found, so a retry can never create a second PR.
pub(crate) fn create_pr(
    repo: &Repo,
    branch: &str,
    base: &str,
    head: &str,
) -> std::result::Result<TaskPr, PrFailure> {
    let args = ["pr", "create", "--head", branch, "--base", base, "--fill"];
    let command = format!("gh {}", args.join(" "));
    let run = gh(&repo.root, &args)?;
    if !run.ok {
        return Err(PrFailure::new(
            format!("`{command}` failed: {}", run.message()),
            if run.stderr.trim().is_empty() {
                format!("`{command}` failed: {}", run.message())
            } else {
                run.stderr.clone()
            },
        ));
    }
    // `gh pr create` prints the new PR's URL. If a version prints something
    // else, ask for the open PR for the head branch rather than creating one.
    let url = run
        .stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("http") && line.contains("/pull/"))
        .map(str::to_owned);
    if let Some(url) = url
        && let Some(number) = number_from_url(&url)
    {
        return Ok(TaskPr {
            number,
            url,
            head: Some(head.to_owned()),
        });
    }
    if let Some(mut existing) = find_open_pr(repo, branch)? {
        if existing.head.is_none() {
            existing.head = Some(head.to_owned());
        }
        return Ok(existing);
    }
    Err(PrFailure::new(
        format!("`{command}` succeeded but printed no pull request URL"),
        format!("`{command}` stdout: {}", run.stdout.trim()),
    ))
}

/// What `gh pr view` said about one pull request.
#[derive(Debug, Clone)]
pub(crate) struct PrView {
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub(crate) state: String,
    /// The merge commit, when the PR is merged.
    pub(crate) merge_commit: Option<String>,
    /// The PR's head commit, as GitHub reports it.
    pub(crate) head: Option<String>,
}

/// Ask GitHub for the state of PR `number`.
pub(crate) fn view_pr(repo: &Repo, number: u32) -> std::result::Result<PrView, PrFailure> {
    let number = number.to_string();
    let args = [
        "pr",
        "view",
        number.as_str(),
        "--json",
        "state,mergeCommit,headRefOid",
    ];
    let command = format!("gh {}", args.join(" "));
    let run = gh(&repo.root, &args)?;
    if !run.ok {
        return Err(PrFailure::new(
            format!("`{command}` failed: {}", run.message()),
            if run.stderr.trim().is_empty() {
                format!("`{command}` failed: {}", run.message())
            } else {
                run.stderr.clone()
            },
        ));
    }
    let stdout = run.stdout.trim();
    let value: serde_json::Value = serde_json::from_str(stdout).map_err(|error| {
        PrFailure::new(
            format!("`{command}` returned unreadable output: {error}"),
            format!("`{command}` stdout: {stdout}"),
        )
    })?;
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|state| !state.is_empty())
        .map(|state| state.to_ascii_uppercase())
        .ok_or_else(|| {
            PrFailure::new(
                format!("`{command}` returned no PR state"),
                format!("`{command}` stdout: {stdout}"),
            )
        })?;
    let merge_commit = match value.get("mergeCommit") {
        Some(serde_json::Value::String(commit)) if !commit.trim().is_empty() => {
            Some(commit.trim().to_owned())
        }
        Some(serde_json::Value::Object(object)) => object
            .get("oid")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|commit| !commit.is_empty())
            .map(str::to_owned),
        _ => None,
    };
    let head = value
        .get("headRefOid")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|head| !head.is_empty())
        .map(str::to_owned);
    Ok(PrView {
        state,
        merge_commit,
        head,
    })
}

/// Fetch the remote base and fast-forward the local base checkout to it.
///
/// A person merged the PR on `origin`, so the local `main` is behind it. The
/// resume verifies the PR's merge commit is on `origin/<base>`, then advances
/// the local `main` with `--ff-only` (never a reset, never a force) so the run
/// continues on the base that contains the merge.
pub(crate) fn sync_base(
    repo: &Repo,
    base: &str,
    merge_commit: &str,
) -> std::result::Result<(), PrFailure> {
    git_checked(&repo.root, &["fetch", "--quiet", "origin", base])?;
    let checkout = merge::checked_out_branch(&repo.root).map_err(|error| {
        PrFailure::new(
            format!("could not read the main checkout's branch: {error}"),
            error.to_string(),
        )
    })?;
    if checkout.as_deref() != Some(base) {
        let on = match checkout.as_deref() {
            Some(branch) => format!("`{branch}`"),
            None => "a detached HEAD".to_owned(),
        };
        return Err(PrFailure::new(
            format!(
                "the main checkout {} is on {on}, not `{base}`; refusing to continue the PR merge",
                repo.root.display()
            ),
            format!(
                "git symbolic-ref --short -q HEAD in {}",
                repo.root.display()
            ),
        ));
    }
    let remote = format!("origin/{base}");
    let on_local = is_ancestor(repo, merge_commit, base)?;
    let on_remote = is_ancestor(repo, merge_commit, &remote)?;
    if !on_local && !on_remote {
        return Err(PrFailure::new(
            format!(
                "the PR merge commit {merge_commit} is not an ancestor of `{base}` or `{remote}`"
            ),
            format!("git merge-base --is-ancestor {merge_commit} {base} / {remote}"),
        ));
    }
    if !on_remote {
        // The local base already contains the PR merge commit (a local merge
        // or a resume before the remote base advanced): nothing to bring in.
        return Ok(());
    }
    let fast_forward =
        merge::git(&repo.root, &["merge", "--ff-only", &remote]).map_err(|error| {
            PrFailure::new(
                format!("could not run `git merge --ff-only {remote}`: {error}"),
                error.to_string(),
            )
        })?;
    if !fast_forward.ok {
        // The engine's opening `flow: issue` record commit lives on the local
        // base and was never pushed (PR mode never pushes `main`), so the
        // remote base the person merged into may not be a fast-forward of the
        // local one. Merge it instead, never force and never reset: the local
        // base keeps its record commits and gains the PR's merge commit.
        git_checked(
            &repo.root,
            &[
                "-c",
                "commit.gpgsign=false",
                "merge",
                "--no-ff",
                "--no-edit",
                "--no-verify",
                &remote,
            ],
        )?;
    }
    if !is_ancestor(repo, merge_commit, base)? {
        return Err(PrFailure::new(
            format!(
                "the PR merge commit {merge_commit} is not an ancestor of `{base}` after                  updating the local base"
            ),
            format!("git merge-base --is-ancestor {merge_commit} {base}"),
        ));
    }
    Ok(())
}

/// Whether `commit` is an ancestor of `rev` in `repo`.
fn is_ancestor(repo: &Repo, commit: &str, rev: &str) -> std::result::Result<bool, PrFailure> {
    let run =
        merge::git(&repo.root, &["merge-base", "--is-ancestor", commit, rev]).map_err(|error| {
            PrFailure::new(
                format!("could not check whether {commit} is an ancestor of `{rev}`: {error}"),
                error.to_string(),
            )
        })?;
    Ok(run.ok)
}

/// The record marker that says a task's PR was opened or reused.
fn pr_note(task: u32, pr: &TaskPr, reused: bool) -> String {
    format!(
        "PR #{} {} for task {task:02}: {}",
        pr.number,
        if reused { "reused" } else { "opened" },
        pr.url
    )
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// Run one PR-mode merge turn for a task (ADR-0035).
    pub(crate) fn run_pr_merge_step(
        &mut self,
        step: &Step,
        task: &Task,
        repo: &Repo,
        worktree: &TaskWorktree,
        label: &str,
        attempt: u32,
    ) -> Result<StepRun> {
        self.pr_waiting = false;
        if let Some(mut pr) = task.pr.clone() {
            match sync_pr_branch_head(repo, worktree, &mut pr) {
                Ok(true) => {
                    let mut issue = Issue::open(&self.issue)?;
                    if let Err(error) = issue.set_pr(task.number, &pr) {
                        return self.block_merge_engine_failure(step, task, attempt, &error);
                    }
                }
                Ok(false) => {}
                Err(failure) => return self.block_pr_failure(step, task, attempt, failure),
            }
            return self.resume_pr_wait(step, task, repo, &pr, label, attempt);
        }
        let head = match branch_tip(worktree) {
            Ok(head) => head,
            Err(failure) => return self.block_pr_failure(step, task, attempt, failure),
        };
        if let Err(failure) = push_task_branch(repo, worktree, &head) {
            return self.block_pr_failure(step, task, attempt, failure);
        }
        let existing = match find_open_pr(repo, &worktree.branch) {
            Ok(existing) => existing,
            Err(failure) => return self.block_pr_failure(step, task, attempt, failure),
        };
        let (pr, reused) = match existing {
            Some(mut pr) => {
                if pr.head.is_none() {
                    pr.head = Some(head.clone());
                }
                (pr, true)
            }
            None => match create_pr(repo, &worktree.branch, "main", &head) {
                Ok(pr) => (pr, false),
                Err(failure) => return self.block_pr_failure(step, task, attempt, failure),
            },
        };
        let mut issue = Issue::open(&self.issue)?;
        if let Err(error) = issue.set_pr(task.number, &pr) {
            return self.block_merge_engine_failure(step, task, attempt, &error);
        }
        let note = pr_note(task.number, &pr, reused);
        self.record.retain(|existing| existing != &note);
        self.record.push(note);
        self.log_line(&format!("{label}: {}", pr_note(task.number, &pr, reused)));
        self.set_pr_wait(&pr, label)
    }

    /// Check a PR the task already recorded: open stays waiting, merged is
    /// verified and recorded, closed blocks naming the PR.
    fn resume_pr_wait(
        &mut self,
        step: &Step,
        task: &Task,
        repo: &Repo,
        pr: &TaskPr,
        label: &str,
        attempt: u32,
    ) -> Result<StepRun> {
        let view = match view_pr(repo, pr.number) {
            Ok(view) => view,
            Err(failure) => return self.block_pr_failure(step, task, attempt, failure),
        };
        match view.state.as_str() {
            "OPEN" => {
                self.log_line(&format!(
                    "{label}: PR #{} is still open; waiting for a person to merge it",
                    pr.number
                ));
                self.set_pr_wait(pr, label)
            }
            "MERGED" => {
                let Some(merge_commit) = view.merge_commit.clone() else {
                    let failure = PrFailure::new(
                        format!(
                            "PR #{} is merged but `gh pr view` reported no merge commit",
                            pr.number
                        ),
                        format!(
                            "gh pr view {} --json state,mergeCommit,headRefOid",
                            pr.number
                        ),
                    );
                    return self.block_pr_failure(step, task, attempt, failure);
                };
                if let Err(failure) = sync_base(repo, "main", &merge_commit) {
                    return self.block_pr_failure(step, task, attempt, failure);
                }
                if let Err(reason) = merge::check_pr_merge(
                    &repo.root,
                    "main",
                    pr,
                    &merge_commit,
                    view.head.as_deref(),
                ) {
                    let failure = PrFailure::new(
                        format!(
                            "PR #{} could not be verified as merged: {reason}",
                            pr.number
                        ),
                        format!(
                            "gh pr view {} reported state MERGED, mergeCommit {merge_commit}, \
                             headRefOid {}",
                            pr.number,
                            view.head.as_deref().unwrap_or("(none)")
                        ),
                    );
                    return self.block_pr_failure(step, task, attempt, failure);
                }
                if let Err(error) = self.resolve_task(task.number, &merge_commit) {
                    return self.block_merge_engine_failure(step, task, attempt, &error);
                }
                self.attempts
                    .insert((step.id.clone(), Some(task.number)), attempt);
                let merged_note = format!(
                    "PR #{} merged for task {:02}: {} at {merge_commit}",
                    pr.number, task.number, pr.url
                );
                self.record.retain(|existing| existing != &merged_note);
                self.record.push(merged_note);
                if let Err(error) = self.record_row(step, Some(task), attempt, "merged") {
                    return self.block_merge_engine_failure(step, task, attempt, &error);
                }
                self.pr_waiting = false;
                self.note = None;
                self.status = RunStatus::Running;
                self.write_run()?;
                let line = format!(
                    "{label} attempt {attempt}: PR #{} merged as {merge_commit}; task resolved",
                    pr.number
                );
                self.log_line(&line);
                Ok(StepRun::Done)
            }
            "CLOSED" => {
                let branch = task.branch.as_deref().unwrap_or("its branch");
                let summary = format!(
                    "PR #{} for task {:02} was closed without merging; branch `{branch}` and \
                     its worktree stay until a person reopens the PR or the task is handled",
                    pr.number, task.number
                );
                let failure = Failure {
                    outcome: FailureOutcome::Blocked,
                    summary: summary.clone(),
                    detail: Some(format!(
                        "gh pr view {} reported state CLOSED with no merge commit; the task \
                         stays unresolved and its branch/worktree are left in place.",
                        pr.number
                    )),
                };
                self.attempts
                    .insert((step.id.clone(), Some(task.number)), attempt);
                self.register_failure(step, Some(task), attempt, &failure, Retry::Never)?;
                self.note = Some(summary);
                self.status = RunStatus::Blocked;
                self.pr_waiting = false;
                self.clear_running(&step.id, Some(task.number));
                self.write_run()?;
                self.log_line("run blocked");
                Ok(StepRun::Blocked)
            }
            other => {
                let failure = PrFailure::new(
                    format!(
                        "PR #{} reported an unexpected state `{other}`; expected OPEN, MERGED or \
                         CLOSED",
                        pr.number
                    ),
                    format!(
                        "gh pr view {} --json state,mergeCommit,headRefOid",
                        pr.number
                    ),
                );
                self.block_pr_failure(step, task, attempt, failure)
            }
        }
    }

    /// Record the durable wait for a person to merge PR `pr` and stop.
    ///
    /// The wait writes no log row, no repair and spends no attempt: it is the
    /// same step waiting, not a failed merge. `run.md` carries the PR facts as
    /// a `**Record:**` line and the stopping note names the PR and URL.
    fn set_pr_wait(&mut self, pr: &TaskPr, label: &str) -> Result<StepRun> {
        self.note = Some(format!(
            "waiting for PR #{} to be merged: {}",
            pr.number, pr.url
        ));
        self.status = RunStatus::Blocked;
        self.pr_waiting = true;
        self.write_run()?;
        self.log_line(&format!(
            "{label}: waiting for PR #{} to be merged: {}",
            pr.number, pr.url
        ));
        Ok(StepRun::Blocked)
    }

    /// Block the PR turn naming the failed command and its stderr, retryable.
    fn block_pr_failure(
        &mut self,
        step: &Step,
        task: &Task,
        attempt: u32,
        failure: PrFailure,
    ) -> Result<StepRun> {
        let detail = failure.detail.trim();
        let recorded = Failure {
            outcome: FailureOutcome::Blocked,
            summary: failure.summary.clone(),
            detail: (!detail.is_empty()).then(|| detail.to_owned()),
        };
        self.attempts
            .insert((step.id.clone(), Some(task.number)), attempt);
        self.register_failure(step, Some(task), attempt, &recorded, Retry::Never)?;
        self.note = Some(failure.summary);
        self.status = RunStatus::Blocked;
        self.pr_waiting = false;
        self.clear_running(&step.id, Some(task.number));
        self.write_run()?;
        self.log_line("run blocked");
        Ok(StepRun::Blocked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) -> String {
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

    #[test]
    fn sync_pr_branch_head_pushes_newer_commits_and_records_new_head() {
        let dir = TempDir::new();
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("root dir");
        git(&root, &["init", "--initial-branch=main", "--quiet"]);
        git(&root, &["config", "user.email", "engine@example.com"]);
        git(&root, &["config", "user.name", "Engine Probe"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        fs::write(root.join("readme.md"), "base\n").expect("readme");
        git(&root, &["add", "readme.md"]);
        git(&root, &["commit", "--quiet", "-m", "base"]);

        let remote = dir.path().join("origin.git");
        fs::create_dir(&remote).expect("remote dir");
        git(
            &remote,
            &["init", "--bare", "--initial-branch=main", "--quiet"],
        );
        let remote_str = remote.to_str().expect("utf8 remote").to_owned();
        git(&root, &["remote", "add", "origin", &remote_str]);
        git(&root, &["push", "--quiet", "-u", "origin", "main"]);

        let repo = Repo::open(&root).expect("repo opens");
        let branch = "agent/01-first";
        let worktree_path = root.join(".wt");
        git(&root, &["branch", branch, "main"]);
        let worktree_text = worktree_path.to_string_lossy().into_owned();
        git(
            &root,
            &["worktree", "add", "--quiet", &worktree_text, branch],
        );
        let worktree = TaskWorktree {
            task: 1,
            path: worktree_path.clone(),
            branch: branch.to_owned(),
        };

        fs::write(worktree_path.join("one.txt"), "one\n").expect("one");
        git(&worktree_path, &["add", "one.txt"]);
        git(&worktree_path, &["commit", "--quiet", "-m", "one"]);
        let head1 = branch_tip(&worktree).expect("head1");
        push_task_branch(&repo, &worktree, &head1).expect("initial push");

        let mut pr = TaskPr {
            number: 5,
            url: "https://github.com/o/r/pull/5".to_owned(),
            head: Some(head1.clone()),
        };
        assert!(
            !sync_pr_branch_head(&repo, &worktree, &mut pr).expect("unchanged"),
            "no push needed while the branch tip equals pr.head"
        );

        // Newer local commit appears while the PR is open: a resume must push it.
        fs::write(worktree_path.join("two.txt"), "two\n").expect("two");
        git(&worktree_path, &["add", "two.txt"]);
        git(&worktree_path, &["commit", "--quiet", "-m", "two"]);
        let head2 = branch_tip(&worktree).expect("head2");
        assert_ne!(head1, head2);
        assert!(
            sync_pr_branch_head(&repo, &worktree, &mut pr).expect("pushes newer head"),
            "a moved branch tip is pushed"
        );
        assert_eq!(pr.head.as_deref(), Some(head2.as_str()));
        assert!(pr.field_value().contains(&format!("head {head2}")));
        let remote_head = git(&remote, &["rev-parse", branch]).trim().to_owned();
        assert_eq!(remote_head, head2, "origin received the newer commit");

        // With `pr.head` missing, a resume also reconciles the record.
        pr.head = None;
        assert!(
            sync_pr_branch_head(&repo, &worktree, &mut pr).expect("reconciles cleanly"),
            "a missing recorded head updates the record"
        );
        assert_eq!(pr.head.as_deref(), Some(head2.as_str()));

        // A push failure is reported as PrFailure (for block_pr_failure),
        // never escaping as a scheduler Err from `?`.
        git(&root, &["remote", "remove", "origin"]);
        fs::write(worktree_path.join("three.txt"), "three\n").expect("three");
        git(&worktree_path, &["add", "three.txt"]);
        git(&worktree_path, &["commit", "--quiet", "-m", "three"]);
        assert!(sync_pr_branch_head(&repo, &worktree, &mut pr).is_err());
    }
}
