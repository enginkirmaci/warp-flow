use super::*;

use std::fs;
use std::path::{Path, PathBuf};

use crate::graph::Workflow;
use crate::harness::{FakeHarness, Scripted};
use crate::test_support::TempDir;
use crate::worktree::Repo;

use std::sync::{Arc, Mutex};
use std::time::Duration;

fn workflow(text: &str) -> Workflow {
    let workflow = Workflow::parse(text).expect("workflow parses");
    workflow.validate().expect("workflow validates");
    workflow
}

fn issue(dir: &TempDir) -> PathBuf {
    let issue = dir.path().join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    issue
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

use crate::run::graph::tests::{ScriptedControl, TWO_GATES};

use crate::run::merge::tests::issue_in;
use crate::run::merge::tests::repository;
use crate::run::merge::tests::run_git;

/// A harness that reads `run.md` when the engine calls it, so a test can
/// see what the record said while the step was running.
#[derive(Clone)]
pub(crate) struct ReadingHarness {
    pub(crate) issue: PathBuf,
    pub(crate) seen: Arc<Mutex<Vec<String>>>,
}

impl Harness for ReadingHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        let document = Document::read(self.issue.join("run.md"))?;
        let status = document.front.get("status").unwrap_or("none");
        let step = document.front.get("running").unwrap_or("none");
        self.seen
            .lock()
            .expect("seen lock")
            .push(format!("{status}/{step}"));
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "ok".to_owned(),
        })
    }
}

#[test]
fn run_md_names_the_step_while_it_runs() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "code"
kind = "harness"
skill = "code"
depends_on = ["analyze"]
"#,
    );
    let mut config = RunnerConfig::new(
        &issue,
        workflow,
        ReadingHarness {
            issue: issue.clone(),
            seen: Arc::clone(&seen),
        },
    );
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    assert_eq!(
        *seen.lock().expect("seen lock"),
        vec!["running/analyze".to_owned(), "running/code".to_owned()],
        "each session is called while `run.md` names its step"
    );
    assert_eq!(
        run_md(&issue).front.get("running"),
        None,
        "a finished run names nothing as in flight, not the last step it ran"
    );
}

#[test]
fn a_retry_of_a_blocked_run_says_so_in_run_md() {
    // The retry gives the step a fresh attempt budget, so its rows start at
    // 1 again. `run.md` records the retry, which is what makes the second
    // `attempt 1` in the log read as a new window rather than a mistake.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#,
    );
    fs::write(
        issue.join("run.md"),
        r#"---
issue: demo
workflow: implement
revision: 1
status: blocked
started: 2026-11-23T10:00:00Z
---
# Run: implement

## Log

| Step | Task | Attempt | Outcome | At |
| --- | --- | --- | --- | --- |
| analyze | - | 3 | blocked | 2026-11-23T10:01:00Z |
"#,
    )
    .expect("run.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
            text: "analyzed".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    // a person pressed Retry, which is the one resume that may open a window
    config.resume = ResumeReason::Retry;
    let mut runner = Runner::resume(config).expect("resume");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let document = run_md(&issue);
    let retried = document
        .front
        .get("retried")
        .expect("the retry is recorded");
    assert!(retried.contains("analyze @"), "{retried}");
    assert!(
        document.body.contains("| analyze | - | 1 | done |"),
        "{}",
        document.body
    );
}

#[test]
fn a_blocked_record_resumed_without_a_person_s_retry_keeps_its_budget() {
    // The host's abandon writes its status through a *resume*: a worker that is
    // gone has nobody to ask, so the host starts one whose control value is
    // already `Abandon`. That resume must not read as a retry, or abandoning a
    // blocked run would quietly open a fresh attempt window — three spent
    // attempts would become a step that can fail three more times without
    // anybody deciding to try again. The reason is carried from the caller
    // because the record cannot tell the two apart: both say `status: blocked`.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#,
    );
    fs::write(
        issue.join("run.md"),
        r#"---
issue: demo
workflow: implement
revision: 1
status: blocked
started: 2026-11-23T10:00:00Z
---
# Run: implement

## Log

| Step | Task | Attempt | Outcome | At |
| --- | --- | --- | --- | --- |
| analyze | - | 3 | blocked | 2026-11-23T10:01:00Z |
"#,
    )
    .expect("run.md");
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    // the host's synthetic abandon: a control that reads `Abandon` first
    config.control = Box::new(ScriptedControl::new([Signal::Abandon]));
    config.max_attempts = 3;
    let mut runner = Runner::resume(config).expect("resume");

    assert_eq!(runner.run().expect("run"), RunStatus::Abandoned);

    let document = run_md(&issue);
    assert_eq!(
        document.front.get("retried"),
        None,
        "nobody retried the run, so the record must not claim one: {}",
        document.body
    );
    assert!(
        document.body.contains("| analyze | - | 3 | blocked |"),
        "the spent attempts stay in the stopped step's own window: {}",
        document.body
    );
    assert!(
        runner.harness().calls().is_empty(),
        "the abandon is recorded before any step runs"
    );
}

#[test]
fn happy_path_runs_both_steps_and_records_them() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let task = task_text(1, "First task", "ready-for-agent");
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "distilled".to_owned(),
        },
    );
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(issue.join("issues/01-first.md"), task.clone())],
            text: "coded".to_owned(),
        },
    );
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
depends_on = ["analyze"]
"#,
    );
    let log = MemoryLog::new();
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(log.clone());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.status(), RunStatus::Running);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(issue.join("spec.md").is_file());
    assert!(issue.join("issues/01-first.md").is_file());

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    let analyze = document.body.find("| analyze | - | 1 | done |");
    let code = document.body.find("| code | - | 1 | done |");
    assert!(analyze.is_some() && code.is_some(), "{}", document.body);
    assert!(analyze < code);
    assert!(log.lines().iter().any(|line| line.contains("run done")));

    assert_eq!(runner.harness().calls().len(), 2);
    assert!(runner.harness().calls()[0].prompt.contains("analyze"));
    assert!(runner.harness().calls()[1].prompt.contains("code"));
}

#[test]
fn a_failed_gate_is_repaired_on_the_next_attempt() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "if [ -f repaired ]; then exit 0; else touch repaired; exit 1; fi"
cwd = "."
timeout_secs = 5
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 3;
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(issue.join("repairs/01.md").is_file());
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        document.body.contains("| check | - | 1 | failed |"),
        "{}",
        document.body
    );
    assert!(
        document.body.contains("| check | - | 2 | passed |"),
        "{}",
        document.body
    );
}

#[test]
fn a_gate_that_keeps_failing_blocks_after_the_limit() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "exit 7"
cwd = "."
timeout_secs = 5
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 2;
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert!(issue.join("repairs/01.md").is_file());
    assert!(issue.join("repairs/02.md").is_file());
    assert!(!issue.join("repairs/03.md").exists());

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert_eq!(
        document.body.matches("| check | - |").count(),
        2,
        "{}",
        document.body
    );
    assert!(document.body.contains("Run stopped:"), "{}", document.body);

    let repair = Document::read(issue.join("repairs/01.md")).expect("repair parses");
    assert_eq!(repair.front.get("step"), Some("check"));
    assert_eq!(repair.front.get("attempt"), Some("1"));
    assert_eq!(repair.front.get("of"), Some("2"));
    assert_eq!(repair.front.get("outcome"), Some("failed"));
    assert!(
        repair.body.contains("exited with code 7"),
        "{}",
        repair.body
    );
}

#[test]
fn a_blocked_harness_is_repaired_and_retried() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Blocked {
            reason: "no plan yet".to_owned(),
        },
    );
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 3;
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let repair = Document::read(issue.join("repairs/01.md")).expect("repair parses");
    assert_eq!(repair.front.get("outcome"), Some("blocked"));
    assert!(repair.body.contains("no plan yet"), "{}", repair.body);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | - | 1 | blocked |"),
        "{}",
        document.body
    );
    assert!(
        document.body.contains("| code | - | 2 | done |"),
        "{}",
        document.body
    );
    assert_eq!(runner.harness().calls().len(), 2);
}

#[test]
fn a_gate_step_without_a_command_is_refused_before_the_run() {
    // A gate step carries its own command now (ADR-0015), so the refusal
    // happens at validation rather than at a lookup against a second file.
    let dir = TempDir::new();
    let _issue = issue(&dir);
    let error = Workflow::parse(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
"#,
    )
    .expect("parses")
    .validate()
    .expect_err("no command");
    assert!(error.to_string().contains("has no command"), "{error}");
}

#[test]
fn a_zero_attempt_budget_is_refused() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.max_attempts = 0;
    let error = Runner::new(config).err().expect("zero attempts");
    assert!(error.to_string().contains("at least 1"), "{error}");
}

/// A committed repository with one issue folder, for the dirty-tree rule.
fn clean_repo_fixture(dir: &TempDir) -> (PathBuf, PathBuf) {
    let root = dir.path().join("repo");
    fs::create_dir(&root).expect("repository directory");
    run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&root, &["config", "user.email", "engine@example.com"]);
    run_git(&root, &["config", "user.name", "Engine Probe"]);
    run_git(&root, &["config", "commit.gpgsign", "false"]);
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task file");
    fs::write(
        crate::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
             kind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("workflow");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "issue"]);
    (root, issue)
}

#[test]
fn a_dirty_checkout_refuses_to_build_the_runner() {
    // The invariant belongs to the engine: a driver cannot assemble a
    // `Runner` on someone else's uncommitted work and only discover it at
    // the merge, after its sessions have run.
    let dir = TempDir::new();
    let (root, issue) = clean_repo_fixture(&dir);
    // `.scratch/` is the engine's own area; anything else is not.
    fs::write(root.join("someone-elses.txt"), "unsaved\n").expect("dirty file");

    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#,
    );
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let error = Runner::new(config)
        .err()
        .expect("a dirty checkout does not build a runner");
    assert!(
        error.to_string().contains("outside the issue folders"),
        "{error}"
    );
    assert!(error.to_string().contains("someone-elses.txt"), "{error}");

    // A dirty issue folder is the engine's own to commit, so it builds.
    fs::remove_file(root.join("someone-elses.txt")).expect("the outsider's file goes");
    fs::write(issue.join("run.md"), "---\nstatus: running\n---\n# Run\n").expect("run.md");
    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#,
    );
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    Runner::new(config).expect("the issue folder is the engine's own area");
}

#[test]
fn a_resumed_run_is_not_re_blocked_by_its_own_record() {
    // `run.md` is written by the engine on every boundary, so it makes the
    // checkout dirty under `.scratch/`. A resume must not read its own
    // record as someone else's work.
    let dir = TempDir::new();
    let (root, issue) = clean_repo_fixture(&dir);
    fs::write(issue.join("run.md"), "---\nstatus: running\n---\n# Run\n").expect("run.md");
    // The engine's writes are not committed by the probe, exactly as they
    // are uncommitted when the window restarts mid-run.
    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#,
    );
    let mut config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let runner = Runner::resume(config).expect("a resumed run keeps its own record");
    assert_eq!(runner.status(), RunStatus::Running);
}

#[test]
fn a_missing_run_record_resumes_like_a_fresh_run() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "work"
kind = "harness"
skill = "code"

[[step]]
id = "parked"
kind = "harness"
skill = "code"
enabled = false
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "work",
        Scripted::Done {
            files: Vec::new(),
            text: "worked".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::resume(config).expect("resume");

    assert!(
        !issue.join("run.md").is_file(),
        "a resume does not create the record before it runs"
    );
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| parked | - | 0 | skipped |"),
        "a missing record starts fresh and records its disabled step once: {}",
        document.body
    );
    assert!(
        document.body.contains("| work | - | 1 | done |"),
        "{}",
        document.body
    );
}

#[test]
fn a_retry_window_survives_a_later_resume() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#,
    );
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
         started: 2026-01-01T00:00:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | code | - | 3 | blocked | 2026-01-01T00:00:01Z |\n",
    )
    .expect("run.md");

    // A person's retry opens a fresh window: code runs attempt 1, asks a
    // question, and the run waits before the next attempt.
    let question = issue.join("questions/ask-code.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(
                question.clone(),
                "---\nkind: question\nasked_by: code\nstate: open\n---\n\n\
                 # Question: should this land?\n\nbody\n"
                    .to_owned(),
            )],
            text: "asked".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.max_attempts = 3;
    config.resume = ResumeReason::Retry;
    let mut runner = Runner::resume(config).expect("retry");
    assert_eq!(runner.run().expect("retry run"), RunStatus::Waiting);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | - | 1 | waiting |"),
        "the retry starts the attempt window at 1: {}",
        document.body
    );
    assert_eq!(
        document.front.get("attempt_window"),
        Some("1"),
        "the record keeps where the new window starts"
    );
    drop(runner);

    // Answer and continue. A later resume must count attempts and edge rounds
    // only since the retry, not the three old attempts before it.
    let mut asked = Document::read(&question).expect("question parses");
    asked.front.set("answer", "yes");
    asked.front.set("state", "answered");
    asked.write_atomic(&question).expect("answer is written");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "done".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 3;
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | - | 2 | done |"),
        "the resumed attempt continues the retry window at 2, not 4:\n{}",
        document.body
    );
}

#[test]
fn a_max_attempt_row_saturates_instead_of_overflowing() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#,
    );
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
         started: 2026-01-01T00:00:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | code | - | 4294967295 | blocked | 2026-01-01T00:00:01Z |\n",
    )
    .expect("run.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "done".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::resume(config).expect("resume");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(
        run_md(&issue).body.contains("| code | - | 2 | done |"),
        "the saturated row is one spent attempt and the next identity does not wrap"
    );
}

#[test]
fn abandoning_a_stalled_run_records_abandoned() {
    // A blocked record with no ready work has no step to dispatch, so the
    // scheduler never reaches the per-step control check. Abandoning it must
    // still record the person's decision instead of returning `blocked` again.
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-waiting.md"),
        task_text(1, "Waiting on a person", "needs-info"),
    )
    .expect("task");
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
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Blocked);
    drop(runner);

    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.control = Box::new(ScriptedControl::new([Signal::Abandon]));
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(
        resumed.run().expect("resume"),
        RunStatus::Abandoned,
        "the abandon is recorded at the stalled boundary"
    );
    assert_eq!(
        run_md(&issue).front.get("status"),
        Some("abandoned"),
        "{}",
        run_md(&issue).body
    );
}

#[test]
fn failure_outcomes_round_trip_through_the_words_repairs_record() {
    // The words are the protocol: a repair's `outcome:` front matter and the
    // log table's outcome column are read by the app and by a person, so
    // `as_str` and the parser must agree and the spelling must not drift.
    let words: Vec<&str> = FailureOutcome::ALL
        .into_iter()
        .map(FailureOutcome::as_str)
        .collect();
    assert_eq!(
        words,
        vec![
            "blocked",
            "failed",
            "empty",
            "conflicted",
            "gate-failed",
            "dirty"
        ]
    );
    for outcome in FailureOutcome::ALL {
        assert!(
            matches!(
                outcome.as_str().parse::<FailureOutcome>(),
                Ok(parsed) if parsed == outcome
            ),
            "`{}` parses back to itself",
            outcome.as_str(),
        );
    }
    let error = "timed-out"
        .parse::<FailureOutcome>()
        .expect_err("a word this build cannot write is refused");
    assert!(error.to_string().contains("`timed-out`"), "{error}");
}

#[test]
fn resume_skips_a_step_with_a_done_row_and_keeps_the_row() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "code"
kind = "harness"
skill = "code"
depends_on = ["analyze"]
"#,
    );
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\nupdated: 2026-01-01T00:00:00Z\n---\n\n\
             # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | analyze | - | 1 | done | 2026-01-01T00:00:00Z |\n",
    )
    .expect("run.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 2;
    let mut runner = Runner::resume(config).expect("resume");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 1, "analyze was not asked again");
    assert_eq!(calls[0].step.id, "code");

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert_eq!(
        document.front.get("started"),
        Some("2026-01-01T00:00:00Z"),
        "the original start time survives"
    );
    let analyze = document
        .body
        .find("| analyze | - | 1 | done |")
        .expect("the old row is kept");
    let code = document
        .body
        .find("| code | - | 1 | done |")
        .expect("the new row is appended");
    assert!(analyze < code, "{}", document.body);
    assert_eq!(document.body.matches("| analyze | - |").count(), 1);
}

#[test]
fn a_later_failed_row_makes_resume_run_the_step_again() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#,
    );
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n---\n\n\
             # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | analyze | - | 1 | done | 2026-01-01T00:00:00Z |\n\
             | analyze | - | 2 | blocked | 2026-01-01T00:01:00Z |\n",
    )
    .expect("run.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
            text: "analyzed again".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 2;
    let mut runner = Runner::resume(config).expect("resume");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].step.id, "analyze");
    let document = run_md(&issue);
    assert_eq!(
        document.body.matches("| analyze | - |").count(),
        3,
        "the two old rows and the new one are all in the log: {}",
        document.body
    );
}

#[test]
fn two_runners_cannot_drive_the_same_issue() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
"#,
    );
    let first = Runner::new(RunnerConfig::new(
        &issue,
        workflow.clone(),
        FakeHarness::new(),
    ))
    .expect("first runner");
    let second = Runner::new(RunnerConfig::new(
        &issue,
        workflow.clone(),
        FakeHarness::new(),
    ));
    match second {
        Err(crate::Error::Run(message)) => assert!(
            message.contains("another warp-flow process"),
            "the refusal names the other engine: {message}"
        ),
        Ok(_) => panic!("a second runner must be refused"),
        Err(other) => panic!("the refusal must name the lock, got {other}"),
    }
    drop(first);
    Runner::new(RunnerConfig::new(&issue, workflow, FakeHarness::new()))
        .expect("the lock is released with the first runner");
}

/// A runner over [`TWO_GATES`] with the control set to `control`.
fn two_gate_config(issue: &Path, control: Box<dyn Control>) -> RunnerConfig<FakeHarness> {
    let workflow = workflow(TWO_GATES);
    let mut config = RunnerConfig::new(issue, workflow, FakeHarness::new());
    config.control = control;
    config.log = Box::new(MemoryLog::new());
    config
}

/// A fresh runner over `TWO_GATES`: it writes a new `run.md`.
pub(crate) fn two_gate_runner(issue: &Path, control: Box<dyn Control>) -> Runner<FakeHarness> {
    Runner::new(two_gate_config(issue, control)).expect("runner")
}

/// A runner that continues `issue`'s record, the way the host and the CLI
/// resume a run.
pub(crate) fn two_gate_resume(issue: &Path, control: Box<dyn Control>) -> Runner<FakeHarness> {
    Runner::resume(two_gate_config(issue, control)).expect("runner")
}

/// A harness that holds every session until `release` is set, so a test can
/// see how many steps the engine actually has in flight.
#[derive(Clone, Default)]
struct OverlapHarness {
    /// How many sessions are running right now.
    live: Arc<Mutex<usize>>,
    /// The most that were ever running at once.
    peak: Arc<Mutex<usize>>,
    /// Set once every expected session has started.
    release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    /// How many sessions to wait for before releasing.
    expected: usize,
}

impl Harness for OverlapHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        {
            let mut live = self.live.lock().expect("live lock");
            *live += 1;
            let mut peak = self.peak.lock().expect("peak lock");
            *peak = (*peak).max(*live);
        }
        let (lock, ready) = &*self.release;
        let mut released = lock.lock().expect("release lock");
        while !*released {
            released = ready
                .wait_timeout(released, Duration::from_millis(50))
                .expect("release wait")
                .0;
            let live = *self.live.lock().expect("live lock");
            if live >= self.expected {
                *released = true;
            }
        }
        drop(released);
        *self.live.lock().expect("live lock") -= 1;
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

/// A harness whose two sessions are ordered by hand: task 02 waits until
/// task 01 has read the record, and task 01 then waits for task 02's row.
///
/// The first wait is what makes the reads deterministic — 01's session is
/// in flight for every moment 02 is, so what 01 reads cannot be a record
/// that already forgot 02. The second is the property under test: a pass
/// that applied reports only after joining every worker would never write
/// 02's row while 01 still ran, so the wait would time out and there would
/// be no row to see.
#[derive(Clone)]
struct WatchingHarness {
    issue: PathBuf,
    /// Set once task 01's session has read `run.md` and is waiting.
    started: Arc<(Mutex<bool>, std::sync::Condvar)>,
    /// The `running:` each session read when it was called, by task.
    at_start: Arc<Mutex<Vec<(u32, String)>>>,
    /// The `running:` task 01 read once task 02's row had landed.
    after_sibling: Arc<Mutex<Option<String>>>,
}

impl Harness for WatchingHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        let task = request.task.unwrap_or_default();
        let document = Document::read(self.issue.join("run.md"))?;
        self.at_start.lock().expect("start lock").push((
            task,
            document.front.get("running").unwrap_or("none").to_owned(),
        ));
        if task == 2 {
            // Let 01 reach its own read before this session reports, so
            // both reads happen while both jobs are named.
            let (lock, ready) = &*self.started;
            let started = lock.lock().expect("started lock");
            let (started, _) = ready
                .wait_timeout_while(started, Duration::from_secs(5), |started| !*started)
                .expect("started wait");
            drop(started);
            return Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "done".to_owned(),
            });
        }
        // Task 01: let 02 report, then look for its row while still in
        // flight ourselves.
        *self.started.0.lock().expect("started lock") = true;
        self.started.1.notify_all();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let document = Document::read(self.issue.join("run.md"))?;
            if document.body.contains("| code | 02 | 1 | done |") {
                *self.after_sibling.lock().expect("sibling lock") =
                    Some(document.front.get("running").unwrap_or("none").to_owned());
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

/// A repository with one issue folder and two tasks, for the overlap tests.
///
/// `issue_in` already seeds task 01, so this adds 02 and commits both.
fn two_task_repo(dir: &TempDir) -> (PathBuf, PathBuf) {
    let root = repository(dir);
    let issue = issue_in(&root);
    fs::write(
        issue.join("issues/02-second.md"),
        task_text(2, "Second task", "ready-for-agent"),
    )
    .expect("task file");
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "second task"]);
    (root, issue)
}

#[test]
fn a_step_after_the_task_lanes_never_runs_before_the_plan_exists() {
    // The regression this guards: `all()` over an empty task list is
    // `true`, so before the fix every per-task step read as graph-done on
    // the first pass of a fresh run — before `analyze` had written
    // `issues/` — and `cleanup`/`summary` ran against an empty plan.
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
depends_on = ["code"]
"#,
    );
    let mut harness = FakeHarness::new();
    // The plan step writes the tasks: until it runs, `issues/` is empty.
    let tasks = || {
        let mut files = Vec::new();
        for (number, title) in [(1, "first"), (2, "second")] {
            files.push((
                issue.join(format!("issues/{number:02}-{title}.md")),
                format!(
                    "# {number:02}: {title}\n\n**Status:** ready-for-agent\n\
                         **Category:** x\n**Blocked by:** None\n\nbody\n"
                ),
            ));
        }
        Scripted::Done {
            files,
            text: "planned".to_owned(),
        }
    };
    harness.script("analyze", tasks());
    for _ in 0..2 {
        harness.script(
            "code",
            Scripted::Done {
                files: Vec::new(),
                text: "coded".to_owned(),
            },
        );
    }
    harness.script(
        "summary",
        Scripted::Done {
            files: Vec::new(),
            text: "summarized".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    let summary_at = calls
        .iter()
        .position(|call| call.step.id == "summary")
        .expect("summary ran");
    let last_code = calls
        .iter()
        .rposition(|call| call.step.id == "code")
        .expect("code ran");
    assert!(
        summary_at > last_code,
        "summary ran after the tasks existed, not before them: {:?}",
        calls
            .iter()
            .map(|call| call.step.id.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        calls.iter().filter(|call| call.step.id == "code").count(),
        2,
        "both tasks were coded before the run closed"
    );
}

#[test]
fn a_run_with_no_tasks_at_all_still_finishes() {
    // A plan step that writes no tasks is a run with nothing to do, not a
    // run that hangs: the join above the lanes still completes.
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
    // remove the task files the fixture wrote
    fs::remove_dir_all(issue.join("issues")).expect("issues removed");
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

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
depends_on = ["code"]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "summary",
        Scripted::Done {
            files: Vec::new(),
            text: "summarized".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(
        runner
            .harness()
            .calls()
            .iter()
            .all(|call| call.step.id != "code"),
        "no task ran the code step"
    );
}

#[test]
fn a_step_after_the_task_lanes_runs_once_at_the_end() {
    // `summary` waits for a per-task step, so it runs once — after every
    // task has that step — rather than once per task or never.
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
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

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
depends_on = ["code"]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..2 {
        harness.script(
            "code",
            Scripted::Done {
                files: Vec::new(),
                text: "coded".to_owned(),
            },
        );
    }
    harness.script(
        "summary",
        Scripted::Done {
            files: Vec::new(),
            text: "summarized".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    let summary: Vec<&StepRequest> = calls
        .iter()
        .filter(|call| call.step.id == "summary")
        .collect();
    assert_eq!(summary.len(), 1, "summary ran once, not once per task");
    assert_eq!(summary[0].task, None, "and for no single task");
    // it ran after both tasks' code, not between them
    let last_code = calls
        .iter()
        .rposition(|call| call.step.id == "code")
        .expect("code ran");
    let summary_at = calls
        .iter()
        .position(|call| call.step.id == "summary")
        .expect("summary ran");
    assert!(
        summary_at > last_code,
        "summary ran after the last task's code"
    );
}

#[test]
fn a_finished_task_is_recorded_while_its_sibling_still_runs() {
    // Two tasks in flight: the one that lands first gets its row and leaves
    // `running:` at once, without waiting for its sibling's session.
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    let harness = WatchingHarness {
        issue: issue.clone(),
        started: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
        at_start: Arc::new(Mutex::new(Vec::new())),
        after_sibling: Arc::new(Mutex::new(None)),
    };
    let at_start = Arc::clone(&harness.at_start);
    let after_sibling = Arc::clone(&harness.after_sibling);
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let mut started = at_start.lock().expect("start lock").clone();
    started.sort();
    assert_eq!(
        started,
        vec![
            (1, "code@01, code@02".to_owned()),
            (2, "code@01, code@02".to_owned()),
        ],
        "both jobs were in flight when they started, each named with its task"
    );
    assert_eq!(
        *after_sibling.lock().expect("sibling lock"),
        Some("code@01".to_owned()),
        "task 02's row landed while 01 still ran, and only 01 stayed in `running:`"
    );
    let document = run_md(&issue);
    for row in ["| code | 01 | 1 | done |", "| code | 02 | 1 | done |"] {
        assert!(
            document.body.contains(row),
            "{row} is in the record: {}",
            document.body
        );
    }
}

#[test]
fn per_task_steps_for_different_tasks_run_at_the_same_time() {
    // Two tasks, one per-task step, a budget of two: both sessions are open
    // at once, each in its own worktree. The harness holds each one until
    // the other has started, so a serial engine would deadlock instead of
    // passing.
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    let harness = OverlapHarness {
        expected: 2,
        ..OverlapHarness::default()
    };
    let peak = Arc::clone(&harness.peak);
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        *peak.lock().expect("peak lock"),
        2,
        "both tasks' steps were in flight at once"
    );
}

#[test]
fn a_budget_of_one_keeps_the_steps_serial() {
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    let harness = OverlapHarness {
        expected: 1,
        ..OverlapHarness::default()
    };
    let peak = Arc::clone(&harness.peak);
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(*peak.lock().expect("peak lock"), 1, "one step at a time");
}

#[test]
fn two_steps_in_one_folder_never_overlap() {
    // Two independent non-per-task steps measure the repository root, so
    // the workdir rule keeps them serial even with a budget of two: two
    // sessions in one checkout would fight over the index.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "left"
kind = "harness"
skill = "code"

[[step]]
id = "right"
kind = "harness"
skill = "code"
"#,
    );
    let harness = OverlapHarness {
        expected: 1,
        ..OverlapHarness::default()
    };
    let peak = Arc::clone(&harness.peak);
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        *peak.lock().expect("peak lock"),
        1,
        "one folder means one session at a time"
    );
}

#[test]
fn a_question_does_not_stop_an_independent_ready_step() {
    // `code` does not depend on the question and must run while the
    // question is open; `after` does depend on it and must not.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "ask"
kind = "question"

[[step]]
id = "code"
kind = "harness"
skill = "code"
# a root: it waits for nothing even though it is declared after `ask`
depends_on = []

[[step]]
id = "after"
kind = "harness"
skill = "code"
depends_on = ["ask"]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, graph.clone(), harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let called: Vec<String> = runner
        .harness()
        .calls()
        .iter()
        .map(|call| call.step.id.clone())
        .collect();
    assert_eq!(
        called,
        vec!["code".to_owned()],
        "the independent step ran, the dependent one waited"
    );
    assert!(issue.join("questions/01.md").is_file());
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | - | 1 | done |"),
        "work that finished beside the question is recorded: {}",
        document.body
    );
    assert_eq!(document.front.get("status"), Some("waiting"));

    // The question is open, not re-asked: a resume waits on the file it
    // already has.
    drop(runner);
    let mut resumed =
        Runner::resume(RunnerConfig::new(&issue, graph, FakeHarness::new())).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Waiting);
    assert!(
        !issue.join("questions/02.md").exists(),
        "an open question is not asked again"
    );
    assert!(
        resumed.harness().calls().is_empty(),
        "nothing was left to run"
    );
}

/// A harness that blocks for task 01 and finishes for every other task, so
/// one pass has both a failure and a success to apply.
#[derive(Clone, Default)]
struct MixedHarness {
    calls: Arc<Mutex<Vec<StepRequest>>>,
}

impl Harness for MixedHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.calls.lock().expect("calls lock").push(request.clone());
        if request.task == Some(1) {
            Ok(StepOutcome::Blocked {
                reason: "task 01 broke".to_owned(),
            })
        } else {
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "done".to_owned(),
            })
        }
    }
}

#[test]
fn a_failure_still_records_a_step_that_finished_in_the_same_pass() {
    let dir = TempDir::new();
    let (root, issue) = two_task_repo(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    let harness = MixedHarness::default();
    let calls = Arc::clone(&harness.calls);
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(
        calls.lock().expect("calls lock").len(),
        2,
        "both tasks' sessions ran in the same pass"
    );
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | 01 | 1 | blocked |"),
        "{}",
        document.body
    );
    assert!(
        document.body.contains("| code | 02 | 1 | done |"),
        "a step that finished beside the failure is still recorded: {}",
        document.body
    );
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(issue.join("repairs/01.md").is_file());
}

#[test]
fn a_fresh_run_records_its_attempt_budget_and_resume_reads_it() {
    // D5 / task 10: the effective budget is part of the record. A fresh run
    // with `max_attempts = 5` writes it in `run.md` and states `of: 5` in its
    // repairs; resuming through the default config keeps the recorded 5, so a
    // retry can still spend a fourth attempt that the default 3 would refuse.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..5 {
        harness.script(
            "analyze",
            Scripted::Blocked {
                reason: "not yet".to_owned(),
            },
        );
    }
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 5;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(
        document.front.get("max_attempts"),
        Some("5"),
        "the effective budget is recorded in run.md: {}",
        document.body
    );
    let repair = fs::read_to_string(issue.join("repairs/05.md")).expect("the fifth repair");
    assert!(repair.contains("of: 5"), "{repair}");
    assert!(repair.contains("attempt 5 of 5"), "{repair}");
    drop(runner);

    // Retry with the compile-time default config: the record's 5 wins.
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script(
            "analyze",
            Scripted::Blocked {
                reason: "still not yet".to_owned(),
            },
        );
    }
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
            text: "analyzed".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.resume = ResumeReason::Retry;
    config.log = Box::new(MemoryLog::new());
    assert_eq!(
        config.max_attempts, DEFAULT_MAX_ATTEMPTS,
        "the resume config starts from the default"
    );
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(
        resumed.max_attempts, 5,
        "resume reads the budget the record carries"
    );
    assert_eq!(
        resumed.run().expect("retry"),
        RunStatus::Done,
        "a fourth attempt runs under the recorded budget of 5; the default 3 would have blocked"
    );
    assert_eq!(resumed.harness().calls().len(), 4);
    assert_eq!(run_md(&issue).front.get("max_attempts"), Some("5"));
}

#[test]
fn an_old_record_without_a_budget_keeps_the_default() {
    // Task 10: a record written before the field existed keeps today's
    // default budget, and the first write after resume records that effective
    // default.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#,
    );
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: paused\n\
         started: 2026-01-01T00:00:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n",
    )
    .expect("old run.md");
    let mut harness = FakeHarness::new();
    for _ in 0..DEFAULT_MAX_ATTEMPTS {
        harness.script(
            "analyze",
            Scripted::Blocked {
                reason: "not yet".to_owned(),
            },
        );
    }
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("resume");
    assert_eq!(
        runner.max_attempts, DEFAULT_MAX_ATTEMPTS,
        "an old record keeps the default budget"
    );
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    let expected = DEFAULT_MAX_ATTEMPTS.to_string();
    assert_eq!(
        document.front.get("max_attempts"),
        Some(expected.as_str()),
        "the effective default is recorded on the next write"
    );
    let repair = fs::read_to_string(issue.join("repairs/03.md")).expect("the third repair");
    assert!(repair.contains("of: 3"), "{repair}");
}

#[test]
fn a_question_step_records_its_wait_and_answer_evidence() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "ask"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let question = issue.join("questions/01.md");
    let asked = Document::read(&question).expect("the question parses");
    let asked_at = asked
        .front
        .get("asked_at")
        .expect("the question records when it was asked")
        .to_owned();
    let waiting = crate::evidence::StepEvidence::read(&issue.join("steps/ask.md"))
        .expect("the waiting question wrote evidence");
    assert_eq!(waiting.outcome, "waiting");
    assert_eq!(waiting.started, asked_at);
    assert!(waiting.finished.is_empty());
    assert_eq!(waiting.waited_ms, None);
    assert_eq!(waiting.duration_ms, 0);

    // Answer it, with an old ask stamp so the wait is measurable without the
    // test sleeping through it.
    let mut answered = Document::read(&question).expect("the question parses");
    answered.front.set("asked_at", "2020-01-01T00:00:00Z");
    answered.front.set("state", "answered");
    answered.front.set("answer", "yes");
    answered.write_atomic(&question).expect("answer is written");
    drop(runner);

    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);

    let done = crate::evidence::StepEvidence::read(&issue.join("steps/ask.md"))
        .expect("the answered question rewrote its evidence");
    assert_eq!(done.outcome, "done");
    assert_eq!(done.started, "2020-01-01T00:00:00Z");
    assert!(
        done.waited_ms.expect("the wait is recorded") > 0,
        "the wait is measured from asked_at"
    );
    assert_eq!(
        done.duration_ms, 0,
        "human wait is not counted as active duration"
    );
}

#[test]
fn live_run_holder_is_issue_aware_for_runner_locks_and_conservative_for_legacy() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let repo = Repo::open(&root).expect("repo opens");
    let graph = workflow(
        r#"
schema = 3
name = "plain"
revision = 1

[[step]]
id = "work"
kind = "harness"
skill = "code"
"#,
    );

    let make_issue = |name: &str| {
        let path = root.join(".scratch").join(name);
        fs::create_dir_all(path.join("issues")).expect("issue folder");
        fs::write(
            crate::layout::pinned_workflow(&path),
            r#"
schema = 3
name = "plain"
revision = 1

[[step]]
id = "work"
kind = "harness"
skill = "code"
"#,
        )
        .expect("pinned workflow");
        path
    };
    let issue_a = make_issue("issue-a");
    let issue_b = make_issue("issue-b");

    let mut config = RunnerConfig::new(&issue_a, graph, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(repo);
    config.require_clean = false;
    let runner = Runner::new(config).expect("runner for issue A builds");
    assert!(
        live_run_holder(&issue_a),
        "issue A's driver lock counts as live for issue A"
    );
    assert!(
        !live_run_holder(&issue_b),
        "issue A's driver lock does not make issue B's stale running: live"
    );
    drop(runner);
    assert!(!live_run_holder(&issue_a));

    // Legacy plain acquire has no issue segment and stays conservative.
    let legacy = crate::lock::RunLock::acquire(&root.join(".git")).expect("legacy lock");
    assert!(live_run_holder(&issue_a) && live_run_holder(&issue_b));
    drop(legacy);
}

#[test]
fn require_clean_false_still_enforces_main_checkout() {
    let dir = TempDir::new();
    let root = repository(&dir);
    let repo = Repo::open(&root).expect("repo opens");
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    let graph = workflow(
        r#"
schema = 3
name = "plain"
revision = 1

[[step]]
id = "work"
kind = "harness"
skill = "code"
"#,
    );
    fs::write(
        crate::layout::pinned_workflow(&issue),
        r#"
schema = 3
name = "plain"
revision = 1

[[step]]
id = "work"
kind = "harness"
skill = "code"
"#,
    )
    .expect("pinned workflow");
    fs::write(root.join("uncommitted.txt"), "user work\n").expect("dirty file");

    let mut clean_config = RunnerConfig::new(&issue, graph.clone(), FakeHarness::new());
    clean_config.workdir = root.clone();
    clean_config.repo = Some(repo.clone());
    clean_config.require_clean = true;
    assert!(
        Runner::new(clean_config).is_err(),
        "require_clean = true still refuses a dirty tree outside .scratch"
    );

    let mut action_config = RunnerConfig::new(&issue, graph.clone(), FakeHarness::new());
    action_config.workdir = root.clone();
    action_config.repo = Some(repo);
    action_config.require_clean = false;
    let runner = Runner::new(action_config).expect("require_clean = false allows dirty tree");
    drop(runner);

    run_git(&root, &["checkout", "--quiet", "-b", "not-main"]);
    let mut branch_config = RunnerConfig::new(&issue, graph, FakeHarness::new());
    branch_config.workdir = root.clone();
    branch_config.repo = Repo::open(&root).ok();
    branch_config.require_clean = false;
    let error = Runner::new(branch_config)
        .err()
        .expect("main checkout rule still enforced when require_clean is false");
    assert!(error.to_string().contains("main"), "{error}");
}
