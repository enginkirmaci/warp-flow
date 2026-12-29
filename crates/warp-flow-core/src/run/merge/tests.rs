use super::*;

use std::fs;
use std::path::{Path, PathBuf};

use crate::graph::Workflow;
use crate::harness::{FakeHarness, Scripted};
use crate::test_support::TempDir;
use crate::worktree::{Repo, TaskWorktree};
use std::process::Command;
use std::sync::{Arc, Mutex};

fn workflow(text: &str) -> Workflow {
    let workflow = Workflow::parse(text).expect("workflow parses");
    workflow.validate().expect("workflow validates");
    workflow
}

fn task_text(number: u32, title: &str, status: &str) -> String {
    format!(
        "# {number:02}: {title}\n\n\
             **What to build:** a thing.\n\
             **Blocked by:** None\n\
             **Status:** {status}\n\
             **Category:** feature\n\n\
             - [ ] done\n"
    )
}

fn run_md(issue: &Path) -> Document {
    Document::read(issue.join("run.md")).expect("run.md parses")
}

/// A throwaway repository with `main`, one commit and a local identity.
pub(crate) fn repository(dir: &TempDir) -> PathBuf {
    let root = dir.path().join("repo");
    fs::create_dir(&root).expect("repository directory");
    run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&root, &["config", "user.email", "engine@example.com"]);
    run_git(&root, &["config", "user.name", "Engine Probe"]);
    run_git(&root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("readme.md"), "probe\n").expect("readme");
    run_git(&root, &["add", "readme.md"]);
    run_git(&root, &["commit", "--quiet", "-m", "first"]);
    root
}

/// Run one git command and return its stdout, failing the test on error.
pub(crate) fn run_git(dir: &Path, args: &[&str]) -> String {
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

/// An issue folder inside `root`, committed to `main`.
pub(crate) fn issue_in(root: &Path) -> PathBuf {
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task file");
    fs::write(crate::layout::pinned_workflow(&issue), MERGE_WORKFLOW).expect("workflow");
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "--quiet", "-m", "issue"]);
    issue
}

/// Record the branch a test pre-created, the way the engine records one
/// before a session starts, so the runner finds that worktree instead of
/// making a second one.
fn record_branch(issue: &Path, number: u32, branch: &str) {
    let mut issue = Issue::open(issue).expect("issue opens");
    issue.set_branch(number, branch).expect("branch recorded");
}

pub(crate) const MERGE_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["analyze"]

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["test"]
"#;

#[test]
fn a_merge_step_marks_the_task_resolved_and_the_run_is_done() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree =
        TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree created");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "analyzed".to_owned(),
        },
    );
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );

    let workflow = Workflow::parse(MERGE_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        document.body.contains("| merge | 01 | 1 | merged |"),
        "{}",
        document.body
    );
    assert!(
        document.body.contains("| code | 01 | 1 | done |"),
        "{}",
        document.body
    );

    let issue = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        issue.task(1).expect("task 1").status,
        Status::Resolved,
        "the merge step is the only writer of resolved"
    );
    let merge_commit = run_git(
        &root,
        &["log", "--format=%H", "--grep=^flow: merge task 01", "main"],
    )
    .lines()
    .next()
    .map(str::to_owned)
    .expect("the merge commit is on main");
    assert_eq!(
        issue.task(1).expect("task 1").merged.as_deref(),
        Some(merge_commit.as_str()),
        "the task file records the merge commit that landed it"
    );
    let evidence =
        crate::evidence::StepEvidence::read(&root.join(".scratch/demo/steps/merge-task-01.md"))
            .expect("the merge step wrote evidence");
    assert_eq!(evidence.kind, "merge");
    assert_eq!(evidence.outcome, "merged");
    assert_eq!(
        evidence.commit.as_deref(),
        Some(merge_commit.as_str()),
        "the evidence names the commit the merge landed"
    );
    assert!(
        !evidence.finished.is_empty(),
        "the merge attempt has a real finish stamp"
    );
    assert!(root.join("feature.txt").is_file(), "the branch landed");
    let merges = run_git(&root, &["log", "--format=%s", "main"]);
    assert!(merges.contains("flow: merge task 01"), "{merges}");
    let subjects = run_git(&root, &["log", "--format=%s", "main"]);
    assert!(
        subjects.contains("flow: issue demo"),
        "the run's opening record is committed: {subjects}"
    );
    assert!(
        subjects.contains("flow: done demo"),
        "the closing record is committed, not left for the next run: {subjects}"
    );
    assert_eq!(
        run_git(&root, &["status", "--porcelain"]),
        "",
        "a finished run leaves no uncommitted record behind"
    );

    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 2, "analyze then code");
    assert_eq!(calls[1].step.id, "code");
    assert_eq!(calls[1].workdir, worktree.path);
}

#[test]
fn a_fresh_worktree_records_the_base_commit_it_forked_from() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let repo = Repo::open(&root).expect("repo opens");
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    #[derive(Clone)]
    struct CommittingHarness;
    impl crate::harness::Harness for CommittingHarness {
        fn run(
            &mut self,
            request: &crate::harness::StepRequest,
        ) -> Result<crate::harness::StepOutcome> {
            fs::write(request.workdir.join("task.txt"), "work\n").expect("task file");
            run_git(&request.workdir, &["add", "task.txt"]);
            run_git(&request.workdir, &["commit", "--quiet", "-m", "task work"]);
            Ok(crate::harness::StepOutcome::Done {
                wrote: Vec::new(),
                text: "coded".to_owned(),
            })
        }
    }
    let harness = CommittingHarness;
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let opened = Issue::open(&issue).expect("issue reopens");
    let task = opened.task(1).expect("task 1");
    let branch = task.branch.as_deref().expect("the branch is recorded");
    let tip = run_git(&root, &["rev-parse", branch]).trim().to_owned();
    let parent = run_git(&root, &["rev-parse", &format!("{branch}^")])
        .trim()
        .to_owned();
    assert_eq!(
        task.base.as_deref(),
        Some(parent.as_str()),
        "a fresh worktree records the commit its first task commit sits on"
    );
    assert_ne!(task.base.as_deref(), Some(tip.as_str()));
}

#[test]
fn a_failed_merge_gate_runs_the_named_fixer_and_lands_on_the_retry() {
    // The gate passes before the merge and fails on the rebased branch:
    // retrying the identical merge can only fail again, because the branch
    // has not changed. The merge names `fix`, which repairs the branch
    // inside the merge's turn; the next attempt measures the new commit and
    // lands (ADR-0024).
    #[derive(Clone, Default)]
    struct FixingHarness {
        seen: Arc<Mutex<Vec<StepRequest>>>,
    }

    impl FixingHarness {
        fn calls(&self) -> Vec<StepRequest> {
            self.seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl Harness for FixingHarness {
        fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
            self.seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(request.clone());
            match request.step.id.as_str() {
                "analyze" => {
                    fs::write(request.issue.join("spec.md"), "# Spec\n")
                        .map_err(|error| crate::Error::io(request.issue.join("spec.md"), error))?;
                    Ok(StepOutcome::Done {
                        wrote: Vec::new(),
                        text: "analyzed".to_owned(),
                    })
                }
                "code" => Ok(StepOutcome::Done {
                    wrote: Vec::new(),
                    text: "coded".to_owned(),
                }),
                "fix" => {
                    let path = request.workdir.join("fix.txt");
                    fs::write(&path, "fixed\n").map_err(|error| crate::Error::io(&path, error))?;
                    run_git(&request.workdir, &["add", "fix.txt"]);
                    run_git(
                        &request.workdir,
                        &["commit", "--quiet", "-m", "fix the gate"],
                    );
                    Ok(StepOutcome::Done {
                        wrote: vec![path],
                        text: "fixed the failing check".to_owned(),
                    })
                }
                other => Err(crate::Error::Harness(format!("unexpected step `{other}`"))),
            }
        }
    }

    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree =
        TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree created");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

    // The gate's "already ran" marker lives outside the repository: a gate
    // that left an untracked file in the task worktree would now be refused,
    // because the merge lands the branch ref and not the tree the gate
    // measured.
    let marker = dir.path().join("gate-ran");
    let workflow = workflow(&format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["analyze"]

[[step]]
id = "test"
kind = "gate"
command = "if [ -f '{marker}' ]; then test -f fix.txt; else touch '{marker}'; fi"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["test"]
on_gate_failed = "fix"

[[step]]
id = "fix"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["merge"]
"#,
        marker = marker.display()
    ));
    let mut config = RunnerConfig::new(&issue, workflow, FixingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| merge | 01 | 1 | gate-failed |"),
        "{}",
        document.body
    );
    assert!(
        document.body.contains("| merge | 01 | 2 | merged |"),
        "{}",
        document.body
    );
    assert!(
        document.body.contains("| fix | 01 | 1 | done |"),
        "{}",
        document.body
    );
    let calls = runner.harness().calls();
    let fix = calls
        .iter()
        .find(|call| call.step.id == "fix")
        .expect("the named fixer ran");
    assert!(
        fix.prompt.contains("repairs/01.md"),
        "the fixer reads the gate's repair: {}",
        fix.prompt
    );
    assert_eq!(fix.workdir, worktree.path);
    assert!(root.join("fix.txt").is_file(), "the fix landed on main");
    let issue = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        issue.task(1).expect("task 1").status,
        Status::Resolved,
        "the merge resolved the task after its gate went green"
    );
}

const CLEANUP_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["merge"]
"#;

const CONFLICT_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
on_conflict = "resolve-conflict"

[[step]]
id = "resolve-conflict"
kind = "harness"
skill = "merge-conflict"
per_task = true
depends_on = ["merge"]
"#;

/// A harness that records the steps it is asked to run, and what `run.md`
/// said while the conflict step was on it.
#[derive(Clone)]
struct ConflictHarness {
    issue: PathBuf,
    calls: Arc<Mutex<Vec<String>>>,
    running: Arc<Mutex<Vec<String>>>,
}

impl Harness for ConflictHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.calls
            .lock()
            .expect("calls lock")
            .push(request.step.id.clone());
        if request.step.id == "resolve-conflict" {
            let document = Document::read(self.issue.join("run.md"))?;
            self.running
                .lock()
                .expect("running lock")
                .push(document.front.get("running").unwrap_or("none").to_owned());
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn a_cleanup_step_removes_merged_worktrees_and_branches() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    for (number, title) in [(1, "First task"), (2, "Second task")] {
        fs::write(
            issue.join(format!("issues/{number:02}-task.md")),
            task_text(number, title, "resolved"),
        )
        .expect("task file");
    }
    fs::write(crate::layout::pinned_workflow(&issue), CLEANUP_WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "issue"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let mut worktrees = Vec::new();
    for task in opened.tasks() {
        let worktree = TaskWorktree::create(&repo, task).expect("worktree created");
        // The engine records the branch on the task file before a session
        // starts; cleanup removes only a recorded branch, never a title guess.
        record_branch(&issue, task.number, &worktree.branch);
        let name = format!("{}.txt", task.number);
        fs::write(worktree.path.join(&name), "work\n").expect("work file");
        run_git(&worktree.path, &["add", name.as_str()]);
        run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
        // A squash merge, as the flow's merge queue lands a task (K01): the
        // branch tip is not an ancestor of `main`, so cleanup must force-delete
        // a branch it knows the task landed from.
        let tip = run_git(&worktree.path, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        run_git(
            &root,
            &["merge", "--squash", "--quiet", worktree.branch.as_str()],
        );
        let message = format!(
            "flow: merge task {:02} ({})\n\nSquashed task branch `{}` at {tip}.\n\n\
             Flow-Branch: {}\nFlow-Tip: {tip}\n",
            task.number, worktree.branch, worktree.branch, worktree.branch
        );
        run_git(&root, &["commit", "--quiet", "-m", &message]);
        let landed = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        Issue::open(&issue)
            .expect("issue opens")
            .set_merged(task.number, &landed)
            .expect("merged recorded");
        worktrees.push(worktree);
    }

    let workflow = Workflow::parse(CLEANUP_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    for worktree in &worktrees {
        assert!(
            !worktree.path.exists(),
            "{} is gone",
            worktree.path.display()
        );
        let listed = run_git(&root, &["branch", "--list", worktree.branch.as_str()]);
        assert!(
            listed.trim().is_empty(),
            "the merged branch `{}` is deleted",
            worktree.branch
        );
    }
    let document = run_md(&issue);
    assert!(
        document.body.contains("| cleanup | - | 1 | done |"),
        "{}",
        document.body
    );
}

#[test]
fn a_conflict_runs_the_conflict_step_between_two_attempts() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), CONFLICT_WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("shared.txt"), "task\n").expect("task side");
    run_git(&worktree.path, &["add", "shared.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task side"]);
    fs::write(root.join("shared.txt"), "main\n").expect("main side");
    run_git(&root, &["add", "shared.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "main side"]);

    let harness = ConflictHarness {
        issue: issue.clone(),
        calls: Arc::new(Mutex::new(Vec::new())),
        running: Arc::new(Mutex::new(Vec::new())),
    };

    let workflow = Workflow::parse(CONFLICT_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(
        *runner.harness().calls.lock().expect("calls lock"),
        vec!["code", "resolve-conflict"],
        "the conflict step runs once, between the two merge attempts"
    );
    assert_eq!(
        *runner.harness().running.lock().expect("running lock"),
        vec!["merge@01, resolve-conflict@01".to_owned()],
        "the merge's turn names both steps while its resolver works"
    );
    let document = run_md(&issue);
    for row in [
        "| merge | 01 | 1 | conflicted |",
        "| resolve-conflict | 01 | 1 | done |",
        "| merge | 01 | 2 | conflicted |",
    ] {
        assert!(
            document.body.contains(row),
            "{row} missing:\n{}",
            document.body
        );
    }
}

/// A harness that writes a question for `resolve-conflict` and finishes the
/// way a real conflict session stops and asks; once the answer reaches its
/// prompt, it resolves the branch so the next merge attempt can land.
#[derive(Clone)]
struct AskingConflictHarness {
    issue: PathBuf,
    calls: Arc<Mutex<Vec<StepRequest>>>,
}

impl Harness for AskingConflictHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.calls.lock().expect("calls lock").push(request.clone());
        if request.step.id == "resolve-conflict" {
            if request.prompt.contains("They answered: yes") {
                run_git(&request.workdir, &["reset", "--hard", "--quiet", "main"]);
                let path = request.workdir.join("feature.txt");
                fs::write(&path, "done\n").map_err(|error| crate::Error::io(&path, error))?;
                run_git(&request.workdir, &["add", "feature.txt"]);
                run_git(
                    &request.workdir,
                    &["commit", "--quiet", "-m", "resolved with the answer"],
                );
            } else {
                let dir = self.issue.join("questions");
                fs::create_dir_all(&dir).map_err(|error| crate::Error::io(&dir, error))?;
                let path = dir.join("ask-resolve-conflict-task-01.md");
                fs::write(
                    &path,
                    "---\nkind: question\nasked_by: resolve-conflict\ntask: 01\n\
                         state: open\n---\n\n# Question 01: keep both sides?\n\n\
                         Both sides changed `shared.txt`.\n",
                )
                .map_err(|error| crate::Error::io(&path, error))?;
            }
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

/// A conflict workflow whose conflict step declares a `verdict_changes`
/// edge back to `code`, so its own artifact can send the work back.
const CONFLICT_WITH_VERDICT_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
on_conflict = "resolve-conflict"

[[step]]
id = "resolve-conflict"
kind = "harness"
skill = "merge-conflict"
per_task = true
produces = "conflict.md"
depends_on = ["merge"]
edges = [{ to = "code", when = "verdict_changes", max = 2 }]
"#;

/// A harness whose conflict step writes `conflict.md` with a verdict, and
/// whose code step records that it ran again.
#[derive(Clone)]
struct VerdictConflictHarness {
    issue: PathBuf,
    verdicts: Arc<Mutex<Vec<String>>>,
    /// How many times `code` has run; the second run resets the branch onto
    /// `main` so the retried merge sees no conflict and can land.
    code_runs: Arc<Mutex<u32>>,
}

impl Harness for VerdictConflictHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        if request.step.id == "code" {
            let run = {
                let mut runs = self.code_runs.lock().expect("code runs lock");
                *runs += 1;
                *runs
            };
            if run > 1 {
                run_git(&request.workdir, &["reset", "--hard", "--quiet", "main"]);
                let path = request.workdir.join("feature.txt");
                fs::write(&path, "done\n").map_err(|error| crate::Error::io(&path, error))?;
                run_git(&request.workdir, &["add", "feature.txt"]);
                run_git(
                    &request.workdir,
                    &["commit", "--quiet", "-m", "task work cleanly based on main"],
                );
            }
        }
        if request.step.id == "resolve-conflict" {
            // The script, in call order; `ready` once it runs out.
            let verdict = {
                let mut verdicts = self.verdicts.lock().expect("verdicts lock");
                if verdicts.is_empty() {
                    "ready".to_owned()
                } else {
                    verdicts.remove(0)
                }
            };
            // A per-task step's artifact carries its task number, the
            // same name `artifact_name` gives the reader.
            let path = self.issue.join("conflict-01.md");
            fs::write(
                &path,
                format!("---\nverdict: {verdict}\n---\n\n# Conflict\n\nBoth sides.\n"),
            )
            .map_err(|error| crate::Error::io(&path, error))?;
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn a_verdict_from_a_step_inside_a_merge_turn_takes_its_edge() {
    // The bug: `apply_report` read a `verdict_changes` artifact and took
    // the edge, while the inline branch a merge's turn uses turned every
    // `Done` into `Done` and returned. The two are one function now, so a
    // named step's `changes` sends the work back exactly as a dispatched
    // step's does.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(
        crate::layout::pinned_workflow(&issue),
        CONFLICT_WITH_VERDICT_WORKFLOW,
    )
    .expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("shared.txt"), "task\n").expect("task side");
    run_git(&worktree.path, &["add", "shared.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task side"]);
    fs::write(root.join("shared.txt"), "main\n").expect("main side");
    run_git(&root, &["add", "shared.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "main side"]);

    let graph = Workflow::parse(CONFLICT_WITH_VERDICT_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(
        &issue,
        graph,
        VerdictConflictHarness {
            issue: issue.clone(),
            // the first conflict sends the work back; after that the
            // step says it is ready, so the run can finish
            verdicts: Arc::new(Mutex::new(vec!["changes".to_owned()])),
            code_runs: Arc::new(Mutex::new(0)),
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    // The verdict edge sends the work back instead of the conflict step
    // reading `done` and the merge retrying the identical branch. The run
    // continues automatically: `code` re-runs, the branch is rebased again and
    // the second merge attempt lands the run.
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let document = run_md(&issue);
    assert!(
        document
            .body
            .contains("| resolve-conflict | 01 | 1 | sent-back:code:verdict_changes |"),
        "the inline verdict took its edge:\n{}",
        document.body
    );

    // `code` is un-completed for the task, which is what makes the next pass
    // run it again: an edge that recorded its row but left the target done
    // would send nothing back. `Looped` must not mark the merge done either.
    assert!(
        document.body.contains("| code | 01 | 2 | done |"),
        "code re-ran after the verdict sent the work back:\n{}",
        document.body
    );
    assert!(
        document.body.contains("| merge | 01 | 2 | merged |"),
        "the merge landed on the attempt after the rework:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge | 01 | 1 | merged |"),
        "the looped merge turn did not mark the merge done:\n{}",
        document.body
    );
    let issue = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        issue.task(1).expect("task 1").status,
        Status::Resolved,
        "the task resolved only after the reworked branch landed"
    );
    assert!(
        root.join("feature.txt").is_file(),
        "the reworked branch landed on main"
    );
}

#[test]
fn a_conflict_step_that_asks_a_question_blocks_with_a_repair_naming_it() {
    // ADR-0025 with D3: a merge cannot hold its turn open for a person, so an
    // open question blocks the run with a repair naming the question instead
    // of reporting `waiting`. The question file stays `open`, and resuming
    // while it is open must not start another session or spend a merge
    // attempt on the unchanged branch.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), CONFLICT_WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("shared.txt"), "task\n").expect("task side");
    run_git(&worktree.path, &["add", "shared.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task side"]);
    fs::write(root.join("shared.txt"), "main\n").expect("main side");
    run_git(&root, &["add", "shared.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "main side"]);

    let graph = Workflow::parse(CONFLICT_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(
        &issue,
        graph.clone(),
        AskingConflictHarness {
            issue: issue.clone(),
            calls: Arc::new(Mutex::new(Vec::new())),
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    let status = runner.run().expect("run");
    assert_eq!(
        status,
        RunStatus::Blocked,
        "the merge blocks on a named step's open question"
    );

    // The question file is still open, waiting for a person.
    let question = issue.join("questions/ask-resolve-conflict-task-01.md");
    let document = Document::read(&question).expect("the question was written");
    assert_eq!(document.front.get("state"), Some("open"));

    // A repair names the question, so the blocked-looking record still
    // tells a person what the merge is waiting on.
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| {
            text.contains("questions/ask-resolve-conflict-task-01.md")
                && text.contains("resolve-conflict")
        });
    assert!(
        named,
        "a repair names the question and the step that asked it"
    );

    // The record says `blocked` and names the question rather than stopping on
    // a bare block.
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document
            .body
            .contains("questions/ask-resolve-conflict-task-01.md"),
        "the record names what it waits on:\n{}",
        document.body
    );
    assert!(
        document.body.contains("| merge | 01 | 1 | conflicted |"),
        "{}",
        document.body
    );
    assert!(
        document
            .body
            .contains("| resolve-conflict | 01 | 1 | waiting |"),
        "the named resolver recorded its own waiting row:\n{}",
        document.body
    );

    // Resuming while the question is still open must not start another
    // session or spend a merge attempt: the merge's named step is waiting on
    // the person, not on the branch.
    drop(runner);
    let mut config = RunnerConfig::new(&issue, graph.clone(), FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut still = Runner::resume(config).expect("resume");
    assert_eq!(still.run().expect("still blocked"), RunStatus::Blocked);
    assert!(
        still.harness().calls().is_empty(),
        "an open question stops the merge's named step from starting again"
    );
    let document = run_md(&issue);
    assert!(
        !document.body.contains("| merge | 01 | 2 |"),
        "the merge did not spend another attempt while its question was open:\n{}",
        document.body
    );
}

#[test]
fn an_answered_merge_question_runs_the_named_step_before_the_next_merge_attempt() {
    // D3: once the answer is written, the next merge turn runs the named step
    // with the answer before trying the merge again. With `max_attempts = 2`
    // the answered question must not block before the step runs, and the
    // retried merge continues the attempt numbers the record already spent.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), CONFLICT_WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("shared.txt"), "task\n").expect("task side");
    run_git(&worktree.path, &["add", "shared.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task side"]);
    fs::write(root.join("shared.txt"), "main\n").expect("main side");
    run_git(&root, &["add", "shared.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "main side"]);

    let graph = Workflow::parse(CONFLICT_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(
        &issue,
        graph.clone(),
        AskingConflictHarness {
            issue: issue.clone(),
            calls: Arc::new(Mutex::new(Vec::new())),
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    // Answer the question: the next merge turn runs the resolver with the
    // answer first, and only then attempts the merge again.
    let question = issue.join("questions/ask-resolve-conflict-task-01.md");
    let mut answered = Document::read(&question).expect("question parses");
    answered.front.set("answer", "yes");
    answered.front.set("state", "answered");
    answered.write_atomic(&question).expect("answer is written");
    let harness = AskingConflictHarness {
        issue: issue.clone(),
        calls: Arc::new(Mutex::new(Vec::new())),
    };
    let calls = Arc::clone(&harness.calls);
    let mut config = RunnerConfig::new(&issue, graph, harness.clone());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(
        resumed.run().expect("resumed run"),
        RunStatus::Done,
        "the answered question did not block before the step ran"
    );

    // The resolver ran first, with the answer in its prompt and at its own
    // next attempt; the merge was not retried before it.
    let calls = calls.lock().expect("calls lock").clone();
    assert_eq!(calls.len(), 1, "only the named resolver ran: {calls:?}");
    assert_eq!(calls[0].step.id, "resolve-conflict");
    assert_eq!(
        calls[0].attempt, 2,
        "the resolver continues its own attempts"
    );
    assert!(
        calls[0].prompt.contains("They answered: yes"),
        "the resolver receives the answer:\n{}",
        calls[0].prompt
    );
    assert!(
        calls[0].prompt.contains("keep both sides"),
        "the prompt carries the question's title:\n{}",
        calls[0].prompt
    );

    let document = run_md(&issue);
    assert!(
        document
            .body
            .contains("| resolve-conflict | 01 | 2 | done |"),
        "the resolver finished with its answer:\n{}",
        document.body
    );
    assert!(
        document.body.contains("| merge | 01 | 2 | merged |"),
        "the merge landed on attempt 2:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge | 01 | 2 | conflicted |"),
        "the question did not waste a merge attempt:\n{}",
        document.body
    );
    let resolved_at = document
        .body
        .find("| resolve-conflict | 01 | 2 | done |")
        .expect("resolver row");
    let merged_at = document
        .body
        .find("| merge | 01 | 2 | merged |")
        .expect("merged row");
    assert!(
        resolved_at < merged_at,
        "the resolver ran before the merge attempt:\n{}",
        document.body
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::Resolved,
        "the task resolved after the answered repair landed"
    );
    let document = Document::read(&question).expect("question parses");
    assert_eq!(
        document.front.get("state"),
        Some("consumed"),
        "the answer was consumed once the step read it"
    );
}

#[test]
fn an_empty_task_branch_blocks_instead_of_resolving() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);

    let repo = Repo::open(&root).expect("repo opens");
    // The worktree exists and the code step committed nothing into it: the
    // branch is still at `main`, which is what a task pointing at another
    // checkout looks like from this repository.
    TaskWorktree::create(
        &repo,
        Issue::open(&issue)
            .expect("issue opens")
            .task(1)
            .expect("task 1"),
    )
    .expect("worktree created");

    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "analyzed".to_owned(),
        },
    );
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );

    let workflow = Workflow::parse(MERGE_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let opened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        opened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "nothing landed, so the task must not resolve"
    );
    let document = run_md(&issue);
    assert!(
        document.body.contains("| merge | 01 | 1 | empty |"),
        "{}",
        document.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("has no commits to merge"), "{repair}");
    assert!(
        repair.contains(&root.display().to_string()),
        "the summary names the repository it measured: {repair}"
    );
}

/// A test harness that acts like a real coding session: it writes its work
/// into the workdir and commits it, so the branch has something to merge.
#[derive(Default, Clone)]
pub(crate) struct CommittingHarness {
    calls: Arc<Mutex<Vec<StepRequest>>>,
}

impl CommittingHarness {
    /// Every request this harness has received, in order.
    fn calls(&self) -> Vec<StepRequest> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl Harness for CommittingHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.calls.lock().expect("calls lock").push(request.clone());
        if request.step.id == "analyze" {
            fs::write(request.issue.join("spec.md"), "# Spec\n").expect("spec artifact");
        }
        if request.step.per_task {
            fs::write(request.workdir.join("feature.txt"), "done\n").expect("feature file");
            run_git(&request.workdir, &["add", "feature.txt"]);
            run_git(&request.workdir, &["commit", "--quiet", "-m", "task work"]);
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn the_engine_creates_a_worktree_on_first_use() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let workflow = Workflow::parse(MERGE_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, CommittingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    config.max_attempts = 2;
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let worktrees: Vec<_> = fs::read_dir(root.join(".worktrees"))
        .expect("the engine created .worktrees")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .collect();
    assert_eq!(worktrees.len(), 1, "one worktree for the one task");
    assert!(root.join("feature.txt").is_file(), "the branch landed");
    let task_file = fs::read_to_string(issue.join("issues/01-first.md")).expect("task file");
    assert!(
        task_file.contains("**Branch:** agent/01-first-task"),
        "the branch is recorded before the session starts: {task_file}"
    );

    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 2);
    assert!(
        calls[1].workdir.starts_with(root.join(".worktrees")),
        "code ran in {}",
        calls[1].workdir.display()
    );
}

#[test]
fn a_worktree_left_by_another_plan_is_not_adopted() {
    // The regression this guards: `create` used to return the first
    // worktree whose branch carried the `agent/01-` prefix, so a run whose
    // task 01 was a different title worked — and merged — another plan's
    // branch. The run must make its own and leave the leftover alone.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let mut another = opened.task(1).expect("task 1").clone();
    another.title = "Another plan's task".to_owned();
    let leftover = TaskWorktree::create(&repo, &another).expect("leftover worktree");
    fs::write(leftover.path.join("stale.txt"), "stale\n").expect("stale file");
    run_git(&leftover.path, &["add", "stale.txt"]);
    run_git(&leftover.path, &["commit", "--quiet", "-m", "another plan"]);

    let workflow = Workflow::parse(MERGE_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, CommittingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let task_file = fs::read_to_string(issue.join("issues/01-first.md")).expect("task file");
    assert!(
        task_file.contains("**Branch:** agent/01-first-task"),
        "the run recorded its own branch: {task_file}"
    );
    assert!(
        !task_file.contains("agent/01-another"),
        "the leftover's branch is not this task's: {task_file}"
    );
    assert!(root.join("feature.txt").is_file(), "the run's work landed");
    assert!(
        !root.join("stale.txt").exists(),
        "the leftover's work was not merged"
    );
    assert!(
        leftover.path.join("stale.txt").exists(),
        "the leftover is untouched"
    );
}

#[test]
fn a_checkout_on_another_branch_is_refused_before_any_session_or_merge() {
    // EN-03: starting on a branch other than `main` used to spend sessions and
    // then block at the merge; the start preflight refuses it up front, before
    // a session or a repair is written. (A checkout that switches away after
    // the start is still caught by the merge queue itself.)
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree =
        TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree created");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    run_git(&root, &["checkout", "-b", "somewhere-else"]);

    let harness = FakeHarness::new();
    let probe = harness.clone();
    let workflow = Workflow::parse(MERGE_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let error = match Runner::new(config) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("a checkout on another branch is refused at the start"),
    };
    assert!(error.contains("somewhere-else"), "{error}");
    assert!(error.contains("not `main`"), "{error}");
    assert!(error.contains("check out `main`"), "{error}");
    assert!(
        probe.calls().is_empty(),
        "no session started on the off-main checkout"
    );
    assert!(!issue.join("run.md").exists(), "no run record was written");
    assert!(!issue.join("repairs").exists(), "no repair was written");
    assert_eq!(
        run_git(
            &root,
            &[
                "log",
                "--format=%s",
                "--grep=^flow: merge task",
                "somewhere-else"
            ]
        )
        .trim(),
        "",
        "nothing merged into the wrong branch"
    );
}

#[test]
fn a_merge_runs_every_gate_above_it() {
    // `merge` depends on `code`, which waits for `test`, which waits for
    // `lint`: the merge re-runs both gates, not only its direct dependency.
    // Both gates measure the task branch, so both are per task.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "lint"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["lint"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["test"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["code"]
"#,
    );
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let runner = Runner::new(config).expect("runner");
    let merge = runner
        .workflow
        .step("merge")
        .expect("the graph names a merge step");
    let gates: Vec<String> = runner
        .merge_gates(merge)
        .expect("the gates resolve")
        .into_iter()
        .map(|gate| gate.name)
        .collect();
    assert_eq!(
        gates,
        vec!["lint".to_owned(), "test".to_owned()],
        "the merge runs the whole gate chain in declaration order"
    );
}

#[test]
fn a_merge_does_not_re_run_a_gate_that_is_not_per_task() {
    // A gate declared for the whole run acts once (ADR-0019): `bump` is not
    // per task, so the merge must leave it out and re-run only the gates
    // that measure the task branch, in declaration order.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "bump"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5

[[step]]
id = "lint"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
"#,
    );
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let runner = Runner::new(config).expect("runner");
    let merge = runner
        .workflow
        .step("merge")
        .expect("the graph names a merge step");
    let gates: Vec<String> = runner
        .merge_gates(merge)
        .expect("the gates resolve")
        .into_iter()
        .map(|gate| gate.name)
        .collect();
    assert_eq!(
        gates,
        vec!["lint".to_owned(), "test".to_owned()],
        "the merge re-runs only the per-task gates, in declaration order"
    );
    assert!(
        !gates.iter().any(|gate| gate == "bump"),
        "a gate declared for the whole run does not run again per task: {gates:?}"
    );
}

#[test]
fn the_shipped_template_runs_only_its_per_task_gates_at_merge() {
    // The merge queue measures the repository's own template, where the
    // checks are per task but the run-wide `bump` is not (ADR-0019). The
    // assertion holds whether `bump` is a harness step or the non-per-task
    // gate the template ships it as next.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.flow/workflow.toml");
    let graph = Workflow::read(&path).expect("the repository's own template parses");
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let runner = Runner::new(config).expect("runner");
    let merge = runner
        .workflow
        .step("merge")
        .expect("the shipped template names a merge step");
    let gates: Vec<String> = runner
        .merge_gates(merge)
        .expect("the gates resolve")
        .into_iter()
        .map(|gate| gate.name)
        .collect();
    assert_eq!(
        gates,
        vec![
            "version".to_owned(),
            "fmt".to_owned(),
            "clippy".to_owned(),
            "test".to_owned()
        ],
        "the merge re-runs the repository's own checks, in declaration order"
    );
    assert!(
        !gates.iter().any(|gate| gate == "bump"),
        "the run-wide bump is not re-run per task: {gates:?}"
    );
}

/// A workflow whose only step is the merge queue for one task.
fn merge_only_workflow(push: bool) -> String {
    format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
push = {push}
depends_on = []
"#
    )
}

/// A conflict step that always sends its work back with `verdict: changes`.
#[derive(Clone)]
struct ChangingConflictHarness {
    issue: PathBuf,
}

impl Harness for ChangingConflictHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        if request.step.id == "resolve-conflict" {
            let path = self.issue.join("conflict-01.md");
            fs::write(
                &path,
                "---\nverdict: changes\n---\n\n# Conflict\n\nBoth sides.\n",
            )
            .map_err(|error| crate::Error::io(&path, error))?;
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn a_stopped_inline_repair_returns_its_status_without_marking_the_merge_done() {
    // The resolver's edge has a budget of one with `on_exhausted = "block"`.
    // Its second `changes` verdict spends the edge: the inline step returns
    // `Stopped(Blocked)`, and the merge turn must return that status rather
    // than recording the merge as done.
    const STOPPED_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
on_conflict = "resolve-conflict"

[[step]]
id = "resolve-conflict"
kind = "harness"
skill = "merge-conflict"
per_task = true
produces = "conflict.md"
depends_on = ["merge"]
edges = [{ to = "code", when = "verdict_changes", max = 1, on_exhausted = "block" }]
"#;
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), STOPPED_WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("shared.txt"), "task\n").expect("task side");
    run_git(&worktree.path, &["add", "shared.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task side"]);
    fs::write(root.join("shared.txt"), "main\n").expect("main side");
    run_git(&root, &["add", "shared.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "main side"]);

    let graph = Workflow::parse(STOPPED_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(
        &issue,
        graph,
        ChangingConflictHarness {
            issue: issue.clone(),
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Blocked,
        "the spent edge's Stopped(Blocked) status reached the drive loop"
    );
    let document = run_md(&issue);
    assert!(
        document
            .body
            .contains("| resolve-conflict | 01 | 2 | blocked |"),
        "the exhausted edge recorded its blocked row:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge | 01 | 2 | merged |"),
        "an inline Stopped turn never marks the merge done:\n{}",
        document.body
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task stays unresolved"
    );
    assert_eq!(
        fs::read_to_string(root.join("shared.txt")).expect("shared.txt on main"),
        "main\n",
        "the branch was never merged into main"
    );
    assert_eq!(
        run_git(&root, &["log", "--merges", "--format=%s", "main"]).trim(),
        "",
        "main received no merge commit"
    );
}

/// A harness whose `code` step commits the task branch and then locks the main
/// repository's index, so the merge turn's first record commit fails.
#[derive(Clone)]
struct LockingHarness {
    root: PathBuf,
}

impl Harness for LockingHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        if request.step.id == "code" {
            let path = request.workdir.join("feature.txt");
            fs::write(&path, "done\n").map_err(|error| crate::Error::io(&path, error))?;
            run_git(&request.workdir, &["add", "feature.txt"]);
            run_git(&request.workdir, &["commit", "--quiet", "-m", "task work"]);
            let lock = self.root.join(".git/index.lock");
            fs::write(&lock, "locked\n").map_err(|error| crate::Error::io(&lock, error))?;
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn a_failed_engine_commit_in_the_merge_loop_records_a_blocked_turn() {
    const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["code"]
"#;
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);

    let repo = Repo::open(&root).expect("repo opens");
    let graph = Workflow::parse(WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, LockingHarness { root: root.clone() });
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(
        runner.run().expect("a failed commit is not a run error"),
        RunStatus::Blocked
    );
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert_eq!(
        document.front.get("running"),
        None,
        "the blocked record has no stale running entry:\n{}",
        document.body
    );
    assert!(
        document.body.contains("| merge | 01 | 1 | blocked |"),
        "the failed commit recorded a blocked merge row:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge | 01 | 1 | merged |"),
        "{}",
        document.body
    );
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| {
            text.contains("could not record its work") && text.contains("outcome: blocked")
        });
    assert!(
        named,
        "a repair records the failed engine commit with a blocked outcome"
    );
    let opened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        opened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task stays unresolved"
    );
    let _ = fs::remove_file(root.join(".git/index.lock"));
}

/// A conflict/gate repair step that asks a question first and, once the
/// answer reaches its prompt, fixes the task branch.
#[derive(Clone)]
struct AskingFixerHarness {
    issue: PathBuf,
    calls: Arc<Mutex<Vec<StepRequest>>>,
}

impl Harness for AskingFixerHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.calls.lock().expect("calls lock").push(request.clone());
        if request.step.id == "fix" {
            if request.prompt.contains("They answered: yes") {
                let path = request.workdir.join("fix.txt");
                fs::write(&path, "fixed\n").map_err(|error| crate::Error::io(&path, error))?;
                run_git(&request.workdir, &["add", "fix.txt"]);
                run_git(
                    &request.workdir,
                    &["commit", "--quiet", "-m", "fix the gate"],
                );
            } else {
                let dir = self.issue.join("questions");
                fs::create_dir_all(&dir).map_err(|error| crate::Error::io(&dir, error))?;
                let path = dir.join("ask-fix-task-01.md");
                fs::write(
                    &path,
                    "---\nkind: question\nasked_by: fix\ntask: 01\n\
                         state: open\n---\n\n# Question 01: use the spare?\n\n\
                         The gate needs a file only a person can choose.\n",
                )
                .map_err(|error| crate::Error::io(&path, error))?;
            }
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn an_answered_fixer_question_runs_the_fixer_before_the_next_merge_attempt() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let marker = dir.path().join("gate-ran");
    let text = format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "if [ -f '{marker}' ]; then test -f fix.txt; else touch '{marker}'; fi"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["test"]
on_gate_failed = "fix"

[[step]]
id = "fix"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["merge"]
"#,
        marker = marker.display()
    );
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(
        &issue,
        graph.clone(),
        AskingFixerHarness {
            issue: issue.clone(),
            calls: Arc::new(Mutex::new(Vec::new())),
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let question = issue.join("questions/ask-fix-task-01.md");
    let mut answered = Document::read(&question).expect("question parses");
    answered.front.set("answer", "yes");
    answered.front.set("state", "answered");
    answered.write_atomic(&question).expect("answer is written");
    let harness = AskingFixerHarness {
        issue: issue.clone(),
        calls: Arc::new(Mutex::new(Vec::new())),
    };
    let calls = Arc::clone(&harness.calls);
    let mut config = RunnerConfig::new(&issue, graph, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(
        resumed.run().expect("resumed run"),
        RunStatus::Done,
        "the answered fixer question did not block before the fixer ran"
    );
    let calls = calls.lock().expect("calls lock").clone();
    assert_eq!(calls.len(), 1, "only the fixer ran: {calls:?}");
    assert_eq!(calls[0].step.id, "fix");
    assert_eq!(calls[0].attempt, 2);
    assert!(
        calls[0].prompt.contains("They answered: yes"),
        "the fixer receives the answer:\n{}",
        calls[0].prompt
    );
    let document = run_md(&issue);
    for row in [
        "| merge | 01 | 1 | gate-failed |",
        "| fix | 01 | 1 | waiting |",
        "| fix | 01 | 2 | done |",
        "| merge | 01 | 2 | merged |",
    ] {
        assert!(
            document.body.contains(row),
            "{row} missing:\n{}",
            document.body
        );
    }
    assert!(
        !document.body.contains("| merge | 01 | 2 | gate-failed |"),
        "the question did not waste a merge attempt:\n{}",
        document.body
    );
    let fix_at = document
        .body
        .find("| fix | 01 | 2 | done |")
        .expect("fixer row");
    let merged_at = document
        .body
        .find("| merge | 01 | 2 | merged |")
        .expect("merged row");
    assert!(
        fix_at < merged_at,
        "the fixer ran before the merge attempt:\n{}",
        document.body
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::Resolved,
        "the task resolved after the fixer's commit landed"
    );
    assert!(root.join("fix.txt").is_file(), "the fix landed on main");
}

#[test]
fn an_already_merged_branch_is_reconciled_and_resolves_the_task() {
    // The merge landed before the run recorded it (a crash between `git merge`
    // and the row). A fresh run over the same record reconciles it: the task
    // resolves, the `merged` row is written, and no second merge commit is
    // made.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(
        crate::layout::pinned_workflow(&issue),
        merge_only_workflow(false),
    )
    .expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    let tip = run_git(&worktree.path, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    run_git(
        &root,
        &["merge", "--squash", "--quiet", worktree.branch.as_str()],
    );
    let message = format!(
        "flow: merge task 01 ({})\n\nSquashed task branch `{}` at {tip}.\n\n\
         Flow-Branch: {}\nFlow-Tip: {tip}\n",
        worktree.branch, worktree.branch, worktree.branch
    );
    run_git(&root, &["commit", "--quiet", "-m", &message]);
    let graph = Workflow::parse(&merge_only_workflow(false)).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        document.body.contains("| merge | 01 | 1 | merged |"),
        "reconciliation writes the merged row:\n{}",
        document.body
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::Resolved,
        "the task whose merge landed before the crash is resolved"
    );
    assert_eq!(
        run_git(
            &root,
            &["log", "--format=%s", "--grep=^flow: merge task", "main"]
        )
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
        .to_string()
        .trim()
        .parse::<u32>()
        .expect("merge count"),
        1,
        "reconciliation makes no second merge commit"
    );
}

#[test]
fn an_already_merged_branch_with_push_reports_a_push_failure() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = merge_only_workflow(true);
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    run_git(
        &root,
        &[
            "merge",
            "--no-ff",
            "--quiet",
            "-m",
            "flow: merge task 01",
            worktree.branch.as_str(),
        ],
    );

    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| text.contains("already merged") && text.contains("push"));
    assert!(
        named,
        "the push failure is reported through the normal repair path"
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "a failed push leaves the task unresolved"
    );
}

#[test]
fn a_branch_whose_patches_already_landed_is_not_resolved_or_marked_merged() {
    // The branch's commit is a duplicate of a patch already on main: the
    // rebase drops it and the branch becomes level with main. That is not a
    // merge: the task stays unresolved and no `merged` row is written.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(
        crate::layout::pinned_workflow(&issue),
        merge_only_workflow(false),
    )
    .expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    fs::write(root.join("feature.txt"), "done\n").expect("duplicate patch on main");
    run_git(&root, &["add", "feature.txt"]);
    run_git(
        &root,
        &["commit", "--quiet", "-m", "the same patch on main"],
    );
    let graph = Workflow::parse(&merge_only_workflow(false)).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("| merge | 01 | 1 | empty |"),
        "the dropped-patch branch is not a merge:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merged |"),
        "no merged row is written:\n{}",
        document.body
    );
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| text.contains("has no commits to merge"));
    assert!(named, "the repair names the empty branch");
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "a branch whose patches were already on main does not resolve the task"
    );
    assert_eq!(
        run_git(&root, &["log", "--merges", "--format=%s", "main"]).trim(),
        "",
        "no merge commit was created"
    );
}

#[test]
fn a_gate_that_leaves_the_task_worktree_dirty_blocks_before_merging() {
    const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "touch stray.txt"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["test"]
"#;
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let repo = Repo::open(&root).expect("repo opens");
    let graph = Workflow::parse(WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, CommittingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("| merge | 01 | 1 | dirty |"),
        "the dirty worktree is a refusal, not a merge:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge | 01 | 1 | merged |"),
        "{}",
        document.body
    );
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| text.contains("stray.txt") && text.contains("uncommitted changes"));
    assert!(named, "the repair names the dirty path");
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task stays unresolved"
    );
    assert_eq!(
        run_git(&root, &["log", "--merges", "--format=%s", "main"]).trim(),
        "",
        "main receives no merge commit"
    );
    assert!(
        !root.join("feature.txt").exists(),
        "the gate's uncommitted work was not silently dropped by a merge"
    );
}

#[test]
fn a_gate_that_switches_the_main_checkout_blocks_with_a_repair_naming_the_branch() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "git -C '{root}' checkout --quiet -b gate-switched"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["test"]
"#,
        root = root.display()
    );
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let repo = Repo::open(&root).expect("repo opens");
    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, CommittingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| text.contains("gate-switched") && text.contains("could not finish"));
    assert!(named, "the repair names the branch the checkout moved to");
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task stays unresolved"
    );
    assert_eq!(
        run_git(&root, &["log", "--merges", "--format=%s", "main"]).trim(),
        "",
        "main receives no merge commit"
    );
    assert!(
        !root.join("feature.txt").exists(),
        "the merge never landed the branch"
    );
}

#[test]
fn a_gate_that_dirties_the_main_checkout_blocks_with_a_repair_naming_the_path() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let stray = root.join("stray-main.txt");
    let text = format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "touch '{stray}'"
cwd = "."
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["test"]
"#,
        stray = stray.display()
    );
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let repo = Repo::open(&root).expect("repo opens");
    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, CommittingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("| merge | 01 | 1 | dirty |"),
        "the dirty main checkout is a refusal:\n{}",
        document.body
    );
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| text.contains("stray-main.txt"));
    assert!(named, "the repair names the dirty path");
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task stays unresolved"
    );
    assert_eq!(
        run_git(&root, &["log", "--merges", "--format=%s", "main"]).trim(),
        "",
        "main receives no merge commit"
    );
}

#[test]
fn a_task_resolved_before_its_merged_row_never_gives_a_named_repair_ordinary_work() {
    // The crash window task 06 closes: `resolve_task` ran before the record
    // could write `merged` (or before it was committed). The task is resolved
    // and the merge commit exists; resuming must not hand the merge's named
    // repair step an ordinary job on the still-ready task.
    const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = []
on_conflict = "resolve"

[[step]]
id = "resolve"
kind = "harness"
skill = "merge-conflict"
per_task = true
depends_on = ["merge"]
"#;
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    let tip = run_git(&worktree.path, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    run_git(
        &root,
        &["merge", "--squash", "--quiet", worktree.branch.as_str()],
    );
    let message = format!(
        "flow: merge task 01 ({})\n\nSquashed task branch `{}` at {tip}.\n\n\
         Flow-Branch: {}\nFlow-Tip: {tip}\n",
        worktree.branch, worktree.branch, worktree.branch
    );
    run_git(&root, &["commit", "--quiet", "-m", &message]);
    // The crash left the task resolved but wrote no `merged` row.
    let mut tasks = Issue::open(&issue).expect("issue opens");
    tasks
        .set_status(1, Status::Resolved)
        .expect("task resolved");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "crash window"]);

    let graph = Workflow::parse(WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(
        runner.harness().calls().is_empty(),
        "the merge's named repair step received no ordinary work"
    );
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    // The task's merge verifies in git but has no `merged` row yet: the merge
    // step runs once to reconcile the record (AlreadyMerged), never the
    // named repair step.
    assert!(
        document.body.contains("| merge | 01 | 1 | merged |"),
        "the merge re-ran only to record its row:\n{}",
        document.body
    );
    assert_eq!(
        run_git(
            &root,
            &["log", "--format=%s", "--grep=^flow: merge task", "main"]
        )
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
        .to_string()
        .trim()
        .parse::<u32>()
        .expect("merge count"),
        1,
        "the landed merge is not repeated"
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::Resolved,
        "the task remains resolved"
    );
}

#[test]
fn a_landed_task_is_one_commit_on_main_with_the_ledger_folded_in() {
    // K01: no `flow: record` or `flow: resolve` commit; the task's squash
    // commit carries the issue folder, and the branch stays.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree =
        TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree created");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    fs::write(worktree.path.join("feature.txt"), "done, reviewed\n").expect("review fix");
    run_git(&worktree.path, &["commit", "--quiet", "-am", "review fix"]);

    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "analyzed".to_owned(),
        },
    );
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );
    let graph = workflow(MERGE_WORKFLOW);
    let mut config = RunnerConfig::new(&issue, graph, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let subjects = run_git(&root, &["log", "--format=%s", "main"]);
    assert!(
        !subjects.contains("flow: record") && !subjects.contains("flow: resolve"),
        "no separate ledger commits: {subjects}"
    );
    assert_eq!(
        subjects
            .lines()
            .filter(|line| line.starts_with("flow: merge task"))
            .count(),
        1,
        "one task, one task commit: {subjects}"
    );
    let task_commit = run_git(
        &root,
        &["log", "--format=%H", "--grep=^flow: merge task 01", "main"],
    )
    .trim()
    .to_owned();
    let files = run_git(&root, &["show", "--name-only", "--format=", &task_commit]);
    assert!(files.contains("feature.txt"), "{files}");
    assert!(
        files.contains(".scratch/demo/run.md")
            && files.contains(".scratch/demo/issues/01-first.md"),
        "the ledger is in the task commit: {files}"
    );
    let task_file = fs::read_to_string(issue.join("issues/01-first.md")).expect("task file");
    assert!(task_file.contains("resolved"), "{task_file}");
    assert!(
        !run_git(&root, &["branch", "--list", &worktree.branch])
            .trim()
            .is_empty(),
        "the task branch is kept until cleanup"
    );
    assert_eq!(run_git(&root, &["status", "--porcelain"]), "");
}

#[test]
fn an_oversized_agents_file_blocks_the_session_before_it_starts() {
    // K09: an AGENTS.md over 32 KiB stops the harness step with a repair.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(root.join("AGENTS.md"), "x".repeat(32 * 1024 + 1)).expect("AGENTS.md");
    run_git(&root, &["add", "AGENTS.md"]);
    run_git(&root, &["commit", "--quiet", "-m", "agents"]);

    let repo = Repo::open(&root).expect("repo opens");
    let harness = FakeHarness::new();
    let graph = workflow(MERGE_WORKFLOW);
    let mut config = RunnerConfig::new(&issue, graph, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert!(
        runner.harness().calls().is_empty(),
        "no session starts over the limit"
    );
    let repairs = fs::read_dir(issue.join("repairs"))
        .expect("repairs")
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(repairs.contains("32 KiB"), "{repairs}");
}

#[test]
fn an_agents_file_at_the_limit_is_accepted() {
    let dir = TempDir::new();
    let root = repository(&dir);
    fs::write(root.join("AGENTS.md"), "x".repeat(32 * 1024)).expect("AGENTS.md");
    assert!(crate::run::steps::agents_limit_exceeded(&root).is_none());
    fs::write(root.join("AGENTS.md"), "x".repeat(32 * 1024 + 1)).expect("AGENTS.md");
    assert!(crate::run::steps::agents_limit_exceeded(&root).is_some());
    assert!(crate::run::steps::agents_limit_exceeded(&dir.path().join("absent")).is_none());
}

#[test]
fn two_tasks_land_as_two_commits_on_main_and_keep_their_branches() {
    // K01: two tasks land as two commits on `main`, with no `flow: record` or
    // `flow: resolve` commit, and both branches stay until cleanup.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(
        issue.join("issues/02-second.md"),
        task_text(2, "Second task", "ready-for-agent"),
    )
    .expect("task 2");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "two tasks"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let mut branches = Vec::new();
    for number in [1, 2] {
        let worktree = TaskWorktree::create(&repo, opened.task(number).expect("task"))
            .expect("worktree created");
        record_branch(&issue, number, &worktree.branch);
        let name = format!("feature-{number}.txt");
        fs::write(worktree.path.join(&name), "done\n").expect("feature file");
        run_git(&worktree.path, &["add", name.as_str()]);
        run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
        fs::write(worktree.path.join(&name), "done, reviewed\n").expect("review fix");
        run_git(&worktree.path, &["commit", "--quiet", "-am", "review fix"]);
        branches.push(worktree.branch.clone());
    }
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "branches recorded"]);

    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "analyzed".to_owned(),
        },
    );
    for _ in 0..2 {
        harness.script(
            "code",
            Scripted::Done {
                files: Vec::new(),
                text: "coded".to_owned(),
            },
        );
    }
    let graph = workflow(MERGE_WORKFLOW);
    let mut config = RunnerConfig::new(&issue, graph, harness);
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let subjects = run_git(&root, &["log", "--format=%s", "main"]);
    assert!(
        !subjects.contains("flow: record") && !subjects.contains("flow: resolve"),
        "no separate ledger commits: {subjects}"
    );
    assert!(
        !subjects.lines().any(|line| line == "review fix"),
        "review fixes are squashed, not replayed: {subjects}"
    );
    assert_eq!(
        subjects
            .lines()
            .filter(|line| line.starts_with("flow: merge task"))
            .count(),
        2,
        "two tasks, two task commits: {subjects}"
    );
    for number in [1, 2] {
        assert_eq!(
            fs::read_to_string(root.join(format!("feature-{number}.txt"))).expect("landed"),
            "done, reviewed\n"
        );
    }
    // The first task's commit carries the ledger written up to its merge.
    let first = run_git(
        &root,
        &["log", "--format=%H", "--grep=^flow: merge task 01", "main"],
    );
    let files = run_git(&root, &["show", "--name-only", "--format=", first.trim()]);
    assert!(files.contains(".scratch/demo/run.md"), "{files}");
    for branch in &branches {
        assert!(
            !run_git(&root, &["branch", "--list", branch])
                .trim()
                .is_empty(),
            "{branch} is kept"
        );
    }
    assert_eq!(run_git(&root, &["status", "--porcelain"]), "");
}

/// Make a bare remote under `dir`, add it as `origin` in `root`, and push
/// `main` to it. Returns the remote path.
fn bare_remote(dir: &TempDir, root: &Path) -> PathBuf {
    let remote = dir.path().join("remote.git");
    fs::create_dir(&remote).expect("remote directory");
    run_git(
        &remote,
        &["init", "--bare", "--initial-branch=main", "--quiet"],
    );
    let remote_text = remote.to_str().expect("utf8 remote path");
    run_git(root, &["remote", "add", "origin", remote_text]);
    run_git(root, &["push", "--quiet", "-u", "origin", "main"]);
    remote
}

/// A repair body naming any of `needles`, or `None`.
fn repair_containing(issue: &Path, needles: &[&str]) -> Option<String> {
    let repairs = fs::read_dir(issue.join("repairs")).ok()?;
    for entry in repairs.flatten() {
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if needles.iter().all(|needle| text.contains(needle)) {
            return Some(text);
        }
    }
    None
}

#[cfg(unix)]
#[test]
fn a_failed_push_is_retried_after_a_fix_and_the_run_only_finishes_pushed() {
    // EN-01: a fan-out push failure after a local squash landing leaves the
    // task unresolved with a durable pending-push marker; the person's retry
    // pushes again and the run reports done only once the remote matches.
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = merge_only_workflow(true);
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let remote = bare_remote(&dir, &root);
    let hook = remote.join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().expect("hooks folder")).expect("hooks folder");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("pre-receive hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("hook executable");

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    let remote_before = run_git(&remote, &["rev-parse", "main"]).trim().to_owned();

    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph.clone(), FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("**Record:** push pending: task 01"),
        "the push obligation is durable in run.md:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| merged |"),
        "a failed push does not leave a merged row:\n{}",
        document.body
    );
    assert!(
        repair_containing(&issue, &["push"]).is_some(),
        "the repair names the failed push"
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task stays unresolved while the push is owed"
    );
    assert_eq!(
        run_git(&remote, &["rev-parse", "main"]).trim(),
        remote_before,
        "the remote did not receive the failed push"
    );

    // Fix the remote (the hook rejected the push) and retry.
    fs::remove_file(&hook).expect("remove hook");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.resume = ResumeReason::Retry;
    config.log = Box::new(MemoryLog::new());
    let mut retried = Runner::resume(config).expect("resume");
    assert_eq!(retried.run().expect("retry"), RunStatus::Done);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        document.body.contains("| merge | 01 | 1 | merged |"),
        "the retry's new attempt window records the merged row:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("push pending:"),
        "the successful push clears the obligation:\n{}",
        document.body
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::Resolved,
        "the task resolves only after the push succeeds"
    );
    let merge_commit = run_git(
        &root,
        &["log", "--format=%H", "--grep=^flow: merge task 01", "main"],
    )
    .lines()
    .next()
    .map(str::to_owned)
    .expect("the merge commit");
    assert_eq!(
        run_git(&remote, &["rev-parse", "main"]).trim(),
        merge_commit,
        "the retry pushed the folded merge commit to the remote"
    );
    assert!(
        run_git(&remote, &["show", "main:.scratch/demo/issues/01-first.md"])
            .contains("**Status:** resolved"),
        "the remote carries the folded task record"
    );
}

#[test]
fn a_merge_landed_before_its_record_is_pushed_on_resume() {
    // EN-01 (crash): the squash landed on main before the run recorded it;
    // resuming with `push = true` reconciles it, folds the record in, pushes
    // the final commit and finishes only then.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = merge_only_workflow(true);
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let remote = bare_remote(&dir, &root);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

    // A crashed run had already written its opening record before the merge.
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nmax_attempts: 2\nstatus: running\n\
         started: 2026-12-27T00:00:00Z\nupdated: 2026-12-27T00:00:00Z\n---\n\n\
         # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n",
    )
    .expect("run.md");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "flow: issue demo"]);
    run_git(&root, &["push", "--quiet", "-u", "origin", "main"]);

    // Land the squash (rebase the branch, squash-merge it with the trailers)
    // and stop before the record is written, as a crash there would.
    run_git(&worktree.path, &["rebase", "main"]);
    let tip = run_git(&worktree.path, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    run_git(&root, &["merge", "--squash", "--quiet", &worktree.branch]);
    let body = format!(
        "flow: merge task 01 ({})\n\nSquashed task branch `{}` at {tip}.\n\n\
         Flow-Branch: {}\nFlow-Tip: {tip}\n",
        worktree.branch, worktree.branch, worktree.branch
    );
    run_git(
        &root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "--quiet",
            "-m",
            &body,
        ],
    );

    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("resume");
    assert_eq!(runner.run().expect("resume run"), RunStatus::Done);

    let merge_commit = run_git(
        &root,
        &["log", "--format=%H", "--grep=^flow: merge task 01", "main"],
    )
    .lines()
    .next()
    .map(str::to_owned)
    .expect("the merge commit");
    assert_eq!(
        run_git(&remote, &["rev-parse", "main"]).trim(),
        merge_commit,
        "resume pushed the folded merge commit to the remote"
    );
    assert!(
        run_git(&remote, &["show", "main:.scratch/demo/issues/01-first.md"])
            .contains("**Status:** resolved"),
        "the remote carries the reconciled record"
    );
}

#[test]
fn cleanup_clears_the_gate_proof_cache() {
    // EN-04: the run's gate proofs are cleared at cleanup so a later run
    // cannot skip gates against a stale cache.
    const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = []

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["merge"]
"#;
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    fs::write(crate::layout::pinned_workflow(&issue), WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

    let cache = root.join(".git/warp-flow-cache/gate-tree/task-01");
    fs::create_dir_all(cache.parent().expect("cache parent")).expect("cache dir");
    fs::write(&cache, "{\"revision\":1,\"tree\":\"x\",\"gates\":[]}\n").expect("cache file");

    let graph = Workflow::parse(WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(
        !cache.exists(),
        "cleanup removed the run's gate proof cache"
    );
}

#[test]
fn a_resolved_task_without_a_merged_row_still_pushes_before_closing() {
    // EN-01: a crash between writing `resolved` and the `merged` row must not
    // let the run close while the requested push is owed.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = merge_only_workflow(true);
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let remote = bare_remote(&dir, &root);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    run_git(
        &root,
        &[
            "merge",
            "--no-ff",
            "--quiet",
            "-m",
            "flow: merge task 01",
            worktree.branch.as_str(),
        ],
    );
    // The crash left the task resolved, but no `merged` row or marker exists.
    let mut tasks = Issue::open(&issue).expect("issue opens");
    tasks
        .set_status(1, Status::Resolved)
        .expect("task resolved");

    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let remote_head = run_git(&remote, &["rev-parse", "main"]).trim().to_owned();
    assert_ne!(
        remote_head,
        run_git(&remote, &["rev-list", "--max-parents=0", "main"])
            .lines()
            .next()
            .expect("root"),
        "the owed push reached the remote before the run closed"
    );
    assert!(
        run_git(&remote, &["show", "main:.scratch/demo/issues/01-first.md"])
            .contains("**Status:** resolved"),
        "the remote carries the resolved record"
    );
    let document = run_md(&issue);
    assert!(
        !document.body.contains("push pending:"),
        "the successful push cleared the obligation:\n{}",
        document.body
    );
}

#[test]
fn cleanup_leaves_a_skipped_tasks_branch_and_worktree_in_place() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    for (number, title) in [(1, "First task"), (2, "Second task")] {
        fs::write(
            issue.join(format!("issues/{number:02}-task.md")),
            task_text(number, title, "ready-for-agent"),
        )
        .expect("task file");
    }
    fs::write(crate::layout::pinned_workflow(&issue), CLEANUP_WORKFLOW).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "issue"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let mut worktrees = Vec::new();
    for task in opened.tasks() {
        let worktree = TaskWorktree::create(&repo, task).expect("worktree created");
        record_branch(&issue, task.number, &worktree.branch);
        worktrees.push(worktree);
    }
    // Task 01 lands; task 02 is skipped with its branch/worktree still present.
    let first = &worktrees[0];
    fs::write(first.path.join("1.txt"), "work\n").expect("work file");
    run_git(&first.path, &["add", "1.txt"]);
    run_git(&first.path, &["commit", "--quiet", "-m", "task work"]);
    let tip = run_git(&first.path, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    run_git(
        &root,
        &["merge", "--squash", "--quiet", first.branch.as_str()],
    );
    let message = format!(
        "flow: merge task 01 ({})\n\nSquashed task branch `{}` at {tip}.\n\n\
         Flow-Branch: {}\nFlow-Tip: {tip}\n",
        first.branch, first.branch, first.branch
    );
    run_git(&root, &["commit", "--quiet", "-m", &message]);
    let landed = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let mut opened = Issue::open(&issue).expect("issue opens");
    opened.set_merged(1, &landed).expect("merged recorded");
    opened
        .set_status(1, crate::artifact::Status::Resolved)
        .expect("resolved recorded");
    opened
        .set_skipped(2, "parked for later", "2026-01-01T00:00:00Z")
        .expect("skipped recorded");

    let workflow = Workflow::parse(CLEANUP_WORKFLOW).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    assert!(
        !worktrees[0].path.exists(),
        "the merged task's worktree is removed"
    );
    assert!(
        run_git(&root, &["branch", "--list", worktrees[0].branch.as_str()])
            .trim()
            .is_empty(),
        "the merged task's branch is deleted"
    );
    assert!(
        worktrees[1].path.exists(),
        "the skipped task's worktree stays"
    );
    assert!(
        !run_git(&root, &["branch", "--list", worktrees[1].branch.as_str()])
            .trim()
            .is_empty(),
        "the skipped task's branch stays"
    );
    let task = fs::read_to_string(issue.join("issues/02-task.md")).expect("task file");
    assert!(task.contains("**Skipped:** parked for later · 2026-01-01T00:00:00Z"));
}

#[test]
fn remove_merged_row_matches_durable_round_not_window_attempt() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = merge_only_workflow(true);
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "merge-only"]);

    let repo = Repo::open(&root).expect("repo opens");
    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    let mut runner = Runner::new(config).expect("runner");

    let task = Issue::open(&issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    let step = runner.workflow.step("merge").expect("merge step").clone();

    // An earlier row at round 1 must survive removal of the new round-2 row.
    runner
        .rows
        .push("| merge | 01 | 1 | merged | 2026-01-01T00:00:00Z |\n".to_owned());
    // Prior conflicted/gate-failed attempts pushed durable high-water to 2.
    fs::create_dir_all(issue.join("attempts")).expect("attempts dir");
    fs::write(issue.join("attempts/merge-task-01-a1.md"), "a1\n").expect("a1");
    fs::write(issue.join("attempts/merge-task-01-a2.md"), "a2\n").expect("a2");

    // Window attempt is 1, but record_row writes durable round 2.
    runner
        .record_row(&step, Some(&task), 1, "merged")
        .expect("record merged row");
    assert!(
        runner
            .rows
            .iter()
            .any(|line| line.contains("| merge | 01 | 2 | merged |")),
        "record_row writes the durable round: {:?}",
        runner.rows
    );

    runner.remove_merged_row(&step, &task, 1);
    assert!(
        !runner
            .rows
            .iter()
            .any(|line| line.contains("| merge | 01 | 2 | merged |")),
        "the round-2 merged row written by this window attempt is removed: {:?}",
        runner.rows
    );
    assert!(
        runner
            .rows
            .iter()
            .any(|line| line.contains("| merge | 01 | 1 | merged |")),
        "an earlier durable round's merged row stays: {:?}",
        runner.rows
    );
}

#[cfg(unix)]
#[test]
fn a_push_failure_after_retry_removes_the_durable_round_merged_row() {
    // A4: prior failed attempts push durable_round to 2; a person's Retry opens
    // window attempt 1. Squash writes `merged` with attempt 2, push fails, and
    // removal must drop that row from self.rows and run.md so review verbs and
    // `task_landed` never see a phantom merge.
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let text = merge_only_workflow(true);
    fs::write(crate::layout::pinned_workflow(&issue), &text).expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "workflow"]);
    let remote = bare_remote(&dir, &root);
    let hook = remote.join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().expect("hooks folder")).expect("hooks folder");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("pre-receive hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("hook executable");

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree = TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree");
    record_branch(&issue, 1, &worktree.branch);
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);

    // First window fails its push at window attempt 1 / durable round 1.
    let graph = Workflow::parse(&text).expect("workflow parses");
    let mut config = RunnerConfig::new(&issue, graph.clone(), FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);
    assert!(!run_md(&issue).body.contains("| merged |"));

    // Another failed attempt archive moves durable high-water to 2, and a
    // person's Retry resets the window attempt to 1.
    fs::write(
        issue.join("attempts/merge-task-01-a2.md"),
        "prior attempt\n",
    )
    .expect("a2 archive");
    let mut retry_config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    retry_config.workdir = root.clone();
    retry_config.repo = Some(repo);
    retry_config.resume = ResumeReason::Retry;
    let mut retried = Runner::resume(retry_config).expect("resume for retry");
    assert_eq!(retried.run().expect("retry run"), RunStatus::Blocked);
    assert!(
        !retried.rows.iter().any(|line| line.contains("| merged |")),
        "in-memory rows carry no phantom merged row: {:?}",
        retried.rows
    );
    drop(retried);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        !document.body.contains("| merged |"),
        "a failed push after Retry removes the durable-round merged row:\n{}",
        document.body
    );
    let reopened = Issue::open(&issue).expect("issue reopens");
    assert_eq!(
        reopened.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "the task is unresolved while the push is owed"
    );
}
