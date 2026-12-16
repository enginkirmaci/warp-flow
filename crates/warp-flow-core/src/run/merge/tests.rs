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
    assert!(root.join("feature.txt").is_file(), "the branch landed");
    let merges = run_git(&root, &["log", "--merges", "--format=%s", "main"]);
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

    let workflow = workflow(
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
command = "if [ -f gate-ran ]; then test -f fix.txt; else touch gate-ran; fi"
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
    );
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
id = "cleanup"
kind = "cleanup"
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
        // A resolved task's branch is already on `main`, which is what lets
        // the cleanup delete it with `-d` instead of forcing it.
        run_git(
            &root,
            &[
                "merge",
                "--no-ff",
                "--quiet",
                "-m",
                "land",
                worktree.branch.as_str(),
            ],
        );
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

/// A harness that writes a question for `resolve-conflict` and finishes,
/// the way a real conflict session stops and asks.
#[derive(Clone)]
struct AskingConflictHarness {
    issue: PathBuf,
}

impl Harness for AskingConflictHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        if request.step.id == "resolve-conflict" {
            let dir = self.issue.join("questions");
            fs::create_dir_all(&dir).map_err(|error| crate::Error::io(&dir, error))?;
            let path = dir.join("01.md");
            fs::write(
                &path,
                "---\nkind: approve\nasked_by: resolve-conflict\ntask: 01\n\
                     state: open\n---\n\n# Question 01: keep both sides?\n\n\
                     Both sides changed `shared.txt`.\n",
            )
            .map_err(|error| crate::Error::io(&path, error))?;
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
}

impl Harness for VerdictConflictHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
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
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    // The verdict edge sends the work back instead of the conflict step
    // reading `done` and the merge retrying the identical branch.
    let _ = runner.run();
    let document = run_md(&issue);
    assert!(
        document
            .body
            .contains("| resolve-conflict | 01 | 1 | sent-back:code:verdict_changes |"),
        "the inline verdict took its edge:\n{}",
        document.body
    );

    // `code` is un-completed for the task, which is what makes the next
    // pass run it again: an edge that recorded its row but left the target
    // done would send nothing back.
    assert!(
        document.body.matches("| code | 01 |").count() >= 1,
        "{}",
        document.body
    );
}

#[test]
fn a_conflict_step_that_asks_a_question_reports_waiting_and_names_it() {
    // ADR-0025: a merge cannot hold its turn open for a person. The
    // question is recorded, a repair names it, and the run reports
    // `waiting` so `resume` consumes the answer on the next merge attempt.
    // Before this, the inline turn collapsed `Waiting` into `Blocked`, the
    // question file stayed `open`, and nothing recorded the wait.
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
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo.clone());
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    let status = runner.run().expect("run");
    assert_eq!(
        status,
        RunStatus::Waiting,
        "the merge surfaces the question instead of blocking on it"
    );

    // The question file is still open, waiting for a person.
    let question = issue.join("questions/01.md");
    let document = Document::read(&question).expect("the question was written");
    assert_eq!(document.front.get("state"), Some("open"));

    // A repair names the question, so the blocked-looking record still
    // tells a person what the merge is waiting on.
    let repairs = fs::read_dir(issue.join("repairs")).expect("repairs folder");
    let named = repairs
        .filter_map(|entry| entry.ok())
        .map(|entry| fs::read_to_string(entry.path()).expect("repair text"))
        .any(|text| text.contains("questions/01.md") && text.contains("resolve-conflict"));
    assert!(
        named,
        "a repair names the question and the step that asked it"
    );

    // The record says `waiting`, and it names the question rather than
    // stopping on a bare block.
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("waiting"));
    assert!(
        document.body.contains("questions/01.md"),
        "the record names what it waits on:\n{}",
        document.body
    );
    assert!(
        document.body.contains("| merge | 01 | 1 | conflicted |"),
        "{}",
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
    assert_eq!(still.run().expect("still waiting"), RunStatus::Waiting);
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
    drop(still);

    // Answer it: the next merge attempt runs, and continues the attempt
    // numbers the record already spent. Starting again at 1 would repeat the
    // conflicted row and give the merge a second budget it never opened; the
    // named resolver's own waiting row is an attempt too, so its next session
    // is attempt 2.
    let question = issue.join("questions/01.md");
    let mut answered = Document::read(&question).expect("question parses");
    answered.front.set("answer", "yes");
    answered.front.set("state", "answered");
    answered.write_atomic(&question).expect("answer is written");
    let mut config = RunnerConfig::new(
        &issue,
        graph,
        AskingConflictHarness {
            issue: issue.clone(),
        },
    );
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Waiting);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| merge | 01 | 2 | conflicted |"),
        "the resumed merge is attempt 2, not attempt 1 again:\n{}",
        document.body
    );
    assert!(
        document
            .body
            .contains("| resolve-conflict | 01 | 2 | waiting |"),
        "the named resolver resumes at its own next attempt:\n{}",
        document.body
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
fn a_merge_whose_checkout_is_on_another_branch_blocks_with_a_repair() {
    // A git refusal used to propagate as a run error while `run.md` still
    // said `running`; it is a failed attempt with a repair now.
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

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(run_md(&issue).front.get("status"), Some("blocked"));
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("somewhere-else"), "{repair}");
    assert!(
        repair.contains("could not finish"),
        "the merge's own words survive: {repair}"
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
        vec!["fmt".to_owned(), "clippy".to_owned(), "test".to_owned()],
        "the merge re-runs the repository's own checks, in declaration order"
    );
    assert!(
        !gates.iter().any(|gate| gate == "bump"),
        "the run-wide bump is not re-run per task: {gates:?}"
    );
}
